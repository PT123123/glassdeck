//! GlassDeck：Windows 11 桌面组件框架的进程入口。
//!
//! 命令行（宿主拉起本进程时传）：
//! - `--state <path>`：宿主数据文件（必传），数据变化自动重绘；
//! - `--data <dir>`：位置持久化目录（缺省 = --state 所在目录，复用旧存档）；
//! - `--backdrop layered|acrylic`：背景（默认 acrylic = 壁纸真模糊）；
//! - `--host <exe>`：宿主程序路径（点卡片标题启动/唤醒宿主）；
//! - `--no-game-mode`：关闭高性能模式（卡片保持显示，数据更新不主动重绘，
//!   点/滚卡片才刷新；默认开启）。`--no-high-performance` / `--no-fullscreen-hide`
//!   是等价别名。

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("glassdeck: {e}\n用法: glassdeck --state <state.json> [--data <dir>] [--backdrop layered|acrylic] [--host <宿主exe>] [--no-game-mode]");
            std::process::exit(2);
        }
    };

    #[cfg(windows)]
    glassdeck::app::run(&cfg);

    // 非 Windows：框架只依赖 Win32，当前为空实现（同 vigorhub 旧版约定）。
    #[cfg(not(windows))]
    let _ = cfg;
}

fn parse_args() -> Result<glassdeck::Config, String> {
    use glassdeck::{Backdrop, Config};
    use std::path::PathBuf;

    let mut state_path = None;
    let mut data_dir = None;
    let mut backdrop = Backdrop::Acrylic;
    let mut host_exe = None;
    let mut game_mode = true;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--state" => state_path = Some(PathBuf::from(args.next().ok_or("--state 缺参数")?)),
            "--data" => data_dir = Some(PathBuf::from(args.next().ok_or("--data 缺参数")?)),
            "--backdrop" => {
                let v = args.next().ok_or("--backdrop 缺参数")?;
                backdrop = match v.as_str() {
                    "layered" => Backdrop::Layered,
                    "acrylic" => Backdrop::Acrylic,
                    other => return Err(format!("未知 backdrop: {other}（layered|acrylic）")),
                };
            }
            "--host" => host_exe = Some(PathBuf::from(args.next().ok_or("--host 缺参数")?)),
            "--no-game-mode" | "--no-high-performance" | "--no-fullscreen-hide" => game_mode = false,
            "--help" | "-h" => {
                println!(
                    "glassdeck — Win11 桌面组件框架\n\
                     用法: glassdeck --state <state.json> [--data <dir>]\n\
                                  [--backdrop layered|acrylic] [--host <宿主exe>]\n\
                                  [--no-game-mode]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let state_path = state_path.ok_or("缺少 --state <state.json> 参数")?;
    let data_dir = data_dir.unwrap_or_else(|| {
        state_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
    });
    Ok(Config {
        state_path,
        data_dir,
        backdrop,
        host_exe,
        game_mode,
    })
}
