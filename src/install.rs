//! Install and uninstall, for the current user only (no admin rights).
//!
//! The same exe is the installer: named `Framegrab-Setup.exe` (or run with
//! `--setup`) it shows the install window and copies itself to
//! `%LOCALAPPDATA%\Programs\Framegrab\framegrab.exe`. Windows' "Installed apps"
//! list runs `framegrab.exe --uninstall` to remove it.

use anyhow::{Context, anyhow, bail};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Framegrab";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Run as the installer? (`--setup`, or an exe whose name contains "setup")
pub fn is_setup(args: &[String]) -> bool {
    args.iter().any(|a| a == "--setup")
        || std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
            .is_some_and(|s| s.contains("setup"))
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

pub struct Options {
    pub dir: PathBuf,
    pub desktop: bool,
    pub autostart: bool,
    /// Close any running Framegrab (only one can run at a time).
    pub close_running: bool,
}

pub fn default_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Programs").join("Framegrab")
}

fn start_menu_link() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs\Framegrab.lnk"))
}

fn desktop_link() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join("Framegrab.lnk"))
}

/// Where and which version is installed, if it is.
pub fn installed() -> Option<(PathBuf, String)> {
    let dir = reg_get(UNINSTALL_KEY, "InstallLocation")?;
    let ver = reg_get(UNINSTALL_KEY, "DisplayVersion").unwrap_or_default();
    Some((PathBuf::from(dir), ver))
}

// ---------------------------------------------------------------------------
// The work

pub fn install(o: &Options) -> anyhow::Result<PathBuf> {
    let _com = Com::new();
    let me = std::env::current_exe()?;
    let exe = o.dir.join("framegrab.exe");

    let running = framegrab_processes(None);
    if !running.is_empty() {
        if !o.close_running {
            let here = running.iter().any(|(_, p)| p.as_ref().is_some_and(|p| same_file(p, &exe)));
            if here {
                bail!("Framegrab is running from the install folder. Quit it first (tray icon → Quit).");
            }
        } else {
            for (pid, _) in &running {
                close_process(*pid);
            }
        }
    }

    std::fs::create_dir_all(&o.dir).with_context(|| format!("creating {}", o.dir.display()))?;
    if !same_file(&me, &exe) {
        // a moment for a just-closed Framegrab to let go of the file
        let mut tries = 0;
        loop {
            match std::fs::copy(&me, &exe) {
                Ok(_) => break,
                Err(e) if tries < 20 => {
                    let _ = e;
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                Err(e) => return Err(e).with_context(|| format!("copying to {}", exe.display())),
            }
        }
    }

    if let Some(link) = start_menu_link() {
        make_shortcut(&link, &exe, &o.dir).context("creating the Start menu shortcut")?;
    }
    if let Some(link) = desktop_link() {
        if o.desktop {
            make_shortcut(&link, &exe, &o.dir).context("creating the desktop shortcut")?;
        } else if link_points_into(&link, &o.dir) {
            let _ = std::fs::remove_file(&link);
        }
    }

    let quoted = format!("\"{}\"", exe.display());
    if o.autostart {
        reg_set(RUN_KEY, "Framegrab", &quoted)?;
    } else {
        remove_autostart_into(&o.dir);
    }

    let size_kb = std::fs::metadata(&exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    reg_set(UNINSTALL_KEY, "DisplayName", "Framegrab")?;
    reg_set(UNINSTALL_KEY, "DisplayVersion", VERSION)?;
    reg_set(UNINSTALL_KEY, "Publisher", "Framegrab")?;
    reg_set(UNINSTALL_KEY, "DisplayIcon", &format!("{},0", exe.display()))?;
    reg_set(UNINSTALL_KEY, "InstallLocation", &o.dir.display().to_string())?;
    reg_set(UNINSTALL_KEY, "UninstallString", &format!("{quoted} --uninstall"))?;
    reg_set(UNINSTALL_KEY, "QuietUninstallString", &format!("{quoted} --uninstall --silent"))?;
    reg_set(UNINSTALL_KEY, "InstallDate", &chrono::Local::now().format("%Y%m%d").to_string())?;
    reg_set_dword(UNINSTALL_KEY, "NoModify", 1)?;
    reg_set_dword(UNINSTALL_KEY, "NoRepair", 1)?;
    reg_set_dword(UNINSTALL_KEY, "EstimatedSize", size_kb)?;
    Ok(exe)
}

/// Remove shortcuts, autostart and the "Installed apps" entry; delete the exe
/// once this process has exited. Settings and saved files are kept.
pub fn uninstall() -> anyhow::Result<PathBuf> {
    let _com = Com::new();
    let dir = installed()
        .map(|(d, _)| d)
        .or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)))
        .ok_or_else(|| anyhow!("cannot tell where Framegrab is installed"))?;
    for (pid, _) in framegrab_processes(Some(&dir)) {
        close_process(pid);
    }
    for link in [start_menu_link(), desktop_link()].into_iter().flatten() {
        if link_points_into(&link, &dir) {
            let _ = std::fs::remove_file(&link);
        }
    }
    remove_autostart_into(&dir);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }

    let exe = dir.join("framegrab.exe");
    let me = std::env::current_exe().ok();
    if me.as_ref().is_some_and(|m| same_file(m, &exe)) {
        // A running exe cannot delete itself: let cmd do it a moment after we exit.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!(
            "/c ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"",
            exe.display(),
            dir.display()
        );
        std::process::Command::new("cmd.exe").raw_arg(script).creation_flags(CREATE_NO_WINDOW).spawn().context("starting the cleanup")?;
    } else {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(dir)
}

