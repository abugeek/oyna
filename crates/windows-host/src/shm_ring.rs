//! Lock-free single-producer/single-consumer Windows shared-memory ring buffer
//! for transferring NVENC-encoded frames from the WGC worker child process to
//! the parent host without loopback TCP copies or socket syscalls.

#![allow(unsafe_code)]
#![allow(clippy::undocumented_unsafe_blocks)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_ptr_alignment)]

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    WaitForSingleObject,
};

use crate::capture::EncodedFrame;

const SHM_MAGIC: u32 = 0x4F57_4652; // "OWFR"
const SHM_VERSION: u32 = 1;
const HEADER_SIZE: usize = 256;
/// 8 MiB power-of-two ring holds multiple 4K IDR frames while keeping the
/// mapping small and hot in LLC.
pub const DEFAULT_RING_CAPACITY: usize = 8 * 1024 * 1024;
const RECORD_HEADER_LEN: usize = 32;
const WRAP_SENTINEL: u32 = u32::MAX;

const FLAG_PRODUCER_CONNECTED: u32 = 1 << 0;
const FLAG_PRODUCER_CLOSED: u32 = 1 << 1;
const FLAG_CONSUMER_CLOSED: u32 = 1 << 2;

#[repr(C, align(64))]
struct ShmHeader {
    magic: u32,
    version: u32,
    capacity: u32,
    flags: AtomicU32,
    _pad0: [u8; 48],
    write_pos: AtomicU64,
    _pad1: [u8; 56],
    read_pos: AtomicU64,
    _pad2: [u8; 56],
}

const _: () = assert!(std::mem::size_of::<ShmHeader>() <= HEADER_SIZE);

fn wide_null(name: &str) -> Vec<u16> {
    OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

fn shm_object_names(channel: &str) -> (String, String, String) {
    (
        format!("Local\\OynaWgcShm_{channel}"),
        format!("Local\\OynaWgcData_{channel}"),
        format!("Local\\OynaWgcSpace_{channel}"),
    )
}

struct Mapping {
    section: HANDLE,
    view: *mut u8,
    capacity: usize,
    data_event: HANDLE,
    space_event: HANDLE,
}

// SAFETY: The shared-memory mapping and Win32 event handles are process-wide
// kernel objects safe to move across threads; single-producer/single-consumer
// ownership is enforced by Rust's `&mut self` on reader and `Mutex` on writer.
unsafe impl Send for Mapping {}

impl Mapping {
    fn header(&self) -> &ShmHeader {
        // SAFETY: `self.view` points to at least `HEADER_SIZE + capacity`
        // readable/writable 64-byte-aligned memory.
        unsafe { &*self.view.cast::<ShmHeader>() }
    }

    fn ring_ptr(&self) -> *mut u8 {
        // SAFETY: `HEADER_SIZE` is strictly within the mapped region.
        unsafe { self.view.add(HEADER_SIZE) }
    }

    fn signal_data(&self) {
        unsafe {
            SetEvent(self.data_event);
        }
    }

    fn signal_space(&self) {
        unsafe {
            SetEvent(self.space_event);
        }
    }

    fn wait_data(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.data_event, timeout_ms) == WAIT_OBJECT_0 }
    }

    fn wait_space(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.space_event, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast(),
                });
            }
            if !self.section.is_null() {
                CloseHandle(self.section);
            }
            if !self.data_event.is_null() {
                CloseHandle(self.data_event);
            }
            if !self.space_event.is_null() {
                CloseHandle(self.space_event);
            }
        }
    }
}

impl std::fmt::Debug for ShmRingReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShmRingReader")
            .field("channel", &self.channel)
            .field("capacity", &self.inner.capacity)
            .finish_non_exhaustive()
    }
}

/// Parent-side consumer of the WGC shared-memory ring.
pub struct ShmRingReader {
    channel: String,
    inner: Mapping,
}

