#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod annotate;
mod app;
mod audio;
mod capture;
mod config;
mod editor;
mod fx;
mod icons;
mod install;
mod live;
mod media;
mod output;
mod record;
mod theme;
mod trim;

use eframe::egui;

/// Procedurally drawn app icon: rounded blue square with a white lens ring.
pub fn make_icon(size: u32) -> Vec<u8> {
    draw_icon(size, false)
}

/// Tray icon while recording: red square with a white dot.
pub fn make_recording_icon(size: u32) -> Vec<u8> {
    draw_icon(size, true)
}

fn draw_icon(size: u32, recording: bool) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let radius = s * 0.22;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // rounded-rect coverage
            let dx = (fx - s / 2.0).abs() - (s / 2.0 - radius);
            let dy = (fy - s / 2.0).abs() - (s / 2.0 - radius);
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - radius;
            let cov = (0.5 - outside).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let t = fy / s;
            let (mut r, mut g, mut b) = if recording {
                (235.0 - 20.0 * t, 60.0 - 20.0 * t, 55.0 - 15.0 * t)
            } else {
                (40.0 + 30.0 * t, 120.0 - 30.0 * t, 245.0 - 40.0 * t)
            };
            // lens ring (or a solid dot while recording)
            let d = ((fx - s / 2.0).powi(2) + (fy - s / 2.0).powi(2)).sqrt();
            let w = if recording {
                (s * 0.22 - d + 0.5).clamp(0.0, 1.0)
            } else {
                let ring = (1.0 - ((d - s * 0.26).abs() - s * 0.07).max(0.0)).clamp(0.0, 1.0);
                let dot = (s * 0.09 - d + 0.5).clamp(0.0, 1.0);
                ring.max(dot)
            };
            r = r * (1.0 - w) + 255.0 * w;
            g = g * (1.0 - w) + 255.0 * w;
            b = b * (1.0 - w) + 255.0 * w;
            let i = ((y * size + x) * 4) as usize;
            px[i] = r as u8;
            px[i + 1] = g as u8;
            px[i + 2] = b as u8;
            px[i + 3] = (cov * 255.0) as u8;
        }
    }
    px
}

/// Returns false if another Framegrab is already running.
fn single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;
    unsafe {
        match CreateMutexW(None, true, w!("Local\\Framegrab.SingleInstance")) {
            Ok(handle) => {
                let already = GetLastError() == ERROR_ALREADY_EXISTS;
                let _ = handle; // intentionally never closed: held for the process lifetime
                !already
            }
            Err(_) => true,
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--write-icon") {
        let path = args.get(1).map(String::as_str).unwrap_or("framegrab.ico");
        if let Err(e) = install::write_ico(std::path::Path::new(path)) {
            eprintln!("icon failed: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--uninstall") {
        std::process::exit(install::cli_uninstall(&args));
    }
    if install::is_setup(&args) {
        if args.iter().any(|a| a == "--silent") {
            std::process::exit(install::cli_silent_install(&args));
        }
        return install::run_window(&args);
    }
    if args.first().map(String::as_str) == Some("--record-test") {
        if let Err(e) = record::cli_test(&args[1..]) {
            eprintln!("record test failed: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--export-test") {
        if let Err(e) = media::cli_export(&args[1..]) {
            eprintln!("export test failed: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--list-mics") {
        for d in audio::list_microphones() {
            println!("{}  [{}]", d.name, d.id);
        }
        return Ok(());
    }
    // Debug selftests may run next to a normal Framegrab.
    let selftest = cfg!(debug_assertions) && std::env::vars().any(|(k, _)| k.starts_with("FRAMEGRAB_SELFTEST"));
    if !selftest && !single_instance() {
        eprintln!("Framegrab is already running (look for it in the system tray).");
        return Ok(());
    }

    let icon = egui::IconData {
        rgba: make_icon(64),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        // The root window is an invisible controller; every visible window is a child viewport.
        viewport: egui::ViewportBuilder::default()
            .with_title("Framegrab")
            .with_visible(false)
            .with_taskbar(false)
            .with_decorations(false)
            .with_inner_size([1.0, 1.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Framegrab",
        options,
        Box::new(|cc| Ok(Box::new(app::FramegrabApp::new(cc)?))),
    )
}
