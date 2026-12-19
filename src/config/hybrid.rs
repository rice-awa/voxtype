//! Opt-in dictation pipeline. Existing engines retain their configuration when disabled.
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, str::FromStr};

#[derive(Debug, Clone, Default, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewMode {
    #[default]
    Auto,
    Fcitx5,
    Overlay,
    None,
}
impl fmt::Display for PreviewMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Fcitx5 => "fcitx5",
            Self::Overlay => "overlay",
            Self::None => "none",
        })
    }
}
impl FromStr for PreviewMode {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "fcitx5" => Ok(Self::Fcitx5),
            "overlay" => Ok(Self::Overlay),
            "none" => Ok(Self::None),
            _ => Err("expected auto, fcitx5, overlay, or none"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HybridConfig {
    pub enabled: bool,
    pub model_dir: Option<PathBuf>,
    pub threads: usize,
    pub update_interval_ms: u64,
    /// Memory safety cutoff; never finalizes or sends on timeout.
    pub max_recording_secs: u64,
    pub cloud: HybridCloudConfig,
    pub preview: HybridPreviewConfig,
}
impl Default for HybridConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model_dir: None,
            threads: 4,
            update_interval_ms: 80,
            max_recording_secs: 900,
            cloud: Default::default(),
            preview: Default::default(),
        }
    }
}
impl HybridConfig {
    pub fn model_directory(&self) -> PathBuf {
        self.model_dir
            .clone()
            .unwrap_or_else(|| super::Config::models_dir().join("zipformer-zh-en-int8"))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HybridCloudConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub api_key_env: String,
    pub timeout_ms: u64,
}
impl Default for HybridCloudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: "https://api.deepseek.com/v1/tools/asr".into(),
            api_key_env: "DEEPSEEK_API_KEY".into(),
            timeout_ms: 5000,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HybridPreviewConfig {
    pub mode: PreviewMode,
    pub bottom_margin: u32,
    pub max_width: u32,
    pub font_size: u32,
    pub position: String,
    pub theme: String,
    pub max_lines: u32,
    pub opacity: f64,
    pub waveform: bool,
    pub animations: bool,
}
impl Default for HybridPreviewConfig {
    fn default() -> Self {
        Self {
            mode: PreviewMode::Auto,
            bottom_margin: 72,
            max_width: 680,
            font_size: 17,
            position: "bottom-center".into(),
            theme: "auto".into(),
            max_lines: 3,
            opacity: 0.92,
            waveform: true,
            animations: true,
        }
    }
}
