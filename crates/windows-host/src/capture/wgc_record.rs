use super::FrameStages;
use std::io;
use std::io::Read;
use std::io::Write;
/// WGC runs in a short-lived child process. WinRT's capture teardown can fault
/// when a second session starts in the same process, so each WGC session owns a
/// fresh process and exits it after the client disconnects. The parent side of
/// the pipe is deliberately simple: fixed-size little-endian records carrying
/// one encoded access unit plus its host timestamps.
const WGC_FRAME_MAGIC: [u8; 4] = *b"OWF1";
const WGC_RECORD_FRAME: u8 = 1;
const MAX_WGC_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// magic + record kind + keyframe byte + two reserved bytes + three u64
/// timestamps + two u32 stage durations + u32 payload length.
pub(super) const WGC_RECORD_HEADER: usize = 4 + 1 + 1 + 2 + 8 + 8 + 8 + 4 + 4 + 4;

#[derive(Debug)]
pub(super) struct WgcFrameRecord<'a> {
    pub(super) keyframe: bool,
    pub(super) pts_us: u64,
    pub(super) capture_host_us: u64,
    pub(super) send_host_us: u64,
    pub(super) stages: FrameStages,
    pub(super) data: &'a [u8],
}

pub(super) fn write_frame_record(
    writer: &mut impl Write,
    data: &[u8],
    keyframe: bool,
    pts_us: u64,
    capture_host_us: u64,
    send_host_us: u64,
    stages: FrameStages,
) -> io::Result<()> {
    let data_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut header = [0u8; WGC_RECORD_HEADER];
    header[0..4].copy_from_slice(&WGC_FRAME_MAGIC);
    header[4] = WGC_RECORD_FRAME;
    header[5] = u8::from(keyframe);
    header[8..16].copy_from_slice(&pts_us.to_be_bytes());
    header[16..24].copy_from_slice(&capture_host_us.to_be_bytes());
    header[24..32].copy_from_slice(&send_host_us.to_be_bytes());
    header[32..36].copy_from_slice(&stages.capture_us.to_be_bytes());
    header[36..40].copy_from_slice(&stages.encode_us.to_be_bytes());
    header[40..44].copy_from_slice(&data_len.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(data)?;
    writer.flush()
}

/// Reads exactly `buffer.len()` bytes, returning `false` on a clean EOF before
/// any byte was read. A partial record is an error.
fn read_exact_or_eof(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated WGC worker record",
                ));
            }
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

pub(super) fn read_frame_record<'a>(
    reader: &mut impl Read,
    buffer: &'a mut Vec<u8>,
) -> io::Result<Option<WgcFrameRecord<'a>>> {
    let mut header = [0u8; WGC_RECORD_HEADER];
    if !read_exact_or_eof(reader, &mut header)? {
        return Ok(None);
    }
    if header[0..4] != WGC_FRAME_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid WGC worker record magic",
        ));
    }
    if header[4] != WGC_RECORD_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown WGC worker record kind {}", header[4]),
        ));
    }
    let length = u32::from_be_bytes(
        header[40..44]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "record length"))?,
    ) as usize;
    if length > MAX_WGC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("WGC worker frame is too large ({length} bytes)"),
        ));
    }
    buffer.resize(length, 0);
    if !read_exact_or_eof(reader, buffer)? {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "missing WGC worker frame payload",
        ));
    }
    let value = |range: std::ops::Range<usize>| -> u64 {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&header[range]);
        u64::from_be_bytes(bytes)
    };
    let word = |range: std::ops::Range<usize>| -> u32 {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&header[range]);
        u32::from_be_bytes(bytes)
    };
    Ok(Some(WgcFrameRecord {
        keyframe: header[5] != 0,
        pts_us: value(8..16),
        capture_host_us: value(16..24),
        send_host_us: value(24..32),
        stages: FrameStages {
            capture_us: word(32..36),
            encode_us: word(36..40),
        },
        data: buffer,
    }))
}
