use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::{borrow::Cow, fs, path::Path, path::PathBuf};
use uuid::Uuid;
use crate::mcp_gateway::ExternalToolConfig;

const CONFIG_FILE_NAME: &str = "xiaozhi_config.json";

/// Config file location. Defaults to `./xiaozhi_config.json` (the current
/// directory) and can be overridden once at start-up with `--config <path>`.
static CONFIG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// 网络下发流的编码格式（源格式）
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AudioStreamFormat {
    Opus,
    Mp3,
    Pcm,
}

impl AudioStreamFormat {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Opus => "opus",
            Self::Mp3 => "mp3",
            Self::Pcm => "pcm",
        }
    }
}

impl std::fmt::Display for AudioStreamFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct McpConfig {
    pub enabled: bool,
    #[serde(default)]
    pub tools: Vec<ExternalToolConfig>,
}

fn default_true() -> bool {
    true
}

/// Connection to the `marusia-d` REST API (state indication on the speaker).
/// An empty `url` disables the adapter completely: no task, no HTTP requests.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct MarusiaDConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_marusia_owner")]
    pub owner: String,
    #[serde(default = "default_marusia_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_marusia_owner() -> String {
    "xiaozhi".to_string()
}

fn default_marusia_timeout_ms() -> u64 {
    1000
}