fn remove_autostart_into(dir: &Path) {
    if let Some(v) = reg_get(RUN_KEY, "Framegrab") {
        if v.trim_matches('"').to_lowercase().starts_with(&dir.display().to_string().to_lowercase()) {
            unsafe {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), &HSTRING::from("Framegrab"));
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Command line: --uninstall [--silent], --setup --silent [--dir D] [--desktop] [--no-autostart] [--close-running]

pub fn cli_uninstall(args: &[String]) -> i32 {
    let silent = args.iter().any(|a| a == "--silent");
    if !silent
        && !ask(
            "Remove Framegrab from this computer?\n\nIf it is running it will be closed. Your settings and saved screenshots and recordings are kept.",
            "Uninstall Framegrab",
        )
    {
        return 1;
    }
    match uninstall() {
        Ok(dir) => {
            if silent {
                eprintln!("uninstalled from {}", dir.display());
            } else {
                tell("Framegrab has been removed.", "Uninstall Framegrab", false);
            }
            0
        }
        Err(e) => {
            if silent {
                eprintln!("uninstall failed: {e:#}");
            } else {
                tell(&format!("Could not remove Framegrab:\n{e:#}"), "Uninstall Framegrab", true);
            }
            2
        }
    }
}

pub fn cli_silent_install(args: &[String]) -> i32 {
    let o = Options {
        dir: arg_value(args, "--dir").map(PathBuf::from).unwrap_or_else(default_dir),
        desktop: args.iter().any(|a| a == "--desktop"),
        autostart: !args.iter().any(|a| a == "--no-autostart"),
        close_running: args.iter().any(|a| a == "--close-running"),
    };
    match install(&o) {
        Ok(exe) => {
            eprintln!("installed {}", exe.display());
            0
        }
        Err(e) => {
            eprintln!("install failed: {e:#}");
            2
        }
    }
}

fn ask(text: &str, title: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_YESNO | MB_ICONQUESTION) == IDYES }
}

fn tell(text: &str, title: &str, error: bool) {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | icon);
    }
}

// ---------------------------------------------------------------------------
// The install window

