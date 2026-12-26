use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub area: String,
    pub window: String,
    pub fullscreen: String,
    pub previous_area: String,
    pub ocr: String,
    pub record_video: String,
    pub record_gif: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            area: "ctrl+shift+Digit4".into(),
            window: "ctrl+shift+Digit5".into(),
            fullscreen: "ctrl+shift+Digit3".into(),
            previous_area: "ctrl+shift+Digit6".into(),
            ocr: "ctrl+shift+Digit2".into(),
            record_video: "ctrl+shift+Digit7".into(),
            record_gif: "ctrl+shift+Digit8".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub save_dir: PathBuf,
    pub format: ImageFormat,
    pub jpeg_quality: u8,
    /// After a capture:
    pub copy_to_clipboard: bool,
    pub save_to_disk: bool,
    pub show_quick_access: bool,
    pub open_editor: bool,
    /// Seconds before a quick-access card closes by itself (0 = never).
    pub quick_access_timeout: u32,
    pub show_magnifier: bool,
    /// Screen recording
    pub video_fps: u32,
    pub gif_fps: u32,
    /// GIFs wider than this are scaled down (0 = keep full size).
    pub gif_max_width: u32,
    /// Light, dark, or follow Windows.
    pub theme: crate::theme::Theme,
    /// Cursor, halo and click effects drawn into recordings.
    pub pointer: crate::fx::PointerFx,
    /// Also show the halo and click effects on my screen while recording.
    pub live_effects: bool,
    /// Sound (both off unless turned on in the settings).
    pub record_mic: bool,
    /// Microphone device id; empty = the Windows default.
    pub mic_device: String,
    pub record_system_audio: bool,
    /// Open the trim editor when a recording stops (else save it straight away).
    pub open_trim_editor: bool,
    pub hotkeys: Hotkeys,
}

impl Default for Config {
    fn default() -> Self {
        let base = dirs::picture_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            save_dir: base.join("Framegrab"),
            format: ImageFormat::Png,
            jpeg_quality: 92,
            copy_to_clipboard: true,
            save_to_disk: false,
            show_quick_access: true,
            open_editor: false,
            quick_access_timeout: 0,
            show_magnifier: true,
            video_fps: 30,
            gif_fps: 15,
            gif_max_width: 1280,
            theme: Default::default(),
            pointer: Default::default(),
            live_effects: true,
            record_mic: false,
            mic_device: String::new(),
            record_system_audio: false,
            open_trim_editor: true,
            hotkeys: Hotkeys::default(),
        }
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Framegrab")
        .join("config.json")
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                eprintln!("config: could not parse {}: {e}; using defaults", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}