impl ShmRingReader {
    /// Creates a new named shared-memory ring with `capacity` bytes (must be a
    /// power of two and at least 64 KiB).
    pub fn create(channel: String, capacity: usize) -> io::Result<Self> {
        if !capacity.is_power_of_two() || capacity < 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shared-memory ring capacity must be a power of two >= 64 KiB",
            ));
        }
        let total = HEADER_SIZE + capacity;
        let total_u64 = total as u64;
        let (shm_name, data_name, space_name) = shm_object_names(&channel);
        let shm_w = wide_null(&shm_name);
        let data_w = wide_null(&data_name);
        let space_w = wide_null(&space_name);

        let mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                (total_u64 >> 32) as u32,
                total_u64 as u32,
                shm_w.as_ptr(),
            )
        };
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        let view_addr = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, total) };
        if view_addr.Value.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(mapping);
            }
            return Err(err);
        }
        let data_event = unsafe { CreateEventW(ptr::null(), 0, 0, data_w.as_ptr()) };
        if data_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(err);
        }
        let space_event = unsafe { CreateEventW(ptr::null(), 0, 0, space_w.as_ptr()) };
        if space_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(data_event);
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(err);
        }

        let inner = Mapping {
            section: mapping,
            view: view_addr.Value.cast::<u8>(),
            capacity,
            data_event,
            space_event,
        };
        unsafe {
            ptr::write_bytes(inner.view, 0, HEADER_SIZE);
            let header = &mut *inner.view.cast::<ShmHeader>();
            header.magic = SHM_MAGIC;
            header.version = SHM_VERSION;
            header.capacity = capacity as u32;
            header.flags = AtomicU32::new(0);
            header.write_pos = AtomicU64::new(0);
            header.read_pos = AtomicU64::new(0);
        }
        Ok(Self { channel, inner })
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// Waits up to `timeout` for the child producer to attach to the ring.
    pub fn wait_connected(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let flags = self.inner.header().flags.load(Ordering::Acquire);
            if (flags & FLAG_PRODUCER_CONNECTED) != 0 {
                return true;
            }
            if (flags & FLAG_PRODUCER_CLOSED) != 0 {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait_ms = (deadline - now).as_millis().clamp(1, 50) as u32;
            self.inner.wait_data(wait_ms);
        }
    }

    /// Signals consumer shutdown so any blocked producer wakes immediately.
    pub fn close(&self) {
        self.inner
            .header()
            .flags
            .fetch_or(FLAG_CONSUMER_CLOSED, Ordering::Release);
        self.inner.signal_space();
        self.inner.signal_data();
    }

    /// Reads the next encoded frame directly from shared memory (zero extra
    /// payload copy) and passes it to `on_frame`. Returns `Ok(false)` on clean
    /// EOF or stop.
    pub fn read_next<F>(&mut self, stop: &AtomicBool, mut on_frame: F) -> io::Result<bool>
    where
        F: FnMut(EncodedFrame<'_>),
    {
        let capacity = self.inner.capacity;
        let mask = (capacity - 1) as u64;
        let header = self.inner.header();

        loop {
            let read_pos = header.read_pos.load(Ordering::Relaxed);
            let write_pos = header.write_pos.load(Ordering::Acquire);
            if write_pos <= read_pos {
                let flags = header.flags.load(Ordering::Acquire);
                if (flags & FLAG_PRODUCER_CLOSED) != 0 || stop.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                self.inner.wait_data(50);
                continue;
            }

            let offset = (read_pos & mask) as usize;
            let tail = capacity - offset;
            if tail < RECORD_HEADER_LEN {
                let next_read = read_pos + tail as u64;
                header.read_pos.store(next_read, Ordering::Release);
                self.inner.signal_space();
                continue;
            }

            let rec_ptr = unsafe { self.inner.ring_ptr().add(offset) };
            let rec_hdr = unsafe { slice::from_raw_parts(rec_ptr, RECORD_HEADER_LEN) };
            let payload_len = u32::from_le_bytes([rec_hdr[0], rec_hdr[1], rec_hdr[2], rec_hdr[3]]);
            if payload_len == WRAP_SENTINEL {
                let next_read = read_pos + tail as u64;
                header.read_pos.store(next_read, Ordering::Release);
                self.inner.signal_space();
                continue;
            }

            let len = payload_len as usize;
            let stride = align8(RECORD_HEADER_LEN + len);
            if stride > tail || read_pos + stride as u64 > write_pos {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("corrupt shared-memory frame record len={len} tail={tail}"),
                ));
            }
            let keyframe = rec_hdr[4] != 0;
            let pts_us = u64::from_le_bytes(
                rec_hdr[8..16]
                    .try_into()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pts"))?,
            );
            let capture_host_us = u64::from_le_bytes(
                rec_hdr[16..24]
                    .try_into()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "capture_us"))?,
            );
            let send_host_us = u64::from_le_bytes(
                rec_hdr[24..32]
                    .try_into()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "send_us"))?,
            );
            let payload = unsafe { slice::from_raw_parts(rec_ptr.add(RECORD_HEADER_LEN), len) };
            on_frame(EncodedFrame {
                data: payload,
                keyframe,
                pts_us,
                capture_host_us,
                send_host_us,
            });
            header
                .read_pos
                .store(read_pos + stride as u64, Ordering::Release);
            self.inner.signal_space();
            return Ok(true);
        }
    }
}

