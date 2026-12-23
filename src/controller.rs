use crate::audio_bridge::{AudioBridge, AudioEvent};
use crate::config::Config;
use crate::gui_bridge::{GuiBridge, GuiEvent};
use crate::net_link::{NetCommand, NetEvent};
use crate::protocol::ServerMessage;
use crate::state_machine::SystemState;
use serde_json;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::process::Command;
use std::process::Stdio;
use tokio::sync::broadcast;

pub struct CoreController {
    state: SystemState,
    current_session_id: Option<String>,
    should_mute_mic: bool,
    /// Session is open: microphone audio is streamed to the server.
    session_active: bool,
    /// Server hello has been received on the current WebSocket.
    hello_received: bool,
    config: Config,
    net_tx: mpsc::Sender<NetCommand>,
    audio_bridge: Arc<AudioBridge>,
    gui_bridge: Arc<GuiBridge>,
    state_tx: broadcast::Sender<SystemState>,
}

impl CoreController {
    pub fn new(
        config: Config,
        net_tx: mpsc::Sender<NetCommand>,
        audio_bridge: Arc<AudioBridge>,
        gui_bridge: Arc<GuiBridge>,
    ) -> Self {
        let (state_tx, _) = broadcast::channel(100);
        Self {
            state: SystemState::Idle,
            current_session_id: None,
            should_mute_mic: false,
            session_active: false,
            hello_received: false,
            config,
            net_tx,
            audio_bridge,
            gui_bridge,
            state_tx,
        }
    }

    /// 订阅 SystemState 广播
    pub fn subscribe(&self) -> broadcast::Receiver<SystemState> {
        self.state_tx.subscribe()
    }

    /// 广播状态变化
    fn broadcast_state(&self) {
        log::info!("[State Broadcast] State changed to: {:?}", self.state);
        let _ = self.state_tx.send(self.state);
    }

    // 处理来自 NetLink 的事件
    pub async fn handle_net_event(&mut self, event: NetEvent) {
        match event {
            NetEvent::Text(text) => self.process_server_text(text).await,
            NetEvent::Binary(data) => self.process_server_audio(data).await,
            NetEvent::Connected => {
                log::info!("WebSocket Connected");
                if let Err(e) = self.gui_bridge.send_message(r#"{"state": 3}"#).await {
                    log::error!("Failed to send to GUI: {}", e);
                }
            }
            NetEvent::Disconnected => {
                // A drop while the session is still open is a network failure;
                // an intentional end (session_close) has already cleared it.
                let unexpected = self.session_active;
                log::info!(
                    "WebSocket Disconnected; session closed (unexpected={})",
                    unexpected
                );
                self.session_active = false;
                self.hello_received = false;
                self.should_mute_mic = true;
                self.state = if unexpected {
                    SystemState::NetworkError
                } else {
                    SystemState::Idle
                };
                self.broadcast_state();
                if let Err(e) = self.gui_bridge.send_message(r#"{"state": 3}"#).await {
                    log::error!("Failed to send to GUI: {}", e);
                }
            }
        }
    }

