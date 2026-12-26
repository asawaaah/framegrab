// Puts the app icon and name into framegrab.exe (Explorer, Task Manager, shortcuts).
fn main() {
    println!("cargo:rerun-if-changed=assets/framegrab.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/framegrab.ico");
    res.set("FileDescription", "Framegrab");
    res.set("ProductName", "Framegrab");
    res.set("OriginalFilename", "framegrab.exe");
    if let Err(e) = res.compile() {
        println!("cargo:warning=icon not embedded: {e}");
    }
}
