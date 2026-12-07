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
    D2D1CreateFactory, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1DCRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HGDIOBJ,
};

/// 与 widget_skins.rs 的 FONT_FAMILY 保持一致。
const FONT_FAMILY: &str = "Microsoft YaHei UI";
/// 皮肤里实际用到的全部字号（96dpi 逻辑像素）。
const SIZES: [i32; 6] = [8, 9, 10, 11, 12, 30];
/// 构建期渲染倍率。1 = DirectWrite 原生 96dpi 字形（清晰度最高）。
/// 本机全部显示器 96dpi，运行时 scale=1；若以后接入高 DPI 屏且发现放大发虚，
/// 可把此值调大并让运行时按 scale 选图集，但当前不要下采样，否则小字发糊。
const SS: usize = 1;
/// 图集宽度：512 足够放下所有小字号字形；30px 的大字会换行。
const ATLAS_W: usize = 512;
/// 魔数 + 版本。v2 = DirectWrite 渲染 + f32 bearing（格式不变，仅重生成数据）。
const MAGIC: &[u8; 4] = b"VHG1";
const VERSION: u32 = 2;

/// 图集里必须覆盖的字符。
///
/// 静态文案来自 widget_skins.rs 的 draw_fragment / draw_sleep；
/// 动态文案来自 hm() / night_range() / local_hhmm() / epoch_day_to_*()：
///   `11h39分`、`23:10 → 07:00`、`2026-12-03`、`12-03`、`48 天`、`—`。
fn charset() -> Vec<char> {
    let mut v: Vec<char> = (' '..='~').collect();
    // fragment / sleep 两块卡的静态与动态文案（hm() / night_range() 等）
    v.extend("今日碎片昨晚睡眠近晚天起睡分—→：，。（）·／".chars());
    // stock / weather 两块卡：静态标签 + 动态文案的全量词汇
    // （天气文本来自 weather.rs 的 wmo_text()，标签来自两个 draw 函数）
    v.extend("天气行情等待据…°体感湿风度速温今最高低℃↑↓晴大部朗云阴雾冻毛雨中暴雷阵夹雪雹浮尘沙强未知".chars());
    // 默认城市（state.json 的 weather_city 改成别的城市后，图集里没有的
    // 字会跳过不画——图集是构建期固定的，改城市后可把字加进这里重跑本工具）
    v.extend("北京沪深广杭蓉宁苏津渝汉长郑岛连门波锡肥福昆尔滨莞佛南昌平合州深市".chars());
    // 默认行情列表的名称（上证指数 / 深证成指 / 创业板指 / 沪深300）
    v.extend("上证成创业板指A".chars());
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
        let charset = charset();
        let family: Vec<u16> = FONT_FAMILY.encode_utf16().chain(std::iter::once(0)).collect();
        let locale: Vec<u16> = "zh-cn\0".encode_utf16().collect();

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
        put_u32(&mut out, (SIZES.len() * 2) as u32);

        for &size in &SIZES {
            for &bold in &[false, true] {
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
                dwrite.GetSystemFontCollection(&mut collection, false).unwrap();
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
                let hbmp = CreateDIBSection(
                    Some(screen_dc),
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    None,
                    0,
                )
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
                    left: 0.0,
                    top: 0.0,
                    right: cw as f32,
                    bottom: chh as f32,
                };

                let mut glyphs: Vec<GlyphRec> = Vec::new();
                let mut raw_atlas = vec![0u8; ATLAS_W * ATLAS_W];
                let mut row_h = 1usize;
                let mut pen_x = 1usize;
                let mut pen_y = 1usize;

                for &ch in &charset {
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
                                if x < min_x { min_x = x; }
                                if x > max_x { max_x = x; }
                                if y < min_y { min_y = y; }
                                if y > max_y { max_y = y; }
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
                                px[gy * gw + gx] =
                                    if count > 0 { ((sum + count / 2) / count) as u8 } else { 0 };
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
                        if pen_y + gh > ATLAS_W {
                            panic!("atlas overflow at size {size}, char {ch:?}");
                        }
                        for y in 0..gh {
                            let row = &px[y * gw..(y + 1) * gw];
                            raw_atlas[(pen_y + y) * ATLAS_W + pen_x
                                ..(pen_y + y) * ATLAS_W + pen_x + gw]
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
                put_u32(&mut out, ATLAS_W as u32);
                put_u32(&mut out, ATLAS_W as u32);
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
                out.extend_from_slice(&raw_atlas);
                eprintln!(
                    "generated: size={size} bold={bold} glyphs={} baseline={:.2}",
                    glyphs.len(),
                    baseline_hi / SS as f32
                );

                let _ = SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
                let _ = DeleteDC(mem_dc);
            }
        }
        ReleaseDC(None, screen_dc);

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/glyph_atlas.bin");
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&out).unwrap();
        eprintln!(
            "wrote {} ({} bytes, {} fonts)",
            path.display(),
            out.len(),
            SIZES.len() * 2
        );
    }
}
