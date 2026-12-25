//! 构建期字形图集生成器（只在 Windows 开发机上运行一次）。
//!
//! 目的：把桌面卡片用到的全部字形预先栅格化成 8-bit alpha 图集，
//! 运行时 `vigorhub-widget.exe` 只需在 CPU 上把字形贴进 DIB，
//! 不再加载 dwrite.dll / 微软雅黑字体文件（这是私有内存 ~90MB 的主要来源）。
//!
//! 2026-12-07 第三版：用户反馈 4× 超采样下采样后的字（尤其睡眠卡片的
//! 12px 标题和 30px 大数字）发糊。本机三块显示器全是 96dpi，运行时 scale=1，
//! 所以生成器改为 **DirectWrite 1× 原生渲染**：图集里每个字形就是 DirectWrite
//! 在 96dpi 下画出的灰度结果，运行时 1:1 取样，清晰度与原 DirectWrite 版一致。
//! 构建期仍会临时加载 dwrite.dll；产物是普通 alpha 图集，运行时不加载它。
//!
//! 用法（在项目根目录）：
//!   cargo run --release --bin gen_glyph_atlas
//! 产物：`assets/glyph_atlas.bin`，提交进仓库；运行时用 include_bytes! 内联。
//!
//! 字符集维护：皮肤里新增中文文案后，必须把新字加进 `charset()` 并重跑本工具。
//! `src/glyph_atlas.rs` 的测试会检查所有静态文案字符是否都在图集里。

#![cfg(windows)]

use std::ffi::c_void;
use std::io::Write;
use std::mem::size_of;
use std::ptr::null_mut;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{FALSE, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HGDIOBJ,
};

/// 与 theme.rs 的 FONT_FAMILY 保持一致。
const FONT_FAMILY: &str = "Microsoft YaHei UI";
/// 天气图标字体（☀⛅☁≋☂❄⚡ 只在这套字体里，雅黑没有全套）。
const ICON_FAMILY: &str = "Segoe UI Symbol";
/// 全部字号（96dpi 逻辑像素）。与皮肤里实际用到的字号一一对应：
/// 13/14 = 正文小字（不低于桌面文件名大小）；18/21 = 天气短语与标题；
/// 24 = 行情现价；30 = 睡眠大数字；40 = 天气大温度。
/// 图标字号刻意避开雅黑字号（14/20/34）：`GlyphAtlas::font` 只按字号选字体，
/// 同号不同字体会互相遮蔽（15 会同时命中雅黑歌词字号）。
const YAHEI_SIZES: [i32; 14] = [8, 9, 10, 11, 12, 13, 14, 15, 18, 21, 24, 28, 30, 40];
/// 图标字体专用（仅常规字重）：20 = 预报行图标，34 = 天气大图标。
/// 字号必须避开雅黑表（否则 `GlyphAtlas::font` 会先命中同号的雅黑字形）。
const ICON_SIZES: [i32; 2] = [20, 34];
/// 构建期渲染倍率。1 = DirectWrite 原生 96dpi 字形（清晰度最高）。
/// 本机全部显示器 96dpi，运行时 scale=1；若以后接入高 DPI 屏且发现放大发虚，
/// 可把此值调大并让运行时按 scale 选图集，但当前不要下采样，否则小字发糊。
const SS: usize = 1;
/// 图集宽度：512 足够放下所有小字号字形；大字号会换行（高度动态）。
const ATLAS_W: usize = 512;
/// 图集高度上限（写出时截断到实际用到的行数，格式支持 w/h 独立）。
/// 歌词列用 GB2312 一级字库（3755 字），15px 字号约需 2000 行，故留 4096。
const ATLAS_H_MAX: usize = 4096;
/// 魔数 + 版本。v2 = DirectWrite 渲染 + f32 bearing（格式不变，仅重生成数据）。
const MAGIC: &[u8; 4] = b"VHG1";
const VERSION: u32 = 2;

