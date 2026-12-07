# VigorHub - 任务运行器（just）
# 默认 shell 用 sh（Git Bash）；Windows 上若没有 sh，可改为 set shell := ["powershell.exe", "-NoProfile", "-Command"]
#
#   just deploy        # PATCH +1 → release 构建 → 拷到 C:\workshop\vigorhub-<版本>\vigorhub.exe
#   just run-workshop  # 启动版本化目录里版本号最新的那份（不重新构建）
#
# deploy 与本机其他 Windows 应用（slidetrace / aura / flowtary / taskinformer）同一套约定：
# 版本化目录、bump 必须在构建之前、目录名版本 == exe 内嵌 FileVersion。
#
# 整条链路**不依赖 Python**：图标生成用 Rust（cargo run --bin make_icon），
# 部署与核验脚本用 PowerShell（Windows 自带，无需另外装运行时）。

set shell := ["sh", "-c"]

# 列出全部可用命令
default:
    @just --list

# 产物：assets/app.ico（内嵌进 exe）、assets/tray.rgba（托盘）、assets/icon-256.png（预览）。
# 重新生成应用图标（改了 src/bin/make_icon.rs 后跑；发布链路会自动调用）。
icon:
    cargo run --quiet --bin make_icon

# 构建（debug）。ico 已随仓库提交，日常开发不必每次重新生成。
build:
    cargo build

# 运行应用。桌面小组件是独立进程（vigorhub-widget.exe），主程序启动时
# 会在同目录找它并拉起——先确保两个 bin 都构建过（cargo run 默认只构建主程序）。
run:
    cargo build
    cargo run --bin vigorhub

# 清理构建产物（target/）
clean:
    cargo clean

# 运行单元测试
test:
    cargo test

# 桌面小组件验收（需先 just run 让两个进程跑起来）：
# 双进程 / 卡片几何 / 点按命中 / 真实鼠标拖动 +100,+50 / 位置持久化 /
# 真实 Win+D 位置不变 + 过渡期桌面层从不盖住卡片（无消失闪烁）/ 恢复原位置。
test-widgets:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/test_widgets.ps1

# 把两张卡恢复默认位置（1203,383 / 1880,70），测试把位置挪乱后用。
reset-widget-pos:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/restore_widget_pos.ps1

# 桌面组件性能采样（需先 just run）：空闲 CPU / 内存 / 线程 / 句柄 / GPU 引擎占用。
# 基线数字与口径见 docs/PERFORMANCE.md。
perf:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/measure_widget_perf.ps1

# 启动延迟采样（先关闭全部实例）：exe 启动 → 两块卡片可见的毫秒数。
perf-startup:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/measure_widget_startup.ps1 -Exe "target\release\vigorhub.exe"

# 先刷新图标：exe 里的图标是构建期静态资源，改了绘制代码却用旧 ico 会永远显示旧图案。
# 发布构建（优化，产物在 target/release）。
release: icon
    cargo build --release

# 推进 Cargo.toml 的 patch 版本号（deploy 会在构建前调用）。
bump-version:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/deploy_workshop.ps1 -BumpOnly

# bump 必须在 cargo build 之前 —— 否则目录名是 0.1.1、里面的 exe 还带着 0.1.0 的号
# （版本号是编译期常量，winresource 会写进 PE 版本资源）。
# -NoBump 阶段会核对 exe 内嵌 FileVersion 与目录名是否一致、以及 exe 是不是 GUI 子系统
# （控制台子系统会让启动主界面时弹出一个 cmd 黑框），不一致就报错。
# 发布构建并部署到 C:\workshop\vigorhub-<版本>\vigorhub.exe（每次 PATCH +1）。
deploy: icon bump-version
    cargo build --release
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/deploy_workshop.ps1 -NoBump

# 兼容旧命令名：老习惯 / 旧文档里写的是 deploy-workshop，等价于 just deploy。
deploy-workshop: deploy
    @echo "[just] deploy-workshop 是旧名，等价于 just deploy"

# 启动最近一次部署到 workshop 的构建（不重新构建）。
# 直接从版本化目录启动，避免误跑 target/release 里的开发产物。
run-workshop:
    @powershell -NoProfile -ExecutionPolicy Bypass -File tools/deploy_workshop.ps1 -RunLatest

# 核验 exe 里是否真的内嵌了图标（纯解析 PE 资源目录，不调用系统 API）。
verify-icon:
    @powershell -NoProfile -ExecutionPolicy Bypass -File tools/verify_icon.ps1
