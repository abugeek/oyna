//! `send key` prints this Mac's test key.
//! `send ADDRESS MEGABYTES [MEGABYTES_PER_SECOND]` sends generated data.
//! `send listen` is the phone side on this Mac; it needs DROP_SPIKE_DIR.
//! `send ADDRESS plain MEGABYTES` times a plain, unencrypted copy instead.
//! `send ADDRESS name` sends two small files with the same name, one by one.

use std::path::Path;
use std::time::{Duration, Instant};

use drop_spike::{hex, open_identity, port, read_packet};
use oyna_protocol::files::{FileSender, SendFile, SendLimits, SenderEvent};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

/// Repeatable data that does not compress; `offset` is always a multiple of 8.
fn fill(offset: u64, buffer: &mut [u8]) {
    for (i, part) in buffer.chunks_mut(8).enumerate() {
        let mut x = (offset / 8 + i as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        part.copy_from_slice(&(x ^ (x >> 31)).to_le_bytes()[..part.len()]);
    }
}

async fn send(address: &str, name: &str, size: u64, rate: Option<f64>) -> Result<(), String> {
    let device = open_identity(Path::new("../.build/sender"))?;
    let connect = TcpStream::connect((address, port()));
    let stream = tokio::time::timeout(Duration::from_secs(15), connect)
        .await
        .map_err(|_| "no answer in 15 s")?
        .map_err(|e| e.to_string())?;
    let _ = stream.set_nodelay(true);
    let (stream, _) = oyna_device::connect_once(stream, &device)
        .await
        .map_err(|e| e.to_string())?;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let limits = SendLimits {
        max_file_bytes: u64::MAX,
        max_transfer_bytes: u64::MAX,
        max_files: 1,
        chunk: 0,
    };
    let file = SendFile { name: name.into(), size };
    let mut sender = FileSender::new(1, &[file], limits).map_err(|e| format!("{e:?}"))?;
    let offer = sender.offer_packet().map_err(|e| e.to_string())?;
    writer.write_all(&offer).await.map_err(|e| e.to_string())?;
    writer.flush().await.map_err(|e| e.to_string())?;

    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0u8; 16 * 1024];
    let (started, mut stall, mut tenth) = (Instant::now(), Duration::ZERO, 0);
    loop {
        while let Some(chunk) = sender.next_chunk() {
            let bytes = &mut buffer[..chunk.max_len as usize];
            fill(chunk.offset, bytes);
            hash.update(bytes);
            let packet = sender
                .data_packet(chunk.file_index, chunk.offset, bytes)
                .map_err(|e| format!("{e:?}"))?;
            let sent = sender.sent_bytes();
            writer
                .write_all(&packet)
                .await
                .map_err(|e| format!("stopped at {sent} bytes: {e}"))?;
            if sent * 10 / size > tenth {
                tenth = sent * 10 / size;
                println!("  {}% at {:.1} s", tenth * 10, started.elapsed().as_secs_f64());
            }
            if let Some(rate) = rate {
                let due = Duration::from_secs_f64(sent as f64 / (rate * 1e6));
                tokio::time::sleep(due.saturating_sub(started.elapsed())).await;
            }
        }
        writer.flush().await.map_err(|e| e.to_string())?;
        let waiting = Instant::now();
        let (kind, payload) = tokio::time::timeout(Duration::from_secs(120), read_packet(&mut reader))
            .await
            .map_err(|_| format!("phone silent for 120 s at {} bytes", sender.sent_bytes()))?
            .map_err(|e| format!("stopped at {} bytes: {e}", sender.sent_bytes()))?;
        stall = stall.max(waiting.elapsed());
        match sender.on_packet(kind, &payload) {
            SenderEvent::Done { status: 0, saved: 1 } => break,
            SenderEvent::Accepted | SenderEvent::Credit | SenderEvent::Ignored => {}
            other => return Err(format!("{other:?} at {} bytes", sender.sent_bytes())),
        }
    }
    let seconds = started.elapsed().as_secs_f64();
    println!(
        "OK {name} bytes={size} seconds={seconds:.1} speed={:.1}MB/s longest_wait={:.1}s sha256={}",
        size as f64 / 1e6 / seconds,
        stall.as_secs_f64(),
        hex(hash.finish().as_ref())
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["key"] => {
            let device = open_identity(Path::new("../.build/sender"))?;
            println!("{}", hex(device.identity().public_key()));
            Ok(())
        }
        ["listen"] => {
            // The listener owns its runtime, so it must not start inside this one.
            let code = tokio::task::spawn_blocking(|| drop_spike::drop_spike_start());
            assert_eq!(code.await.map_err(|e| e.to_string())?, 0);
            std::future::pending().await
        }
        [address, "name"] => {
            send(address, "same name.txt", 1000, None).await?;
            send(address, "same name.txt", 1000, None).await
        }
        [address, "plain", megabytes] => {
            let count = megabytes.parse::<usize>().map_err(|e| e.to_string())? * 1_000_000 / 65_536;
            let (mut stream, block) = (
                TcpStream::connect((address, port() + 1)).await.map_err(|e| e.to_string())?,
                vec![0x5a; 65_536],
            );
            let started = Instant::now();
            for _ in 0..count {
                stream.write_all(&block).await.map_err(|e| e.to_string())?;
            }
            stream.shutdown().await.map_err(|e| e.to_string())?;
            tokio::io::AsyncReadExt::read_u8(&mut stream).await.map_err(|e| e.to_string())?;
            let speed = (count * 65_536) as f64 / 1e6 / started.elapsed().as_secs_f64();
            println!("OK plain copy speed={speed:.1}MB/s");
            Ok(())
        }
        [address, megabytes, ref rate @ ..] => {
            let size = megabytes.parse::<u64>().map_err(|e| e.to_string())? * 1_000_000;
            let rate = rate.first().map(|r| r.parse::<f64>()).transpose();
            send(address, "test.bin", size, rate.map_err(|e| e.to_string())?).await
        }
        _ => Err("usage: send key | ADDRESS MEGABYTES [MB_PER_SECOND] | ADDRESS name".into()),
    }
}