/// 图集里必须覆盖的字符。
///
/// 静态文案来自各皮肤的 draw 函数；动态文案来自 feed.rs / 皮肤格式化函数：
///   `HK$ 363.40`、`+0.46%`、`分时`、`日K 60`、`3分钟前刷新`、
///   `盘中/午休/已收盘/盘前`、`广州 · 黄埔区 · 开源大道东`、
///   `峰值 0.5 mm`、`预计无降水`、`未来 2 小时降水`、`12/08`、`06:55`。
/// 天气图标字形（☀⛅☁≋☂❄⚡）单独用 Segoe UI Symbol 渲染，不在雅黑集合里。
fn charset() -> Vec<char> {
    let mut v: Vec<char> = (' '..='~').collect();
    // fragment / sleep 两块卡的静态与动态文案（hm() / night_range() 等）
    v.extend("今日碎片昨晚睡眠近晚天起睡分—→：，。（）·／".chars());
    // 行情卡：状态 / 模式 / 刷新时间 / OHLC / 空态 / 预设股票名与默认股票名
    v.extend(
        "行情盘前午休中已收刚钟前刷分时日开高低连接腾控股讯数贵茅台¥阿里巴巴平安银行美团苹果"
            .chars(),
    );
    // 天气卡：标签 / 三日预报 / 信息格 / 降水图 / 短语 / 位置说明
    v.extend("天气等待据…°体感湿风度速温今最高低未小来降水值峰预计无更间量向出日落日期概率入黄埔区开源大道东".chars());
    // WMO 短语（weather.rs 的 wmo_phrase）
    v.extend("晴朗云阴雾冻毛雨中暴雷阵伴冰粒夹雪雹浮尘沙强未知".chars());
    // 天气卡「切换城市」预设（feed::CITIES 的 name/area 文案）：新增城市
    // 必须在 feed::CITIES 与这里同步加字并重跑本工具，否则页脚字会缺。
    v.extend("广州北京上海杭州成都深圳南京武汉".chars());
    // 其它城市名（图集是构建期固定的，换城市后可把字加进这里重跑本工具）
    v.extend("沪深蓉宁苏津渝长郑岛连门波锡肥福昆尔滨莞佛昌平合州市".chars());
    // 默认行情列表的名称（上证指数 / 深证成指 / 创业板指 / 沪深300）
    v.extend("上证成创业板指A".chars());
    // 歌词卡：中文标点（歌词是任意文本，汉字由 lyric_charset() 补）
    v.extend("！？、；：“”‘’《》【】…—～".chars());
    // Clash 流量卡：标题 / 上下行 / 阈值页脚
    v.extend("流量行阈用".chars());
    v.sort_unstable();
    v.dedup();
    v
}

/// 歌词字体需要的常用汉字：GB2312 一级字库（0xB0A1..0xD7FE，3755 字）。
/// 用 CP936 把区位码转成 Unicode，避免在源码里嵌几千字。
fn lyric_charset() -> Vec<char> {
    let mut v = Vec::with_capacity(3800);
    unsafe {
        for hi in 0xB0u8..=0xD7u8 {
            for lo in 0xA1u8..=0xFEu8 {
                let bytes = [hi, lo];
                let mut w = [0u16; 1];
                let n = windows::Win32::Globalization::MultiByteToWideChar(
                    936,
                    windows::Win32::Globalization::MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
                    &bytes,
                    Some(&mut w),
                );
                if n == 1 {
                    if let Some(c) = char::from_u32(w[0] as u32) {
                        v.push(c);
                    }
                }
            }
        }
    }
    v.sort_unstable();
    v.dedup();
    v
}

/// 哪些字号需要整份歌词字库：歌词卡实际用 9/10/11/13/15（含 15 bold）。
fn needs_lyric_charset(size: i32, bold: bool) -> bool {
    matches!((size, bold), (9 | 10 | 11 | 13 | 15, false) | (15, true))
}