impl Drop for ShmRingReader {
    fn drop(&mut self) {
        self.close();
    }
}

impl std::fmt::Debug for ShmRingWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShmRingWriter")
            .field("capacity", &self.inner.capacity)
            .finish_non_exhaustive()
    }
}

/// Child-side producer of the WGC shared-memory ring.
pub struct ShmRingWriter {
    inner: Mapping,
}

impl ShmRingWriter {
    /// Opens an existing named shared-memory ring created by the parent host.
    pub fn open(channel: &str) -> io::Result<Self> {
        let (shm_name, data_name, space_name) = shm_object_names(channel);
        let shm_w = wide_null(&shm_name);
        let data_w = wide_null(&data_name);
        let space_w = wide_null(&space_name);

        let mapping = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, shm_w.as_ptr()) };
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        let view_addr = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0) };
        if view_addr.Value.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(mapping);
            }
            return Err(err);
        }
        let access = EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE;
        let data_event = unsafe { OpenEventW(access, 0, data_w.as_ptr()) };
        if data_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(err);
        }
        let space_event = unsafe { OpenEventW(access, 0, space_w.as_ptr()) };
        if space_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(data_event);
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(err);
        }

        let view = view_addr.Value.cast::<u8>();
        let hdr = unsafe { &*view.cast::<ShmHeader>() };
        if hdr.magic != SHM_MAGIC || hdr.version != SHM_VERSION {
            unsafe {
                CloseHandle(space_event);
                CloseHandle(data_event);
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid WGC shared-memory ring header",
            ));
        }
        let capacity = hdr.capacity as usize;
        if !capacity.is_power_of_two() || capacity < 64 * 1024 {
            unsafe {
                CloseHandle(space_event);
                CloseHandle(data_event);
                UnmapViewOfFile(view_addr);
                CloseHandle(mapping);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid WGC shared-memory ring capacity",
            ));
        }

        let inner = Mapping {
            section: mapping,
            view,
            capacity,
            data_event,
            space_event,
        };
        inner
            .header()
            .flags
            .fetch_or(FLAG_PRODUCER_CONNECTED, Ordering::Release);
        inner.signal_data();
        Ok(Self { inner })
    }

    /// Writes one encoded frame into the shared-memory ring and wakes the parent.
    pub fn write_frame(&mut self, frame: EncodedFrame<'_>) -> io::Result<()> {
        let capacity = self.inner.capacity;
        let mask = (capacity - 1) as u64;
        let stride = align8(RECORD_HEADER_LEN + frame.data.len());
        if stride > capacity / 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "encoded frame ({} bytes) exceeds shared-memory ring limit",
                    frame.data.len()
                ),
            ));
        }
        let header = self.inner.header();

        loop {
            if (header.flags.load(Ordering::Acquire) & FLAG_CONSUMER_CLOSED) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "WGC shared-memory reader closed",
                ));
            }
            let write_pos = header.write_pos.load(Ordering::Relaxed);
            let read_pos = header.read_pos.load(Ordering::Acquire);
            let used = write_pos.saturating_sub(read_pos) as usize;
            let free = capacity.saturating_sub(used);

            let offset = (write_pos & mask) as usize;
            let tail = capacity - offset;
            if tail < stride {
                // Need to pad the tail so the frame lands contiguously at 0.
                if free < tail + stride {
                    self.inner.wait_space(50);
                    continue;
                }
                if tail >= 4 {
                    unsafe {
                        let ptr = self.inner.ring_ptr().add(offset);
                        ptr::copy_nonoverlapping(WRAP_SENTINEL.to_le_bytes().as_ptr(), ptr, 4);
                    }
                }
                let wrapped_pos = write_pos + tail as u64;
                header.write_pos.store(wrapped_pos, Ordering::Release);
                self.inner.signal_data();
                continue;
            }

            if free < stride {
                self.inner.wait_space(50);
                continue;
            }

            let mut rec_hdr = [0u8; RECORD_HEADER_LEN];
            let len_u32 = u32::try_from(frame.data.len()).unwrap_or(u32::MAX - 1);
            rec_hdr[0..4].copy_from_slice(&len_u32.to_le_bytes());
            rec_hdr[4] = u8::from(frame.keyframe);
            rec_hdr[8..16].copy_from_slice(&frame.pts_us.to_le_bytes());
            rec_hdr[16..24].copy_from_slice(&frame.capture_host_us.to_le_bytes());
            rec_hdr[24..32].copy_from_slice(&frame.send_host_us.to_le_bytes());

            unsafe {
                let dst = self.inner.ring_ptr().add(offset);
                ptr::copy_nonoverlapping(rec_hdr.as_ptr(), dst, RECORD_HEADER_LEN);
                if !frame.data.is_empty() {
                    ptr::copy_nonoverlapping(
                        frame.data.as_ptr(),
                        dst.add(RECORD_HEADER_LEN),
                        frame.data.len(),
                    );
                }
            }
            header
                .write_pos
                .store(write_pos + stride as u64, Ordering::Release);
            self.inner.signal_data();
            return Ok(());
        }
    }
}

