use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
}

impl Default for VideoCodec {
    fn default() -> Self {
        Self::H264
    }
}

impl VideoCodec {
    pub fn label(&self) -> &'static str {
        match self {
            Self::H264 => "H.264 (AVC 硬件编码)",
            Self::Hevc => "HEVC (H.265 硬件编码)",
        }
    }

    pub fn short_name(&self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureMode {
    /// Capture the primary monitor via WGC (works with borderless/exclusive/virtual displays)
    Monitor,
    /// Capture the detected game window HWND via WGC (falls back to Monitor if window fails)
    GameWindow,
}

impl Default for CaptureMode {
    fn default() -> Self {
        Self::Monitor
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioCaptureMode {
    /// Capture full system default speaker output (WASAPI loopback)
    AllSystem,
    /// Capture only specific app audio streams via Windows 10/11 WASAPI Process Loopback (e.g. active game + Discord)
    PerApp,
}

impl Default for AudioCaptureMode {
    fn default() -> Self {
        Self::AllSystem
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShareProvider {
    GoogleDrive,
    CustomServer,
}

impl Default for ShareProvider {
    fn default() -> Self {
        Self::GoogleDrive
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoCloudUploadMode {
    #[default]
    Manual,
    Immediate,
    WhenOverThreshold,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub output_dir: String,
    pub max_storage_gb: f64,
    pub codec: VideoCodec,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub capture_mode: CaptureMode,
    pub capture_system_audio: bool,
    pub audio_mode: AudioCaptureMode,
    pub audio_include_active_game: bool,
    pub audio_app_whitelist: Vec<String>,
    pub sys_audio_volume: f32,
    pub capture_mic_audio: bool,
    pub mic_device_id: String,
    pub mic_audio_volume: f32,
    pub auto_record: bool,
    pub auto_detect_fullscreen: bool,
    pub smart_match_only: bool,
    pub match_start_delay_sec: u32,
    pub lobby_grace_sec: u32,
    pub tarkov_log_dir: String,
    pub r6_dir: String,
    /// User-specified installation / data directories keyed by supported game id (e.g. "tarkov", "r6siege", "cs2").
    #[serde(default)]
    pub custom_game_paths: HashMap<String, String>,
    pub stop_grace_sec: u32,
    pub dark_mode: bool,
    #[serde(default = "default_theme_preset")]
    pub theme_preset: String,
    #[serde(default)]
    pub accent_hex: String,
    pub share_provider: ShareProvider,
    pub gdrive_client_id: String,
    pub gdrive_client_secret: String,
    pub gdrive_folder_name: String,
    pub gdrive_max_storage_gb: f64,
    /// Download speed limit in MB/s for Google Drive videos (0.0 = unlimited).
    pub gdrive_download_limit_mbps: f64,
    pub share_server_url: String,
    pub share_server_token: String,
    pub auto_cloud_upload: AutoCloudUploadMode,
    pub auto_cloud_threshold_gb: f64,
    pub auto_cloud_delete_local: bool,
    pub bookmark_hotkey: String,
    pub bookmark_sound: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub ignored_update_version: String,
    #[serde(default = "default_update_repo")]
    pub update_repo: String,
    #[serde(default)]
    pub update_github_token: String,
    pub game_watchlist: Vec<String>,
}

fn default_theme_preset() -> String {
    "insights".to_string()
}

fn default_true() -> bool {
    true
}

fn default_update_repo() -> String {
    "ALiingg/Vigil".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        let default_dir = std::env::var("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Videos").join("Vigil"))
            .unwrap_or_else(|_| PathBuf::from("C:\\Videos\\Vigil"));

        Self {
            output_dir: default_dir.to_string_lossy().to_string(),
            max_storage_gb: 80.0,
            codec: VideoCodec::H264,
            fps: 60,
            bitrate_kbps: 20_000,
            capture_mode: CaptureMode::Monitor,
            capture_system_audio: true,
            audio_mode: AudioCaptureMode::AllSystem,
            audio_include_active_game: true,
            audio_app_whitelist: vec!["Discord.exe".to_string()],
            sys_audio_volume: 1.0,
            capture_mic_audio: false,
            mic_device_id: String::new(),
            mic_audio_volume: 1.0,
            auto_record: true,
            auto_detect_fullscreen: false,
            smart_match_only: true,
            match_start_delay_sec: 3,
            lobby_grace_sec: 60,
            tarkov_log_dir: crate::match_detector::default_tarkov_log_dir(),
            r6_dir: crate::match_detector::default_r6_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            custom_game_paths: HashMap::new(),
            stop_grace_sec: 15,
            dark_mode: true,
            theme_preset: default_theme_preset(),
            accent_hex: String::new(),
            share_provider: ShareProvider::GoogleDrive,
            gdrive_client_id: String::new(),
            gdrive_client_secret: String::new(),
            gdrive_folder_name: "Vigil Clips".to_string(),
            gdrive_max_storage_gb: 0.0,
            gdrive_download_limit_mbps: 0.0,
            share_server_url: String::new(),
            share_server_token: String::new(),
            auto_cloud_upload: AutoCloudUploadMode::Manual,
            auto_cloud_threshold_gb: 10.0,
            auto_cloud_delete_local: true,
            bookmark_hotkey: "F8".to_string(),
            bookmark_sound: true,
            auto_check_updates: true,
            ignored_update_version: String::new(),
            update_repo: default_update_repo(),
            update_github_token: String::new(),
            game_watchlist: vec![
                "EscapeFromTarkov.exe".to_string(),
                "RainbowSix.exe".to_string(),
                "DeltaForceClient-Win64-Shipping.exe".to_string(),
                "cs2.exe".to_string(),
                "VALORANT-Win64-Shipping.exe".to_string(),
                "League of Legends.exe".to_string(),
                "Cities2.exe".to_string(),
            ],
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        base.join("Vigil").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            let clean = text.trim_start_matches('\u{feff}');
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(clean) {
                cfg.sanitize();
                return cfg;
            }
        }
        // Seamless migration from previous ClipLite-RS config (keeps Synology URL/token & watchlist)
        if let Ok(appdata) = std::env::var("APPDATA") {
            let legacy = PathBuf::from(appdata).join("ClipLite-RS").join("config.json");
            if let Ok(text) = fs::read_to_string(&legacy) {
                let clean = text.trim_start_matches('\u{feff}');
                if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(clean) {
                    cfg.sanitize();
                    let _ = cfg.save();
                    return cfg;
                }
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn sanitize(&mut self) {
        if self.fps < 15 {
            self.fps = 30;
        } else if self.fps > 120 {
            self.fps = 120;
        }
        if self.bitrate_kbps < 2_000 {
            self.bitrate_kbps = 2_000;
        } else if self.bitrate_kbps > 100_000 {
            self.bitrate_kbps = 100_000;
        }
        if self.max_storage_gb < 2.0 {
            self.max_storage_gb = 2.0;
        }
        if self.stop_grace_sec < 3 {
            self.stop_grace_sec = 3;
        }
        if self.match_start_delay_sec < 1 {
            self.match_start_delay_sec = 1;
        }
        if self.lobby_grace_sec < 5 {
            self.lobby_grace_sec = 5;
        }
        if self.tarkov_log_dir.trim().is_empty() {
            self.tarkov_log_dir = crate::match_detector::default_tarkov_log_dir();
        }
        if !self.auto_cloud_threshold_gb.is_finite() || self.auto_cloud_threshold_gb < 1.0 {
            self.auto_cloud_threshold_gb = 10.0;
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录: {e}"))?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        fs::write(&path, json).map_err(|e| format!("写入配置失败: {e}"))
    }
}
