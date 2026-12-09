# GlassDeck - 任务运行器（just）
# GlassDeck 是独立仓库（桌面组件框架），没有自己的部署目录：它由宿主
# VigorHub 构建期从 ..\glassdeck\target\release 拷贝并随版本目录一起部署
# （见 vigorhub/justfile 的 widget-exe recipe 与 tools/deploy_workshop.ps1）。

set shell := ["sh", "-c"]

# 列出全部可用命令
default:
    @just --list

# 构建（debug）
build:
    cargo build

# 运行组件进程（手动调试用；正常链路由 vigorhub 拉起并传参）。
# --state 指向宿主数据文件；--data 缺省即 state 所在目录。
# --host 用相对路径（glassdeck 与 vigorhub 同级检出），避免把本机用户名写进仓库。
run:
    cargo build
    cargo run --bin glassdeck -- \
        --state "$LOCALAPPDATA/vigorhub/state.json" \
        --host "../vigorhub/target/release/vigorhub.exe"

# 先重建字形图集（改了 skins 的文案/字体后需要），再发布构建。
# gen_glyph_atlas 的产物 assets/glyph_atlas.bin 已随仓库提交，日常不必重跑。
release:
    cargo build --release

# 重建字形图集（改皮肤文案后手动跑一次，产物提交进仓库）。
glyphs:
    cargo run --release --bin gen_glyph_atlas

# 清理构建产物（target/）
clean:
    cargo clean

# 运行单元测试
test:
    cargo test

# 快速静态检查（不产出二进制）
check:
    cargo check --all-targets
