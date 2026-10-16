//! Asynchronous background session tasks for each connected Mac Mini.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::time::{interval, Duration};

use orchardpane_mac_input_bridge::KeyAction;
use orchardpane_rfb_protocol::decoder::{CursorShape, DecodedUpdate};
use orchardpane_rfb_protocol::{
    connect_split, Credentials, DirtyRect, RfbError, ServerEvent, ServerInit,
};

#[derive(Debug)]
pub(crate) enum SessionCommand {
    KeyEvent {
        down: bool,
        keysym: u32,
    },
    ExecuteChord(Vec<KeyAction>),
    PointerEvent {
        button_mask: u8,
        x: u16,
        y: u16,
    },
    WheelSteps {
        x: u16,
        y: u16,
        steps_x: i32,
        steps_y: i32,
    },
    ClientClipboard(String),
    Disconnect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FrameBatchPayload {
    pub mac_id: String,
    pub rects: Vec<DirtyRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CursorUpdatePayload {
    pub mac_id: String,
    pub cursor: CursorShape,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClipboardPayload {
    pub mac_id: String,
    pub text: String,
}

#[derive(Debug)]
pub(crate) struct MacSessionHandle {
    pub server_init: ServerInit,
    pub cmd_tx: mpsc::Sender<SessionCommand>,
}

impl MacSessionHandle {
    pub(crate) async fn spawn(
        app: AppHandle,
        mac_id: String,
        host: &str,
        port: u16,
        creds: &Credentials,
    ) -> Result<Self, RfbError> {
        let (server_init, mut reader, mut writer) = connect_split(host, port, creds).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<SessionCommand>(256);
        let write_mac_id = mac_id.clone();
        let read_mac_id = mac_id;

        tokio::spawn(async move {
            let mut poll_ticker = interval(Duration::from_millis(16));
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            SessionCommand::KeyEvent { down, keysym } => {
                                if let Err(e) = writer.send_key_event(down, keysym).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send key event");
                                }
                            }
                            SessionCommand::ExecuteChord(chord) => {
                                for step in chord {
                                    if let Err(e) = writer.send_key_event(step.down, step.keysym).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send chord step");
                                    }
                                    if step.down {
                                        tokio::time::sleep(Duration::from_millis(18)).await;
                                    } else {
                                        tokio::time::sleep(Duration::from_millis(12)).await;
                                    }
                                }
                            }
                            SessionCommand::PointerEvent { button_mask, x, y } => {
                                if let Err(e) = writer.send_pointer_event(button_mask, x, y).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send pointer event");
                                }
                            }
                            SessionCommand::WheelSteps { x, y, steps_x, steps_y } => {
                                let v_mask = if steps_y < 0 { 8u8 } else { 16u8 };
                                for _ in 0..steps_y.unsigned_abs().min(8) {
                                    if let Err(e) = writer.send_pointer_event(v_mask, x, y).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send vertical scroll wheel event");
                                    }
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                                let h_mask = if steps_x < 0 { 32u8 } else { 64u8 };
                                for _ in 0..steps_x.unsigned_abs().min(8) {
                                    if let Err(e) = writer.send_pointer_event(h_mask, x, y).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send horizontal scroll wheel event");
                                    }
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                            }
                            SessionCommand::ClientClipboard(text) => {
                                if let Err(e) = writer.send_client_cut_text(&text).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send clipboard text");
                                }
                            }
                            SessionCommand::Disconnect => {
                                tracing::info!(mac_id = %write_mac_id, "Disconnecting RFB session loop");
                                break;
                            }
                        }
                    }
                    _ = poll_ticker.tick() => {
                        if let Err(e) = writer.request_framebuffer_update(true).await {
                            tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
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
                                    if let Err(e) = app.emit(
                                        "mac-cursor-update",
                                        CursorUpdatePayload {
                                            mac_id: read_mac_id.clone(),
                                            cursor: c,
                                        },
                                    ) {
                                        tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-cursor-update");
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !rects.is_empty() {
                            if let Err(e) = app.emit(
                                "mac-frame-update",
                                FrameBatchPayload {
                                    mac_id: read_mac_id.clone(),
                                    rects,
                                },
                            ) {
                                tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-frame-update");
                            }
                        }
                    }
                    ServerEvent::RemoteClipboard(text) => {
                        if let Err(e) = app.emit(
                            "mac-clipboard-update",
                            ClipboardPayload {
                                mac_id: read_mac_id.clone(),
                                text,
                            },
                        ) {
                            tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-clipboard-update");
                        }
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