/// 天气图标字形（Segoe UI Symbol 渲染；'…' 兜底与雅黑共享集合无冲突）。
fn icon_charset() -> Vec<char> {
    let mut v: Vec<char> = "☀⛅☁≋☂❄⚡…".chars().collect();
    v.sort_unstable();
    v.dedup();
    v
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlyphRec {
    ch: u32,
    advance: f32,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    /// 字形墨迹左上角相对文字起点的偏移（96dpi 逻辑像素，保留小数）。
    bx: f32,
    /// 字形墨迹顶部相对基线的偏移（向上为正，96dpi 逻辑像素）。
    by: f32,
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// 从 bottom-up DIB 取顶部坐标 (x,y) 的 alpha。
unsafe fn dib_alpha(bits: *const u8, w: usize, h: usize, x: usize, y: usize) -> u8 {
    *bits.add((h - 1 - y) * (w * 4) + x * 4 + 3)
}

fn main() {
    unsafe {
        let screen_dc = GetDC(None);
        let base = charset();
        let icon_charset = icon_charset();
        let lyric = lyric_charset();
        let locale: Vec<u16> = "zh-cn\0".encode_utf16().collect();

        // 字体清单：(family, size, bold, charset)。雅黑覆盖常规文案，
        // 歌词字号额外带 GB2312 一级字库；图标字体只渲染符号。
        let mut specs: Vec<(&str, i32, bool, Vec<char>)> = Vec::new();
        for &size in &YAHEI_SIZES {
            for bold in [false, true] {
                let mut set = base.clone();
                if needs_lyric_charset(size, bold) {
                    set.extend_from_slice(&lyric);
                }
                set.sort_unstable();
                set.dedup();
                specs.push((FONT_FAMILY, size, bold, set));
            }
        }
        for &size in &ICON_SIZES {
            specs.push((ICON_FAMILY, size, false, icon_charset.clone()));
        }

        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
        let d2d: windows::Win32::Graphics::Direct2D::ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let target: ID2D1DCRenderTarget = d2d.CreateDCRenderTarget(&rt_props).unwrap();

        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        put_u32(&mut out, VERSION);
        put_u32(&mut out, specs.len() as u32);

        for (family, size, bold, set) in &specs {
            let family: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
            let bold = *bold;
            let size = *size;
            let charset: &Vec<char> = set;
            let size_hi = size as f32 * SS as f32;
            let weight = if bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            };
            let format: IDWriteTextFormat = dwrite
                .CreateTextFormat(
                    PCWSTR(family.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size_hi,
                    PCWSTR(locale.as_ptr()),
                )
                .unwrap();
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

            // DWrite 字体度量 → 高分辨率基线（layout 顶部到基线的距离）。
            let mut collection = None;
            dwrite
                .GetSystemFontCollection(&mut collection, false)
                .unwrap();
            let collection = collection.unwrap();
            let mut idx = 0u32;
            let mut exists = FALSE;
            collection
                .FindFamilyName(PCWSTR(family.as_ptr()), &mut idx, &mut exists)
                .unwrap();
            let font_family = collection.GetFontFamily(idx).unwrap();
            let font = font_family
                .GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
                .unwrap();
            let mut fm = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut fm);
            let baseline_hi = fm.ascent as f32 * size_hi / fm.designUnitsPerEm as f32;

            // 构建期离屏画布：留 8 个高分辨率像素边距，避免字形被裁。
            let pad = 8usize;
            let cw = (size_hi as usize * 2).max(32) + pad * 2;
            let chh = (size_hi as usize * 3).max(48) + pad * 2;

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw as i32,
                biHeight: chh as i32, // 正数 = bottom-up DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                biSizeImage: (cw * chh * 4) as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = null_mut();
            let hbmp = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .unwrap();
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let old_bmp = SelectObject(mem_dc, HGDIOBJ(hbmp.0));
            target
                .BindDC(
                    mem_dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: cw as i32,
                        bottom: chh as i32,
                    },
                )
                .unwrap();

            let brush = target
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    None,
                )
                .unwrap();
            let rect = D2D_RECT_F {
                // 文字画在 (pad,pad)：bx/by 的算式（min-pad）以「文字起点 = pad」
                // 为前提。此前 rect 从 (0,0) 起画而算式仍减 pad，导致全部字形
                // 的 bx/by 系统性偏移 (-8,+8)——运行时整卡文字画得偏左偏上
                // 8px，贴边/压线（天气表头过分割线、降水时间标签压柱）。
                left: pad as f32,
                top: pad as f32,
                right: cw as f32,
                bottom: chh as f32,
            };

            let mut glyphs: Vec<GlyphRec> = Vec::new();
            let mut raw_atlas = vec![0u8; ATLAS_W * ATLAS_H_MAX];
            let mut row_h = 1usize;
            let mut pen_x = 1usize;
            let mut pen_y = 1usize;

            for &ch in charset.iter() {
                let mut wbuf = [0u16; 2];
                let wstr = ch.encode_utf16(&mut wbuf);
                let layout = dwrite
                    .CreateTextLayout(wstr, &format, size_hi * 4.0, size_hi * 4.0)
                    .unwrap();
                let mut tm = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut tm).unwrap();
                let advance_hi = tm.widthIncludingTrailingWhitespace.max(tm.width);

                let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), cw * chh * 4);
                pixels.fill(0);
                target.BeginDraw();
                target.Clear(None);
                let _ = target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                target.DrawText(
                    wstr,
                    &format,
                    &rect,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
                let _ = target.EndDraw(None, None);

                // 找墨迹外接框（top-down 坐标）。
                let mut min_x = cw;
                let mut min_y = chh;
                let mut max_x = 0usize;
                let mut max_y = 0usize;
                for y in 0..chh {
                    for x in 0..cw {
                        if dib_alpha(bits.cast::<u8>(), cw, chh, x, y) > 0 {
                            if x < min_x {
                                min_x = x;
                            }
                            if x > max_x {
                                max_x = x;
                            }
                            if y < min_y {
                                min_y = y;
                            }
                            if y > max_y {
                                max_y = y;
                            }
                        }
                    }
                }

                let (gw, gh, px, bx, by) = if max_x >= min_x && max_y >= min_y {
                    let gw = (max_x - min_x + 1 + SS - 1) / SS;
                    let gh = (max_y - min_y + 1 + SS - 1) / SS;
                    let mut px = vec![0u8; gw * gh];
                    for gy in 0..gh {
                        for gx in 0..gw {
                            let mut sum = 0u32;
                            let mut count = 0u32;
                            for sy in 0..SS {
                                let hy = min_y + gy * SS + sy;
                                if hy > max_y {
                                    break;
                                }
                                for sx in 0..SS {
                                    let hx = min_x + gx * SS + sx;
                                    if hx > max_x {
                                        break;
                                    }
                                    sum += dib_alpha(bits.cast::<u8>(), cw, chh, hx, hy) as u32;
                                    count += 1;
                                }
                            }
                            px[gy * gw + gx] = if count > 0 {
                                ((sum + count / 2) / count) as u8
                            } else {
                                0
                            };
                        }
                    }
                    let bx = min_x as f32 - pad as f32;
                    let by = baseline_hi - (min_y as f32 - pad as f32);
                    (gw, gh, px, bx / SS as f32, by / SS as f32)
                } else {
                    (0usize, 0usize, Vec::new(), 0.0, 0.0)
                };

                let mut placed = false;
                if gw > 0 && gh > 0 {
                    if pen_x + gw + 1 > ATLAS_W {
                        pen_x = 1;
                        pen_y += row_h;
                    }
                    if pen_y + gh > ATLAS_H_MAX {
                        panic!("atlas overflow at size {size}, char {ch:?}");
                    }
                    for y in 0..gh {
                        let row = &px[y * gw..(y + 1) * gw];
                        raw_atlas
                            [(pen_y + y) * ATLAS_W + pen_x..(pen_y + y) * ATLAS_W + pen_x + gw]
                            .copy_from_slice(row);
                    }
                    placed = true;
                    row_h = row_h.max(gh + 1);
                }
                glyphs.push(GlyphRec {
                    ch: ch as u32,
                    advance: advance_hi / SS as f32,
                    x: if placed { pen_x as u16 } else { 0 },
                    y: if placed { pen_y as u16 } else { 0 },
                    w: gw as u16,
                    h: gh as u16,
                    bx,
                    by,
                });
                if placed {
                    pen_x += gw + 1;
                }
            }

            // 写出：size / bold / baseline / glyph 数 / glyph 表 / 图集
            put_f32(&mut out, size as f32);
            put_u32(&mut out, bold as u32);
            put_f32(&mut out, baseline_hi / SS as f32);
            put_u32(&mut out, glyphs.len() as u32);
            // 图集高度动态截断：只写出实际占用的行（格式支持独立 w/h）。
            let used_h = (pen_y + row_h).min(ATLAS_H_MAX);
            put_u32(&mut out, ATLAS_W as u32);
            put_u32(&mut out, used_h as u32);
            for g in &glyphs {
                put_u32(&mut out, g.ch);
                put_f32(&mut out, g.advance);
                put_u16(&mut out, g.x);
                put_u16(&mut out, g.y);
                put_u16(&mut out, g.w);
                put_u16(&mut out, g.h);
                put_f32(&mut out, g.bx);
                put_f32(&mut out, g.by);
            }
            out.extend_from_slice(&raw_atlas[..ATLAS_W * used_h]);
            eprintln!(
                    "generated: size={size} bold={bold} glyphs={} atlas={ATLAS_W}x{used_h} baseline={:.2}",
                    glyphs.len(),
                    baseline_hi / SS as f32
                );

            let _ = SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(mem_dc);
        }
        ReleaseDC(None, screen_dc);

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/glyph_atlas.bin");
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&out).unwrap();
        eprintln!(
            "wrote {} ({} bytes, {} fonts)",
            path.display(),
            out.len(),
            specs.len()
        );
    }
}
