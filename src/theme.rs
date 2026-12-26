//! Light / dark appearance, and the colours of the parts Framegrab paints itself.

use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    /// Follow the Windows light/dark setting.
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Theme::System => "Same as Windows",
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        let pref = match self {
            Theme::System => egui::ThemePreference::System,
            Theme::Light => egui::ThemePreference::Light,
            Theme::Dark => egui::ThemePreference::Dark,
        };
        ctx.set_theme(pref);
    }
}

/// Colours for the floating pieces (recording bar, cards, toasts) and painted widgets.
pub struct Palette {
    /// Floating panel background and border.
    pub hud_bg: Color32,
    pub hud_border: Color32,
    pub hud_text: Color32,
    /// Behind thumbnails and video.
    pub media_bg: Color32,
    /// Timeline track and playhead.
    pub track: Color32,
    pub playhead: Color32,
    /// Ring around the chosen colour swatch, and around the others.
    pub ring_on: Color32,
    pub ring_off: Color32,
    /// The pretend screen in the pointer preview.
    pub preview_bg: Color32,
    pub preview_lines: Color32,
    pub preview_note: Color32,
}

impl Palette {
    pub fn of(ui: &egui::Ui) -> Self {
        Self::new(ui.visuals().dark_mode)
    }

    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                hud_bg: Color32::from_rgba_unmultiplied(28, 28, 32, 245),
                hud_border: Color32::from_white_alpha(30),
                hud_text: Color32::WHITE,
                media_bg: Color32::from_gray(20),
                track: Color32::from_gray(34),
                playhead: Color32::WHITE,
                ring_on: Color32::WHITE,
                ring_off: Color32::from_gray(90),
                preview_bg: Color32::from_rgb(52, 56, 64),
                preview_lines: Color32::from_gray(96),
                preview_note: Color32::from_gray(190),
            }
        } else {
            Self {
                hud_bg: Color32::from_rgba_unmultiplied(250, 250, 252, 248),
                hud_border: Color32::from_black_alpha(40),
                hud_text: Color32::from_gray(25),
                media_bg: Color32::from_gray(226),
                track: Color32::from_gray(214),
                playhead: Color32::from_gray(30),
                ring_on: Color32::from_gray(20),
                ring_off: Color32::from_gray(170),
                preview_bg: Color32::from_rgb(244, 245, 248),
                preview_lines: Color32::from_gray(200),
                preview_note: Color32::from_gray(90),
            }
        }
    }
}