    // 处理来自服务器的文本消息
    async fn process_server_text(&mut self, text: String) {
        log::info!("Received Text from Server: {}", text);

        let msg: ServerMessage = match serde_json::from_str(&text) {
            Ok(msg) => msg,
            Err(_) => {
                // 可能不是JSON，忽略
                return;
            }
        };

        if let Some(sid) = &msg.session_id {
            if self.current_session_id.as_deref() != Some(sid) {
                log::info!("New Session ID: {}", sid);
                self.current_session_id = Some(sid.clone());
            }
        }

        match msg.msg_type.as_str() {
            "hello" => {
                self.hello_received = true;
                log::info!("Server Hello received");
                if self.session_active {
                    log::info!("Starting listen for the active session");
                    // Send the listen command with the current session_id.
                    self.send_auto_listen_command().await;
                } else {
                    log::info!("No active session; closing connection");
                    if let Err(e) = self.net_tx.send(NetCommand::Close).await {
                        log::error!("Failed to close connection: {}", e);
                    }
                }
            }
            "iot" => {
                if let Some(cmd) = &msg.command {
                    log::info!("Processing IoT Command: {}", cmd);
                }
                
                // Fallback: 把接收到的完整 JSON 传递给外部脚本执行
                let fallback_script = "./scripts/mcp_iot_fallback.sh";
                let text_clone = text.clone();
                tokio::spawn(async move {
                    let mut child = match Command::new(fallback_script)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                    {
                        Ok(c) => c,
                        Err(e) => {
                            log::error!("Failed to spawn IoT fallback script {}: {}", fallback_script, e);
                            return;
                        }
                    };
                    
                    if let Some(mut stdin) = child.stdin.take() {
                        use tokio::io::AsyncWriteExt;
                        if let Err(e) = stdin.write_all(text_clone.as_bytes()).await {
                            log::error!("Failed to write to IoT fallback script stdin: {}", e);
                        }
                    }
                    
                    match child.wait_with_output().await {
                        Ok(output) => {
                            if !output.status.success() {
                                let err_str = String::from_utf8_lossy(&output.stderr);
                                log::error!("IoT fallback script failed: {}", err_str);
                            } else {
                                let out_str = String::from_utf8_lossy(&output.stdout);
                                if !out_str.trim().is_empty() {
                                    log::info!("IoT fallback script output: {}", out_str);
                                }
                            }
                        }
                        Err(e) => {
                            log::error!("Failed to wait for IoT fallback script: {}", e);
                        }
                    }
                });
            }
            "tts" => {
                if let Some(state) = &msg.state {
                    if state == "start" || state == "sentence_start" {
                        self.should_mute_mic = true;
                        // The server sends tts start/sentence_start before the
                        // audio is actually ready; keep Processing (thinking)
                        // and switch to Speaking on the first audio packet in
                        // process_server_audio().
                        if self.state != SystemState::Processing
                            && self.state != SystemState::Speaking
                        {
                            self.state = SystemState::Processing;
                            self.broadcast_state();
                        }
                        log::info!("TTS started (state={}); muting mic, sending state 6 to GUI", state);
                        if let Err(e) = self.gui_bridge.send_message(r#"{"state": 6}"#).await {
                            log::error!("Failed to send state 6 to GUI: {}", e);
                        }
                    } else if state == "sentence_end" {
                        // A TTS stream may contain several sentences; keep the mic
                        // muted until the final "stop".
                        log::info!("TTS sentence ended; keeping mic muted");
                    } else if state == "stop" {
                        self.should_mute_mic = false;
                        self.state = SystemState::Idle;
                        self.broadcast_state();
                        log::info!("TTS stopped; unmuting mic, sending state 3 to GUI");
                        if let Err(e) = self.gui_bridge.send_message(r#"{"state": 3}"#).await {
                            log::error!("Failed to send state 3 to GUI: {}", e);
                        }
                        if self.session_active {
                            // Re-arm listening for a possible follow-up turn in
                            // the same session.
                            log::info!("TTS stopped; re-arming listening");
                            self.send_auto_listen_command().await;
                        }
                    }
                }

                if let Some(t) = msg.text {
                    log::info!("TTS: {}", t);
                    // Show TTS text in the GUI only when enabled.
                    if self.config.enable_tts_display {
                        if let Err(e) = self.gui_bridge.send_message(&text).await {
                            log::error!("Failed to send TTS text to GUI: {}", e);
                        }
                    }
                }
            }
            "stt" => {
                if let Some(text_content) = msg.text {
                    log::info!("STT Result: {}", text_content);
                }
                // Recognition is done; the server is now generating the reply
                // (the next state change is tts start / Speaking).
                if self.state != SystemState::Processing {
                    self.state = SystemState::Processing;
                    self.broadcast_state();
                }
            }
            other => {
                log::warn!("Unhandled message type: {}", other);
            }
        }
    }

    // 处理来自服务器的音频数据
    async fn process_server_audio(&mut self, data: Vec<u8>) {
        if self.state != SystemState::Speaking {
            self.state = SystemState::Speaking;
            self.broadcast_state();
            if let Err(e) = self.gui_bridge.send_message(r#"{"state": 6}"#).await {
                log::error!("Failed to send to GUI: {}", e);
            }
        }
        if let Err(e) = self.audio_bridge.send_audio(&data).await {
            log::error!("Failed to send to Audio: {}", e);
        }
    }

