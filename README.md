<p align="center">
  <img src="docs/hero.png" alt="Framegrab: screenshots and screen recordings for Windows" width="100%">
</p>

<p align="center">
  <a href="https://github.com/asawaaah/framegrab/releases/latest/download/Framegrab-Setup.exe"><b>⬇ Download Framegrab-Setup.exe</b></a>
  &nbsp;·&nbsp; Windows 10 / 11 &nbsp;·&nbsp; free &amp; open source (MIT)
</p>

# Framegrab

**Framegrab** is a lightweight screenshot and screen-recording tool for Windows, written in Rust.

- 📸 **Capture** an area, a window or the full screen, then annotate it with arrows, boxes, text,
  numbered steps, a highlighter or blur. You can also copy the text out of any part of the screen (OCR),
  or pin a capture so it floats above your windows.
- 🎥 **Record** your screen as MP4 or GIF. Sound is optional: your microphone, the computer's sound, or both.
  Clicks show as visual effects, and a simple trim editor cuts the start and end before you save.
- ✨ Light and dark mode. One-click install with no admin rights.

It lives in the system tray, starts instantly and stays out of your way.

---

## Annotate

Every capture and recording shows a small quick-access card in the corner. Point at the preview
to **Copy** or **Save** in one click. The icons below it annotate (✎), pin, show in folder or close.
Clicking a recording opens the trim editor, where you can play it.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/cards-light.png">
  <img src="docs/cards-dark.png" alt="Quick-access cards for a screenshot and a recording, with Copy and Save buttons over the preview" width="300">
</picture>

The editor has arrows, lines, boxes, ovals, pen, marker, text, numbered steps, pixelate/blur and
crop, each with its own shortcut.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/annotate-light.png">
  <img src="docs/annotate-dark.png" alt="The annotation editor with arrows, a box, numbered steps, a highlighter and a blurred e-mail address">
</picture>

## Record your screen

Pick an area, a window or the whole screen. A thin frame shows what will be recorded and nothing
covers it, so you can keep working inside. **Nothing records until you press Start.**

<p>
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/ready-light.png">
    <img src="docs/ready-dark.png" alt="The recording bar, waiting for Start" width="480">
  </picture>
</p>

- 🎤 **Mic** and 🔊 **Sound** on the bar choose what is recorded. Both are off by default.
- The ⚙ panel changes the pointer while you record. You can show the cursor, keep a halo around it,
  and pick the click effect (ripple, ring, dot, glow) with its colour and size. The effects also show
  on your screen, not only in the video.
- Pause, resume, stop or discard from the bar, the tray icon or the shortcut.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/panel-light.png">
  <img src="docs/panel-dark.png" alt="Pointer and click-effect settings on the recording bar" width="480">
</picture>

## Trim, then save as MP4 or GIF

When you stop, the trim editor opens. Drag the yellow handles, or play the recording (with its sound)
and press **I** / **O** to set the start and end. Save as **MP4** (H.264 + AAC) or **GIF**.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/trim-light.png">
  <img src="docs/trim-dark.png" alt="The trim editor with the film strip and the kept part highlighted">
</picture>

## Settings, light and dark

<table>
  <tr>
    <td width="50%"><img src="docs/settings-light.png" alt="Settings in light mode"></td>
    <td width="50%"><img src="docs/settings-dark.png" alt="Settings in dark mode"></td>
  </tr>
</table>

---

## Install