impl Drop for ShmRingWriter {
    fn drop(&mut self) {
        self.inner
            .header()
            .flags
            .fetch_or(FLAG_PRODUCER_CLOSED, Ordering::Release);
        self.inner.signal_data();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn shared_memory_ring_round_trips_across_wraparound() {
        let id = format!(
            "test_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        );
        let mut reader = ShmRingReader::create(id.clone(), 64 * 1024).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_r = Arc::clone(&stop);

        let producer = thread::spawn(move || {
            let mut writer = ShmRingWriter::open(&id).unwrap();
            for index in 0u64..40 {
                let payload = vec![(index as u8).wrapping_mul(13); 4_096 + (index as usize * 17)];
                writer
                    .write_frame(EncodedFrame {
                        data: &payload,
                        keyframe: index.is_multiple_of(10),
                        pts_us: index * 16_667,
                        capture_host_us: 1_000 + index,
                        send_host_us: 2_000 + index,
                    })
                    .unwrap();
            }
        });

        assert!(reader.wait_connected(Duration::from_secs(2)));
        let mut received = 0u64;
        while reader
            .read_next(&stop_r, |frame| {
                assert_eq!(frame.pts_us, received * 16_667);
                assert_eq!(frame.keyframe, received.is_multiple_of(10));
                assert_eq!(frame.capture_host_us, 1_000 + received);
                assert_eq!(frame.send_host_us, 2_000 + received);
                assert_eq!(frame.data.len(), 4_096 + (received as usize * 17));
                assert!(
                    frame
                        .data
                        .iter()
                        .all(|b| *b == (received as u8).wrapping_mul(13))
                );
                received += 1;
            })
            .unwrap()
        {}
        producer.join().unwrap();
        assert_eq!(received, 40);
    }
}