pub fn run_window(args: &[String]) -> eframe::Result {
    let icon = egui::IconData { rgba: crate::make_icon(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Install Framegrab")
            .with_inner_size([470.0, 330.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(icon),
        centered: true,
        ..Default::default()
    };
    let shot = if cfg!(debug_assertions) { std::env::var("FRAMEGRAB_SELFTEST_SETUP").ok() } else { None };
    let dir = arg_value(args, "--dir").map(PathBuf::from).unwrap_or_else(default_dir);
    eframe::run_native(
        "Framegrab Setup",
        options,
        Box::new(move |cc| {
            match std::env::var("FRAMEGRAB_SELFTEST_THEME").as_deref() {
                Ok("light") if shot.is_some() => cc.egui_ctx.set_theme(egui::ThemePreference::Light),
                Ok("dark") if shot.is_some() => cc.egui_ctx.set_theme(egui::ThemePreference::Dark),
                _ => cc.egui_ctx.set_theme(egui::ThemePreference::System),
            }
            Ok(Box::new(SetupWindow::new(&cc.egui_ctx, dir, shot)))
        }),
    )
}

enum Stage {
    Choose,
    Working,
    Done(PathBuf),
    Failed(String),
}

struct SetupWindow {
    dir: PathBuf,
    desktop: bool,
    autostart: bool,
    existing: Option<String>,
    running: bool,
    stage: Stage,
    result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    logo: egui::TextureHandle,
    shot: Option<String>,
    frames: u32,
}

impl SetupWindow {
    fn new(ctx: &egui::Context, dir: PathBuf, shot: Option<String>) -> Self {
        let img = egui::ColorImage::from_rgba_unmultiplied([96, 96], &crate::make_icon(96));
        let existing = installed().map(|(_, v)| v);
        let desktop = desktop_link().is_some_and(|l| link_points_into(&l, &dir));
        let autostart = existing.is_none() || reg_get(RUN_KEY, "Framegrab").is_some();
        Self {
            // (the docs picture leaves out the "is running" warning)
            running: shot.is_none() && !framegrab_processes(None).is_empty(),
            dir,
            desktop,
            autostart,
            existing,
            stage: Stage::Choose,
            result: Arc::default(),
            logo: ctx.load_texture("setup-logo", img, egui::TextureOptions::LINEAR),
            shot,
            frames: 0,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.stage = Stage::Working;
        let o = Options { dir: self.dir.clone(), desktop: self.desktop, autostart: self.autostart, close_running: true };
        let (result, ctx) = (self.result.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = install(&o).map_err(|e| format!("{e:#}"));
            if let Ok(mut slot) = result.lock() {
                *slot = Some(r);
            }
            ctx.request_repaint();
        });
    }
}

impl eframe::App for SetupWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(r) = self.result.lock().ok().and_then(|mut s| s.take()) {
            self.stage = match r {
                Ok(exe) => Stage::Done(exe),
                Err(e) => Stage::Failed(e),
            };
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(48.0, 48.0)));
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.heading("Framegrab");
                    ui.weak(format!("Screenshots and screen recordings · version {VERSION}"));
                });
            });
            ui.add_space(12.0);
            match &self.stage {
                Stage::Choose | Stage::Failed(_) => {
                    match &self.existing {
                        Some(v) if !v.is_empty() => {
                            ui.label(format!("Framegrab {v} is already installed. This will update it to {VERSION}; your settings are kept."));
                        }
                        _ => {
                            ui.label("Framegrab will be installed for you only (no admin rights needed):");
                        }
                    }
                    ui.label(egui::RichText::new(self.dir.display().to_string()).monospace().small());
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.autostart, "Start Framegrab when Windows starts");
                    ui.checkbox(&mut self.desktop, "Add a shortcut on the desktop");
                    ui.weak("A Start menu shortcut is always added.");
                    if self.running {
                        ui.add_space(6.0);
                        ui.colored_label(ui.visuals().warn_fg_color, "Framegrab is running: it will be closed first (finish any recording).");
                    }
                    if let Stage::Failed(e) = &self.stage {
                        ui.add_space(6.0);
                        ui.colored_label(ui.visuals().error_fg_color, e);
                    }
                }
                Stage::Working => {
                    ui.add_space(30.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Installing…");
                    });
                }
                Stage::Done(_) => {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("Framegrab is installed.").strong().size(16.0));
                    ui.add_space(4.0);
                    ui.label("Find it in the Start menu. Once open, it lives in the system tray (near the clock).");
                    ui.label("To remove it later: Settings → Apps → Installed apps → Framegrab.");
                }
            }

            // buttons, bottom right
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &self.stage {
                        Stage::Choose | Stage::Failed(_) => {
                            let label = if self.existing.is_some() { "Update" } else { "Install" };
                            if ui.add(egui::Button::new(egui::RichText::new(label).strong().color(egui::Color32::WHITE)).fill(egui::Color32::from_rgb(10, 132, 255)).min_size(egui::vec2(90.0, 28.0))).clicked() {
                                self.start(&ctx);
                            }
                            if ui.add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, 28.0))).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        Stage::Working => {}
                        Stage::Done(exe) => {
                            if ui.add(egui::Button::new(egui::RichText::new("Open Framegrab").strong().color(egui::Color32::WHITE)).fill(egui::Color32::from_rgb(10, 132, 255)).min_size(egui::vec2(120.0, 28.0))).clicked() {
                                let _ = std::process::Command::new(exe).current_dir(&self.dir).spawn();
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                            if ui.add(egui::Button::new("Close").min_size(egui::vec2(80.0, 28.0))).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                    });
                });
            });
        });

        // debug selftest: picture of the window, then quit
        if let Some(path) = &self.shot {
            self.frames += 1;
            if self.frames == 20 {
                let path = path.clone();
                ctx.request_screenshot(move |img| {
                    let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(rgba) = image::RgbaImage::from_raw(img.resolution()[0] as u32, img.resolution()[1] as u32, px) {
                        let _ = rgba.save(&path);
                        eprintln!("selftest: setup screenshot {path}");
                    }
                    std::process::exit(0);
                });
            }
            ctx.request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------
// Icon file (Explorer, shortcuts)

/// Write the app icon as a multi-size .ico (PNG entries).
pub fn write_ico(path: &Path) -> anyhow::Result<()> {
    use std::io::{Cursor, Write};
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let mut pngs = Vec::new();
    for s in sizes {
        let img = image::RgbaImage::from_raw(s, s, crate::make_icon(s)).ok_or_else(|| anyhow!("icon {s}"))?;
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)?;
        pngs.push(buf.into_inner());
    }
    let mut out = Vec::new();
    out.write_all(&0u16.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&(sizes.len() as u16).to_le_bytes())?;
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let d = if *s >= 256 { 0u8 } else { *s as u8 };
        out.write_all(&[d, d, 0, 0])?;
        out.write_all(&1u16.to_le_bytes())?;
        out.write_all(&32u16.to_le_bytes())?;
        out.write_all(&(png.len() as u32).to_le_bytes())?;
        out.write_all(&offset.to_le_bytes())?;
        offset += png.len() as u32;
    }
    for png in &pngs {
        out.write_all(png)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows plumbing

struct Com(bool);
impl Com {
    fn new() -> Self {
        use windows::Win32::System::Com::*;
        Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() })
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

fn make_shortcut(link: &Path, exe: &Path, dir: &Path) -> anyhow::Result<()> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    unsafe {
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        sl.SetPath(&HSTRING::from(exe.as_os_str()))?;
        sl.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        sl.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
        sl.SetDescription(&HSTRING::from("Screenshots and screen recordings"))?;
        let pf: IPersistFile = sl.cast()?;
        pf.Save(&HSTRING::from(link.as_os_str()), true)?;
    }
    Ok(())
}

