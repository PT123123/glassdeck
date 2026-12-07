//! 构建期资源：把 `assets/app.ico` 内嵌成 Windows exe 的图标。

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-env-changed=RC_PATH");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    if std::env::var_os("RC_PATH").is_none() {
        if let Some(rc) = find_rc_exe() {
            std::env::set_var("RC_PATH", rc);
        }
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app.ico");
    res.set("ProductName", "GlassDeck");
    res.set("FileDescription", "GlassDeck desktop widgets for Windows 11");
    res.set("OriginalFilename", "glassdeck.exe");
    if let Err(e) = res.compile() {
        println!(
            "cargo:warning=未能内嵌 exe 图标（{e}）；请安装 Windows SDK 或把 RC_PATH 指向 rc.exe"
        );
    }
}

/// 在常见的 Windows SDK 安装位置里找 rc.exe，优先用版本号最大的 SDK。
fn find_rc_exe() -> Option<PathBuf> {
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => return None,
    };
    let base = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(base)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions
        .iter()
        .rev()
        .map(|v| v.join(arch).join("rc.exe"))
        .find(|rc| rc.exists())
}
