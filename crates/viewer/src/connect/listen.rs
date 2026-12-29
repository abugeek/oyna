//! The audio connection deliberately has no input handle, codec fallback or resume.
use super::{ViewerRuntime, connect_device};
use crate::sink::AudioPacket;
use oyna_protocol::{
    AudioEncoding, AudioHeader, HEADER_SIZE, TYPE_AUDIO, TYPE_LISTEN, decode_header, opus_frames,
    packet,
};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

async fn read<R: AsyncRead + Unpin>(reader: &mut R, kind: u8) -> Result<Vec<u8>, String> {
    let mut bytes = [0; HEADER_SIZE];
    reader
        .read_exact(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    let header = decode_header(&bytes).map_err(|e| e.to_string())?;
    let length = header.payload_len_usize().map_err(|e| e.to_string())?;
    if header.raw_type != kind || !(1..=8192).contains(&length) {
        return Err("invalid listen packet".into());
    }
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|e| e.to_string())?;
    Ok(body)
}

impl ViewerRuntime {
    /// Receives only Opus from the selected paired device. Drop the future to stop.
    ///
    /// # Errors
    /// Returns an error on identity mismatch, unsupported hosts, invalid audio or disconnection.
    pub async fn listen(
        &self,
        host: &str,
        port: u16,
        expected: [u8; 32],
        mut deliver: impl FnMut(AudioPacket<'_>) + Send,
    ) -> Result<(), String> {
        let runtime = self.device.as_ref().ok_or("device identity required")?;
        let personal = || {
            runtime.trust().lock().is_ok_and(|store| {
                !store.is_revoked(&expected)
                    && store
                        .device(&expected)
                        .is_some_and(oyna_core::TrustedDevice::is_mine)
            })
        };
        if !personal() {
            return Err("listening requires My Devices".into());
        }
        let mut stream = tokio::time::timeout(Duration::from_secs(15), async {
            let mut link = connect_device(&format!("{host}:{port}"), runtime)
                .await
                .map_err(|e| e.to_string())?;
            if link.host_key != Some(expected) {
                return Err("unexpected audio source".to_owned());
            }
            link.stream
                .write_all(&packet(TYPE_LISTEN, 0, &[1]))
                .await
                .map_err(|e| e.to_string())?;
            if read(&mut link.stream, TYPE_LISTEN).await? != [1] {
                return Err("unsupported listen version".to_owned());
            }
            Ok(link.stream)
        })
        .await
        .map_err(|_| "listening timed out")??;
        let receive = async {
            loop {
                let body = read(&mut stream, TYPE_AUDIO).await?;
                let header = AudioHeader::decode(&body).map_err(|e| e.to_string())?;
                if header.sample_rate != 48000
                    || header.channels != 2
                    || header.parameter != 960
                    || header.encoding != 2
                {
                    return Err("unexpected audio format".to_owned());
                }
                for frame in opus_frames(&body).map_err(|e| e.to_string())? {
                    if !(1..=1275).contains(&frame.len()) {
                        return Err("invalid Opus frame".into());
                    }
                    deliver(AudioPacket {
                        pts_us: header.pts_us,
                        sample_rate: header.sample_rate,
                        channels: header.channels,
                        encoding: AudioEncoding::Opus,
                        samples_per_frame: header.parameter,
                        data: frame,
                        lost_before: 0,
                    });
                }
            }
        };
        let revoked = async {
            while personal() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err("audio source removed".to_owned())
        };
        tokio::select! { result = receive => result, result = revoked => result }
    }
}