    // 发送自动监听命令
    async fn send_auto_listen_command(&self) {
        let session_id = self.current_session_id.as_deref().unwrap_or("");
        let listen_cmd = format!(
            r#"{{"session_id":"{}","type":"listen","state":"start","mode":"auto"}}"#,
            session_id
        );
        if let Err(e) = self.net_tx.send(NetCommand::SendText(listen_cmd)).await {
            log::error!("Failed to send loop listen command: {}", e);
        }
    }

    // 处理来自 AudioBridge 的事件
    pub async fn handle_audio_event(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::AudioData(data) => {
                if self.should_mute_mic || !self.session_active {
                    return;
                }
                if self.state != SystemState::Listening {
                    self.state = SystemState::Listening;
                    self.broadcast_state();
                    if let Err(e) = self.gui_bridge.send_message(r#"{"state": 5}"#).await {
                        log::error!("Failed to send to GUI: {}", e);
                    }
                }
                if let Err(e) = self.net_tx.send(NetCommand::SendBinary(data)).await {
                    log::error!("Failed to send audio to NetLink: {}", e);
                }
            }
        }
    }

    // 处理来自 GuiBridge 的事件
    pub async fn handle_gui_event(&mut self, event: GuiEvent) {
        let GuiEvent::Message(msg) = event;
        log::info!("Received Message from GUI: {}", msg);

        // Local session control; do not forward it to the cloud.
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&msg) {
            if value.get("type").and_then(|v| v.as_str()) == Some("session") {
                match value.get("state").and_then(|v| v.as_str()) {
                    Some("start") => {
                        self.session_open().await;
                        return;
                    }
                    Some("stop") => {
                        self.session_close().await;
                        return;
                    }
                    _ => {}
                }
            }
            if value.get("type").and_then(|v| v.as_str()) == Some("abort") {
                // Forward abort to the server, then resume listening in the
                // same session so the conversation context is preserved.
                if let Err(e) = self.net_tx.send(NetCommand::SendText(msg)).await {
                    log::error!("Failed to send abort to NetLink: {}", e);
                }
                self.should_mute_mic = false;
                self.state = SystemState::Listening;
                self.broadcast_state();
                log::info!("Abort received; resuming listening");
                if self.session_active && self.hello_received {
                    self.send_auto_listen_command().await;
                }
                return;
            }
        }

        if let Err(e) = self.net_tx.send(NetCommand::SendText(msg)).await {
            log::error!("Failed to send text to NetLink: {}", e);
        }
    }

    async fn session_open(&mut self) {
        if self.session_active {
            self.should_mute_mic = false;
            self.state = SystemState::Listening;
            self.broadcast_state();
            if self.hello_received {
                log::info!("Session already active; re-arming listening");
                self.send_auto_listen_command().await;
            }
            return;
        }
        self.session_active = true;
        self.should_mute_mic = false;
        self.state = SystemState::Listening;
        self.broadcast_state();
        if self.hello_received {
            log::info!("Session opened (listening)");
            self.send_auto_listen_command().await;
        } else if let Err(e) = self.net_tx.send(NetCommand::Open).await {
            log::error!("Failed to open WebSocket: {}", e);
        } else {
            log::info!("Session requested; opening WebSocket");
        }
    }

    async fn session_close(&mut self) {
        if !self.session_active {
            return;
        }
        self.session_active = false;
        self.hello_received = false;
        self.should_mute_mic = true;
        self.state = SystemState::Idle;
        self.broadcast_state();
        let session_id = self.current_session_id.as_deref().unwrap_or("");
        let stop = format!(
            r#"{{"session_id":"{}","type":"listen","state":"stop"}}"#,
            session_id
        );
        if let Err(e) = self.net_tx.send(NetCommand::SendText(stop)).await {
            log::error!("Failed to send listen stop: {}", e);
        }
        if let Err(e) = self.net_tx.send(NetCommand::Close).await {
            log::error!("Failed to close WebSocket: {}", e);
        }
        log::info!("Session closed (mic muted)");
    }
}