/// Does this shortcut exist and start something inside `dir`?
fn link_points_into(link: &Path, dir: &Path) -> bool {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    if !link.exists() {
        return false;
    }
    let _com = Com::new();
    unsafe {
        let Ok(sl) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        let Ok(pf) = sl.cast::<IPersistFile>() else { return false };
        if pf.Load(&HSTRING::from(link.as_os_str()), STGM_READ).is_err() {
            return false;
        }
        let mut buf = [0u16; 1024];
        if sl.GetPath(&mut buf, std::ptr::null_mut(), 0).is_err() {
            return false;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let target = String::from_utf16_lossy(&buf[..n]).to_lowercase();
        target.starts_with(&dir.display().to_string().to_lowercase())
    }
}

/// Other running Framegrab processes (any exe named framegrab*), with their
/// path when it can be read. `only_in`: just those started from that folder.
fn framegrab_processes(only_in: Option<&Path>) -> Vec<(u32, Option<PathBuf>)> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let me = std::process::id();
    let mut found = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase();
            if e.th32ProcessID != me && name.starts_with("framegrab") && name.ends_with(".exe") {
                found.push((e.th32ProcessID, process_path(e.th32ProcessID)));
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    if let Some(dir) = only_in {
        let dir = dir.display().to_string().to_lowercase();
        found.retain(|(_, p)| p.as_ref().is_some_and(|p| p.display().to_string().to_lowercase().starts_with(&dir)));
    }
    found
}

fn process_path(pid: u32) -> Option<PathBuf> {
    use windows::Win32::System::Threading::*;
    unsafe {
        let h: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

fn close_process(pid: u32) {
    use windows::Win32::System::Threading::*;
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
            let _ = TerminateProcess(h, 0);
            WaitForSingleObject(h, 3000);
            let _ = CloseHandle(h);
        }
    }
}

fn open_key(path: &str) -> anyhow::Result<HKEY> {
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()
        .with_context(|| format!("opening HKCU\\{path}"))?;
    }
    Ok(key)
}

fn reg_set(path: &str, name: &str, value: &str) -> anyhow::Result<()> {
    let key = open_key(path)?;
    let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    let r = unsafe { RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    r.ok().with_context(|| format!("writing {name}"))
}

fn reg_set_dword(path: &str, name: &str, value: u32) -> anyhow::Result<()> {
    let key = open_key(path)?;
    let r = unsafe { RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes())) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    r.ok().with_context(|| format!("writing {name}"))
}

fn reg_get(path: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
}
