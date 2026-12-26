//! Clipboard, saving and OCR.

use crate::config::{Config, ImageFormat};
use image::RgbaImage;
use std::path::{Path, PathBuf};

pub fn copy_image(img: &RgbaImage) -> anyhow::Result<()> {
    let mut cb = arboard::Clipboard::new()?;
    cb.set_image(arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: std::borrow::Cow::Borrowed(img.as_raw()),
    })?;
    Ok(())
}

pub fn copy_text(text: &str) -> anyhow::Result<()> {
    arboard::Clipboard::new()?.set_text(text.to_owned())?;
    Ok(())
}

pub fn default_file_name(cfg: &Config) -> String {
    let now = chrono::Local::now();
    format!(
        "Framegrab {}.{}",
        now.format("%Y-%m-%d at %H.%M.%S"),
        cfg.format.ext()
    )
}

pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "png"));
    (2..)
        .map(|i| dir.join(format!("{stem} ({i}).{ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

pub fn write_image(img: &RgbaImage, path: &Path, cfg: &Config) -> anyhow::Result<()> {
    let is_jpeg = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    if is_jpeg {
        let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(file, cfg.jpeg_quality);
        enc.encode_image(&rgb)?;
    } else {
        img.save_with_format(path, image::ImageFormat::Png)?;
    }
    Ok(())
}

/// Save into the configured capture folder with a timestamped name.
pub fn save_auto(img: &RgbaImage, cfg: &Config) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(&cfg.save_dir)?;
    let path = unique_path(&cfg.save_dir, &default_file_name(cfg));
    write_image(img, &path, cfg)?;
    Ok(path)
}

/// Ask the user where to save.
pub fn save_as(img: &RgbaImage, cfg: &Config) -> anyhow::Result<Option<PathBuf>> {
    let _ = std::fs::create_dir_all(&cfg.save_dir);
    let mut dialog = rfd::FileDialog::new()
        .set_directory(&cfg.save_dir)
        .set_file_name(default_file_name(cfg));
    dialog = match cfg.format {
        ImageFormat::Png => dialog.add_filter("PNG image", &["png"]).add_filter("JPEG image", &["jpg", "jpeg"]),
        ImageFormat::Jpeg => dialog.add_filter("JPEG image", &["jpg", "jpeg"]).add_filter("PNG image", &["png"]),
    };
    let Some(mut path) = dialog.save_file() else {
        return Ok(None);
    };
    if path.extension().is_none() {
        path.set_extension(cfg.format.ext());
    }
    write_image(img, &path, cfg)?;
    Ok(Some(path))
}

pub fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Recognize text with the built-in Windows OCR engine (Windows.Media.Ocr).
pub fn ocr(img: &RgbaImage) -> anyhow::Result<String> {
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    // Small captures recognise much better when upscaled.
    let img = if img.height() < 120 {
        let f = (120.0 / img.height() as f32).ceil().min(4.0) as u32;
        image::imageops::resize(img, img.width() * f, img.height() * f, image::imageops::FilterType::CatmullRom)
    } else {
        img.clone()
    };
    let max = OcrEngine::MaxImageDimension()?;
    let img = if img.width() > max || img.height() > max {
        let s = max as f32 / img.width().max(img.height()) as f32;
        image::imageops::resize(
            &img,
            ((img.width() as f32 * s) as u32).max(1),
            ((img.height() as f32 * s) as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };

    let mut bgra = img.as_raw().clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bgra)?;
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        img.width() as i32,
        img.height() as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let mut lines = Vec::new();
    for line in result.Lines()? {
        lines.push(line.Text()?.to_string_lossy());
    }
    Ok(lines.join("\n"))
}

/// Where recordings wait until they are trimmed and saved.
pub fn recordings_cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("Framegrab").join("Recordings")
}

/// Path for a new unsaved recording.
pub fn new_master_path() -> PathBuf {
    let name = format!("recording-{}.mp4", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f"));
    recordings_cache_dir().join(name)
}

/// Remove unsaved recordings left over from more than a day ago (e.g. after a crash).
pub fn clean_recordings_cache() {
    let Ok(rd) = std::fs::read_dir(recordings_cache_dir()) else { return };
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 24 * 3600);
        if old && e.path().extension().is_some_and(|x| x == "mp4") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// File name for a new recording.
pub fn recording_file_name(ext: &str) -> String {
    format!("Framegrab Recording {}.{ext}", chrono::Local::now().format("%Y-%m-%d at %H.%M.%S"))
}

/// Put a file on the clipboard (pastes as the file in Explorer, chat apps, mail…).
pub fn copy_file(path: &Path) -> anyhow::Result<()> {
    arboard::Clipboard::new()?.set().file_list(&[path])?;
    Ok(())
}

/// Open a file with its default app.
pub fn open_file(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer").raw_arg(format!("\"{}\"", path.display())).spawn();
}

/// Show a file selected in Explorer.
pub fn reveal_file(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}