impl Default for MarusiaDConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            owner: default_marusia_owner(),
            timeout_ms: default_marusia_timeout_ms(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Config {
    // 音频设备配置
    pub capture_device: Cow<'static, str>,
    pub playback_device: Cow<'static, str>,
    pub stream_format: AudioStreamFormat,
    pub playback_sample_rate: u32,
    pub playback_channels: u32,
    pub playback_period_size: usize,

    // GUI进程配置
    pub gui_local_port: u16,
    pub gui_remote_port: u16,
    pub gui_local_ip: Cow<'static, str>,
    pub gui_remote_ip: Cow<'static, str>,
    pub gui_buffer_size: usize,

    // 网络配置（静态部分）
    pub ws_url: Cow<'static, str>,
    pub ota_url: Cow<'static, str>,
    pub ws_token: Cow<'static, str>,

    // 设备标识（动态部分，可在运行时修改）
    pub device_id: String,
    pub client_id: String,

    // Hello消息参数
    pub hello_format: Cow<'static, str>,
    pub hello_sample_rate: u32,
    pub hello_channels: u8,
    pub hello_frame_duration: u32,

    // 功能开关
    pub enable_tts_display: bool,
    /// Open a listening session automatically after hello and after TTS.
    #[serde(default = "default_true")]
    pub auto_listen: bool,

    // MCP配置
    pub mcp: McpConfig,

    /// State indication adapter (`marusia-d` REST). Absent in old configs.
    #[serde(default)]
    pub marusia_d: MarusiaDConfig,
}

impl Config {
    /// Sets the config file path. Call once, before the first config access;
    /// later calls are ignored.
    pub fn set_config_path(path: PathBuf) {
        let _ = CONFIG_PATH.set(path);
    }

    /// Client identity derived from the device identity: the same `Device-Id`
    /// always yields the same `Client-Id`, on any machine and after any number
    /// of restarts, so the pair can never drift apart.
    pub fn derive_client_id(device_id: &str) -> String {
        // Fixed name space for the xiaozhi client ids; any constant works, it
        // only has to stay the same forever.
        const CLIENT_ID_NAMESPACE: Uuid =
            Uuid::from_u128(0x6f1c3f5e_9a2b_4d7c_8e10_5b3a7c9d2f41);
        Uuid::new_v5(&CLIENT_ID_NAMESPACE, device_id.as_bytes()).to_string()
    }

    /// 返回配置文件路径
    fn config_path() -> &'static Path {
        CONFIG_PATH.get_or_init(|| PathBuf::from(CONFIG_FILE_NAME))
    }

    /// 从编译时设置的环境变量创建配置
    /// 所有参数都在编译时从 config.toml 中读取
    fn default_from_build() -> Result<Self, &'static str> {
        // 解析编译时嵌入的 stream_format 字符串为枚举
        let stream_format = match env!("AUDIO_STREAM_FORMAT") {
            "opus" => AudioStreamFormat::Opus,
            "mp3" => AudioStreamFormat::Mp3,
            "pcm" => AudioStreamFormat::Pcm,
            _ => return Err("Invalid AUDIO_STREAM_FORMAT value"),
        };

        Ok(Self {
            // 音频设备配置
            capture_device: Cow::Borrowed(env!("AUDIO_CAPTURE_DEVICE")),
            playback_device: Cow::Borrowed(env!("AUDIO_PLAYBACK_DEVICE")),
            stream_format,
            playback_sample_rate: env!("AUDIO_PLAYBACK_SAMPLE_RATE")
                .parse()
                .map_err(|_| "Failed to parse AUDIO_PLAYBACK_SAMPLE_RATE")?,
            playback_channels: env!("AUDIO_PLAYBACK_CHANNELS")
                .parse()
                .map_err(|_| "Failed to parse AUDIO_PLAYBACK_CHANNELS")?,
            playback_period_size: env!("AUDIO_PLAYBACK_PERIOD_SIZE")
                .parse()
                .map_err(|_| "Failed to parse AUDIO_PLAYBACK_PERIOD_SIZE")?,

            // GUI进程配置
            gui_local_port: env!("GUI_LOCAL_PORT")
                .parse()
                .map_err(|_| "Failed to parse GUI_LOCAL_PORT")?,
            gui_remote_port: env!("GUI_REMOTE_PORT")
                .parse()
                .map_err(|_| "Failed to parse GUI_REMOTE_PORT")?,
            gui_local_ip: Cow::Borrowed(env!("GUI_LOCAL_IP")),
            gui_remote_ip: Cow::Borrowed(env!("GUI_REMOTE_IP")),
            gui_buffer_size: env!("GUI_BUFFER_SIZE")
                .parse()
                .map_err(|_| "Failed to parse GUI_BUFFER_SIZE")?,

            // 网络配置
            ws_url: Cow::Borrowed(env!("WS_URL")),
            ota_url: Cow::Borrowed(env!("OTA_URL")),
            ws_token: Cow::Borrowed(env!("WS_TOKEN")),

            // 设备标识初始化为config.toml中的值
            device_id: env!("DEVICE_ID").to_string(),
            client_id: env!("CLIENT_ID").to_string(),

            // Hello消息参数
            hello_format: Cow::Borrowed(env!("HELLO_FORMAT")),
            hello_sample_rate: env!("HELLO_SAMPLE_RATE")
                .parse()
                .map_err(|_| "Failed to parse HELLO_SAMPLE_RATE")?,
            hello_channels: env!("HELLO_CHANNELS")
                .parse()
                .map_err(|_| "Failed to parse HELLO_CHANNELS")?,
            hello_frame_duration: env!("HELLO_FRAME_DURATION")
                .parse()
                .map_err(|_| "Failed to parse HELLO_FRAME_DURATION")?,

            // 功能开关
            enable_tts_display: env!("ENABLE_TTS_DISPLAY")
                .parse()
                .map_err(|_| "Failed to parse ENABLE_TTS_DISPLAY")?,
            auto_listen: env!("AUTO_LISTEN")
                .parse()
                .map_err(|_| "Failed to parse AUTO_LISTEN")?,

            // MCP配置
            mcp: serde_json::from_str(env!("MCP_CONFIG_JSON"))
                .map_err(|_| "Failed to parse MCP_CONFIG_JSON")?,

            marusia_d: MarusiaDConfig::default(),
        })
    }

    /// 校验配置参数的合法性（Fail Fast）
    pub fn validate(&self) -> anyhow::Result<()> {
        // 校验音频格式支持情况
        match self.stream_format {
            AudioStreamFormat::Opus => {
                log::info!("音频流格式校验通过: opus");
            }
            AudioStreamFormat::Mp3 => {
                anyhow::bail!(
                    "配置错误：当前版本尚未支持 mp3 格式解码，请改回 opus"
                );
            }
            AudioStreamFormat::Pcm => {
                log::info!("音频流格式校验通过: pcm (原始PCM直通)");
            }
        }

        // 校验采样率是否在合理范围
        if self.hello_sample_rate < 8000 || self.hello_sample_rate > 48000 {
            anyhow::bail!(
                "配置错误：hello采样率 {}Hz 不合法 (支持 8000-48000)",
                self.hello_sample_rate
            );
        }

        if self.playback_sample_rate < 8000 || self.playback_sample_rate > 192000 {
            anyhow::bail!(
                "配置错误：播放采样率 {}Hz 不合法 (支持 8000-192000)",
                self.playback_sample_rate
            );
        }

        let url = self.marusia_d.url.trim();
        if !url.is_empty() {
            match url::Url::parse(url) {
                Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => {}
                _ => anyhow::bail!(
                    "配置错误：marusia_d.url 必须是 http:// 或 https:// URL (сейчас: {})",
                    url
                ),
            }
            if self.marusia_d.timeout_ms == 0 {
                anyhow::bail!("配置错误：marusia_d.timeout_ms должен быть > 0");
            }
            if self.marusia_d.owner.trim().is_empty() {
                anyhow::bail!("配置错误：marusia_d.owner не может быть пустым");
            }
        }

        Ok(())
    }

    /// 加载现有配置或使用默认值创建新文件
    pub fn load_or_create() -> anyhow::Result<Self> {
        let path = Self::config_path();
        if path.exists() {
            let content = fs::read_to_string(path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            let config: Config = serde_json::from_str(&content)
                .with_context(|| format!("Failed to parse {}", path.display()))?;
            Ok(config)
        } else {
            let config = Self::default_from_build().map_err(anyhow::Error::msg)?;
            config.save()?;
            Ok(config)
        }
    }

    /// 将当前配置写回磁盘
    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::config_path();
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, json).with_context(|| format!("Failed to write {}", path.display()))
    }
}

// 为 Config 实现 Default trait，使用编译时环境变量的默认值
impl Default for Config {
    fn default() -> Self {
        Self::default_from_build()
            .expect("Failed to create default Config from build-time environment variables")
    }
}