1. Download **[Framegrab-Setup.exe](https://github.com/asawaaah/framegrab/releases/latest/download/Framegrab-Setup.exe)**
   from the [latest release](https://github.com/asawaaah/framegrab/releases/latest).
2. Run it and click **Install**. It installs for your user only, with no admin rights needed.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/setup-dark.png">
  <img src="docs/setup-light.png" alt="The installer window" width="470">
</picture>

> **Windows SmartScreen** may warn you, because the installer is not code-signed. Click
> *More info* → *Run anyway*.

- Installs to `%LOCALAPPDATA%\Programs\Framegrab` and adds a Start menu shortcut. *Start with
  Windows* and a desktop shortcut are optional.
- Running a newer installer updates Framegrab. It closes a running copy first.
- Uninstall from **Settings → Apps → Installed apps**. Your settings and saved files are kept.
- Silent: `Framegrab-Setup.exe --silent [--dir D] [--desktop] [--no-autostart] [--close-running]`,
  and `framegrab.exe --uninstall --silent`.

## Use

Framegrab lives in the system tray. Left-click the tray icon to capture an area, right-click for the menu.

| Shortcut     | Action                                         |
|--------------|------------------------------------------------|
| Ctrl+Shift+4 | Capture area (click a window to grab it whole) |
| Ctrl+Shift+5 | Capture window                                 |
| Ctrl+Shift+3 | Capture fullscreen (monitor under the cursor)  |
| Ctrl+Shift+6 | Capture the previous area again                |
| Ctrl+Shift+2 | Capture text (OCR → clipboard)                 |
| Ctrl+Shift+7 | Record screen to MP4 (press again to stop)     |
| Ctrl+Shift+8 | Record GIF (press again to stop)               |

All of them can be changed in **Settings…** (format: `ctrl+shift+Digit4`, `alt+KeyQ`, `PrintScreen`, …).

<details>
<summary><b>More details</b></summary>

### Capture overlay
Drag to select · click a highlighted window · **Space** toggles window mode · **Enter** grabs the
whole screen · **Esc** / right-click cancels. A magnifier shows pixel coordinates and the colour under
the cursor.

### Editor
Arrow (A), Line (L), Box (R, optional fill), Oval (O), Pen (P), Marker (H), Text (T, Ctrl+Enter to
commit), numbered Step (N), Pixelate (B), Crop (C). Hold **Shift** to snap lines to 45° and boxes to
squares. Ctrl+Z / Ctrl+Y undo/redo, Ctrl+C copy, Ctrl+S save.

### Pins
Drag to move, scroll to zoom, Ctrl+scroll for opacity, double-click or Esc to close.

### Trim editor
- Drag the handles on the film strip, or play (Space / click the picture) and press
  **Set start here** (I) / **Set end here** (O).
- ←/→ step a frame (Shift: 1 second), Home/End jump to the ends, click or drag the strip to scrub.
- Playback includes the sound, which is muted when *Include sound* is unticked.
- Choose the GIF frame rate and maximum width. **Save** goes to the save folder; **Save as…** asks where.
- Click an MP4 card (or its ✎ button) to trim a saved recording again.
- Turn the editor off in Settings to save straight away in the format you recorded.

### Recording details
- MP4: H.264 through Windows Media Foundation (hardware encoder when available), 30 fps,
  AAC 48 kHz stereo sound.
- GIF: 15 fps by default, at most 1280 px wide. Each frame stores only the part that changed,
  so mostly-still screens stay small.
- Framegrab's own recording controls, cards and toasts are hidden from captures and recordings
  (Windows 10 2004 or later).
- Unsaved recordings wait in `%LOCALAPPDATA%\Framegrab\Recordings`. Leftovers older than a day
  are cleaned up at start.

### After a capture
Copy to clipboard (on by default), save to a folder (`Pictures\Framegrab` by default), show the
quick-access card (on by default), or open the editor straight away. PNG or JPEG.
Settings are stored in `%APPDATA%\Framegrab\config.json`.

</details>

## Build from source

You need a recent stable [Rust](https://rustup.rs) (edition 2024) with the MSVC toolchain, on Windows.

```powershell
git clone https://github.com/asawaaah/framegrab.git
cd framegrab
cargo build --release
.\target\release\framegrab.exe
```

To make the installer, copy the exe under a name that contains "setup". The same program then shows
the install window instead of starting the app:

```powershell
Copy-Item target\release\framegrab.exe Framegrab-Setup.exe
```

The icon in `assets/framegrab.ico` is drawn by the app itself (`framegrab.exe --write-icon file.ico`)
and embedded in the exe by `build.rs`.

### Code map

| File          | What it does                                                             |
|---------------|--------------------------------------------------------------------------|
| `main.rs`     | entry point, single-instance guard, icon, command line                   |
| `app.rs`      | controller: tray, hotkeys, overlay, quick access, pins, settings, toasts |
| `editor.rs`   | annotation editor window                                                 |
| `annotate.rs` | annotation model, egui preview, tiny-skia/ab_glyph export                |
| `capture.rs`  | monitor/window enumeration and capture (xcap)                            |
| `record.rs`   | screen recording: DXGI frames, cursor and pointer effects, master MP4    |
| `fx.rs`       | pointer halo and click effects (in frames and in previews)               |
| `live.rs`     | on-screen copy of the click effects while recording (layered window)     |
| `audio.rs`    | WASAPI microphone and system-sound capture, mixing, playback             |
| `media.rs`    | Media Foundation MP4 writer and reader, GIF encoder, trimmed export      |
| `trim.rs`     | trim editor: player with sound, film strip, handles, save                |
| `install.rs`  | installer window, uninstall, shortcuts and registry entries              |
| `output.rs`   | clipboard, save, open/reveal files, Windows OCR                          |
| `theme.rs`    | light / dark appearance                                                  |
| `icons.rs`    | small line icons (copy, save, pen, pin, …) painted as shapes             |
| `config.rs`   | settings                                                                 |

### Testing without the UI
- `framegrab --record-test <seconds> <file.mp4> [tone] [mic] [system] [halo] [ripple|ring|dot|glow] [x y w h]`
  records the first monitor (`tone` adds a 440 Hz test tone as sound).
- `framegrab --export-test <file.mp4> <start> <end> <mp4|gif> <output>` trims a recording.
- `framegrab --list-mics` lists microphones.

## Ideas for later

- Per-source volume for the microphone and the computer's sound
- Cutting out a piece in the middle of a recording (only the start and end can be trimmed now)
- Scrolling capture
- Dragging a quick-access card straight into another app
- Code signing for the installer
- Pins and editor windows still appear in captures taken while they are open
- Mixed-DPI multi-monitor setups: the recording frame and bar may be slightly off

## License

[MIT](LICENSE)
