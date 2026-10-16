//! Asynchronous background session tasks for each connected Mac Mini.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::time::{interval, Duration};

use orchardpane_rfb_protocol::decoder::{CursorShape, DecodedUpdate};
use orchardpane_rfb_protocol::{
    connect_split, Credentials, DirtyRect, RfbError, ServerEvent, ServerInit,
};

#[derive(Debug)]
pub enum SessionCommand {
    KeyEvent { down: bool, keysym: u32 },
    PointerEvent { button_mask: u8, x: u16, y: u16 },
    WheelSteps { x: u16, y: u16, steps_x: i32, steps_y: i32 },
    ClientClipboard(String),
    Disconnect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameBatchPayload {
    pub mac_id: String,
    pub rects: Vec<DirtyRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorUpdatePayload {
    pub mac_id: String,
    pub cursor: CursorShape,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardPayload {
    pub mac_id: String,
    pub text: String,
}

pub struct MacSessionHandle {
    pub server_init: ServerInit,
    pub cmd_tx: mpsc::Sender<SessionCommand>,
}

impl MacSessionHandle {
    pub async fn spawn(
        app: AppHandle,
        mac_id: String,
        host: &str,
        port: u16,
        creds: &Credentials,
    ) -> Result<Self, RfbError> {
        let (server_init, mut reader, mut writer) = connect_split(host, port, creds).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<SessionCommand>(256);

        tokio::spawn(async move {
            let mut poll_ticker = interval(Duration::from_millis(16));
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            SessionCommand::KeyEvent { down, keysym } => {
                                let _ = writer.send_key_event(down, keysym).await;
                            }
                            SessionCommand::PointerEvent { button_mask, x, y } => {
                                let _ = writer.send_pointer_event(button_mask, x, y).await;
                            }
                            SessionCommand::WheelSteps { x, y, steps_x, steps_y } => {
                                let v_mask = if steps_y < 0 { 8u8 } else { 16u8 };
                                for _ in 0..steps_y.unsigned_abs().min(8) {
                                    let _ = writer.send_pointer_event(v_mask, x, y).await;
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                                let h_mask = if steps_x < 0 { 32u8 } else { 64u8 };
                                for _ in 0..steps_x.unsigned_abs().min(8) {
                                    let _ = writer.send_pointer_event(h_mask, x, y).await;
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                            }
                            SessionCommand::ClientClipboard(text) => {
                                let _ = writer.send_client_cut_text(&text).await;
                            }
                            SessionCommand::Disconnect => break,
                        }
                    }
                    _ = poll_ticker.tick() => {
                        if writer.request_framebuffer_update(true).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        tokio::spawn(async move {
            while let Ok(event) = reader.read_next_event().await {
                match event {
                    ServerEvent::FrameUpdates(updates) => {
                        let mut rects = Vec::new();
                        for u in updates {
                            match u {
                                DecodedUpdate::Rect(r) => rects.push(r),
                                DecodedUpdate::Cursor(c) => {
                                    let _ = app.emit(
                                        "mac-cursor-update",
                                        CursorUpdatePayload {
                                            mac_id: mac_id.clone(),
                                            cursor: c,
                                        },
                                    );
                                }
                                _ => {}
                            }
                        }
                        if !rects.is_empty() {
                            let _ = app.emit(
                                "mac-frame-update",
                                FrameBatchPayload {
                                    mac_id: mac_id.clone(),
                                    rects,
                                },
                            );
                        }
                    }
                    ServerEvent::RemoteClipboard(text) => {
                        let _ = app.emit(
                            "mac-clipboard-update",
                            ClipboardPayload {
                                mac_id: mac_id.clone(),
                                text,
                            },
                        );
                    }
                    _ => {}
                }
            }
        });

        Ok(Self {
            server_init,
            cmd_tx,
        })
    }
}
