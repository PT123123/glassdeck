//! 预栅格化字形图集的运行时读取与 CPU 合成。
//!
//! 背景（2026-12-07 内存优化）：
//! 原先 `vigorhub-widget.exe` 用 DirectWrite 在运行时绘制文字，首次 DrawText
//! 会加载 dwrite.dll 并映射微软雅黑字体文件，私有内存固定在 ~106MB。
//! 现在字形在构建期由 `gen_glyph_atlas` 用 DirectWrite 按 96dpi 原生栅格化成
//! 8-bit alpha 图集（本机全 96dpi，1:1 取样最清晰），运行时只做
//! 「按字形贴进 DIB」的 CPU 混合，
//! 不再加载 DirectWrite / 字体文件。
//!
//! 图集格式（小端，见 src/bin/gen_glyph_atlas.rs）：
//!   "VHG1" | version:u32 | font_count:u32
//!   每个 font: size:f32, bold:u32, baseline:f32, glyph_count:u32,
//!              atlas_w:u32, atlas_h:u32,
//!             glyph_count × { ch:u32, advance:f32, x:u16, y:u16, w:u16, h:u16,
//!                             bx:f32, by:f32 },
//!             atlas_w*atlas_h 字节 alpha


const DATA: &[u8] = include_bytes!("../assets/glyph_atlas.bin");
const MAGIC: &[u8; 4] = b"VHG1";
const VERSION: u32 = 2;

/// 单个字形：`x/y/w/h` 是图集内的像素矩形，`bx/by` 是相对文字起点/基线的
/// 96dpi 逻辑像素偏移（保留小数，供运行时做亚像素定位）。
///
/// 24 字节紧凑布局（图集坐标 u16）。整份图集约 3.5 万个字形，用 `Vec`
/// 排序 + 二分而不是 `HashMap`：省掉桶数组/控制字节，索引从 ~2.2MB 降到
/// ~0.8MB；查找只多几次比较，文字 blit 每千字仍 <1ms。
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    /// 字符码点（排序键）。
    pub ch: u32,
    pub advance: f32,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub bx: f32,
    pub by: f32,
}

/// 一组同字号/字重的字形及共享 alpha 图集。
pub struct AtlasFont {
    pub size: f32,
    pub bold: bool,
    /// DWrite 基线：基线相对于文字矩形顶部的像素偏移。
    pub baseline: f32,
    pub atlas_w: usize,
    pub alpha: &'static [u8],
    /// 按码点排序的字形表（解析时排好序，查询走二分）。
    pub glyphs: Vec<Glyph>,
}

impl AtlasFont {
    /// 查字形。`glyphs` 已按 `ch` 排序。
    #[inline]
    pub fn glyph(&self, ch: char) -> Option<&Glyph> {
        self.glyphs
            .binary_search_by(|g| g.ch.cmp(&(ch as u32)))
            .ok()
            .map(|i| &self.glyphs[i])
    }

    pub fn has(&self, ch: char) -> bool {
        self.glyph(ch).is_some()
    }
}

/// 全部字号/字重的图集，进程内一份静态数据。
pub struct GlyphAtlas {
    fonts: Vec<AtlasFont>,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        s
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take(2).try_into().unwrap())
    }
}

impl GlyphAtlas {
    /// 解析内嵌图集。数据由构建期工具生成并随源码提交，不会解析失败。
    pub fn load() -> Option<Self> {
        let mut c = Cursor { data: DATA, pos: 0 };
        if c.take(4) != MAGIC {
            return None;
        }
        if c.u32() != VERSION {
            return None;
        }
        let count = c.u32() as usize;
        let mut fonts = Vec::with_capacity(count);
        for _ in 0..count {
            let size = c.f32();
            let bold = c.u32() != 0;
            let baseline = c.f32();
            let n = c.u32() as usize;
            let atlas_w = c.u32() as usize;
            let atlas_h = c.u32() as usize;
            let mut glyphs = Vec::with_capacity(n);
            for _ in 0..n {
                glyphs.push(Glyph {
                    ch: c.u32(),
                    advance: c.f32(),
                    x: c.u16(),
                    y: c.u16(),
                    w: c.u16(),
                    h: c.u16(),
                    bx: c.f32(),
                    by: c.f32(),
                });
            }
            // 生成器按字符集去重过，这里只防御性排序（查询依赖顺序）。
            glyphs.sort_unstable_by_key(|g| g.ch);
            glyphs.dedup_by_key(|g| g.ch);
            let alpha = c.take(atlas_w * atlas_h);
            fonts.push(AtlasFont {
                size,
                bold,
                baseline,
                atlas_w,
                alpha,
                glyphs,
            });
        }
        Some(Self { fonts })
    }

    pub fn font(&self, size: f32, bold: bool) -> Option<&AtlasFont> {
        if let Some(f) = self
            .fonts
            .iter()
            .find(|f| f.bold == bold && (f.size - size).abs() < 0.01)
        {
            return Some(f);
        }
        self.fonts.iter().filter(|f| f.bold == bold).min_by(|a, b| {
            ((a.size - size).abs())
                .partial_cmp(&((b.size - size).abs()))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// 文字宽度（96dpi 逻辑像素）。右对齐的 `right_x()` 用得上。
    pub fn text_width(&self, s: &str, size: f32, bold: bool) -> f32 {
        let Some(font) = self.font(size, bold) else {
            return 0.0;
        };
        s.chars()
            .map(|ch| {
                font.glyph(ch)
                    .map(|g| g.advance)
                    .unwrap_or(font.size * 0.5)
            })
            .sum()
    }

    /// 把一行文字按 source-over 混合进 BGRA 预乘 DIB。
    ///
    /// 字形起点保留亚像素偏移，采样用双线性插值：这是 DirectWrite 小字
    /// 清晰度的关键；直接对起点/advance 取整会让中文看起来发虚且重绘时跳 1px。
    ///
    /// 混合走整数查表：覆盖率 0..255 预乘好颜色通道，逐像素只做两次
    /// 乘加（`mul255`），比每像素 f32 往返省一个数量级；文末的 CPU 探针
    /// 量的是整帧预算。
    pub fn blit(
        &self,
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        x: f32,
        y: f32,
        s: &str,
        size: f32,
        bold: bool,
        rgba: [u8; 4],
        scale: f32,
    ) {
        let Some(font) = self.font(size, bold) else {
            return;
        };
        let a0 = rgba[3];
        if a0 == 0 || scale <= 0.0 {
            return;
        }
        // cov[图集 alpha] = 叠加文字自身不透明度后的覆盖率（0..255）。
        let mut cov = [0u8; 256];
        for (i, c) in cov.iter_mut().enumerate() {
            *c = (i as u32 * a0 as u32 / 255) as u8;
        }
        // 预乘色表：src = 颜色 × 覆盖率；dst 已是预乘 BGRA。
        let mut pb = [0u16; 256];
        let mut pg = [0u16; 256];
        let mut pr = [0u16; 256];
        for i in 0..256 {
            let k = cov[i] as u32;
            pb[i] = (rgba[2] as u32 * k / 255) as u16; // BGRA 的 B
            pg[i] = (rgba[1] as u32 * k / 255) as u16;
            pr[i] = (rgba[0] as u32 * k / 255) as u16;
        }
        let baseline = (y + font.baseline) * scale;
        let mut pen = x * scale;
        let inv_scale = 1.0 / scale;

        for ch in s.chars() {
            let Some(g) = font.glyph(ch) else {
                pen += font.size * 0.5 * scale;
                continue;
            };
            if g.w > 0 && g.h > 0 {
                let dx_f = pen + g.bx * scale;
                let dy_f = baseline - g.by * scale;
                let dx0 = dx_f.floor() as i32;
                let dy0 = dy_f.floor() as i32;
                let fx = dx_f - dx0 as f32;
                let fy = dy_f - dy0 as f32;
                let dw = (g.w as f32 * scale).ceil() as i32 + 2;
                let dh = (g.h as f32 * scale).ceil() as i32 + 2;
                blit_glyph(
                    dst, dst_w, dst_h, font, g, dx0, dy0, fx, fy, inv_scale, dw, dh, &cov, &pb,
                    &pg, &pr,
                );
            }
            pen += g.advance * scale;
        }
    }
}

/// `x * y / 255`（x ≤ 255×255），加 127 四舍五入。
#[inline]
fn mul255(x: u16, y: u16) -> u32 {
    (x as u32 * y as u32 + 127) / 255
}

#[allow(clippy::too_many_arguments)]
fn blit_glyph(
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    font: &AtlasFont,
    g: &Glyph,
    dx0: i32,
    dy0: i32,
    fx: f32,
    fy: f32,
    inv_scale: f32,
    dw: i32,
    dh: i32,
    cov: &[u8; 256],
    pb: &[u16; 256],
    pg: &[u16; 256],
    pr: &[u16; 256],
) {
    let cx0 = dx0.max(0);
    let cy0 = dy0.max(0);
    let cx1 = (dx0 + dw).min(dst_w as i32);
    let cy1 = (dy0 + dh).min(dst_h as i32);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    for py in cy0..cy1 {
        let sy = ((py - dy0) as f32 - fy) * inv_scale;
        let mut sx = ((cx0 - dx0) as f32 - fx) * inv_scale;
        let row = py as usize * dst_w;
        for px in cx0..cx1 {
            let a = sample_alpha(font, g, sx, sy);
            sx += inv_scale;
            if a == 0 {
                continue;
            }
            let sa = cov[a as usize] as u32;
            let inv = 255 - sa;
            let di = (row + px as usize) * 4;
            // dst 已经是预乘 BGRA：B 在 byte0、R 在 byte2。
            // out = src + dst*(1-src_a)。
            dst[di] = (pb[a as usize] as u32 + mul255(dst[di] as u16, inv as u16)) as u8;
            dst[di + 1] = (pg[a as usize] as u32 + mul255(dst[di + 1] as u16, inv as u16)) as u8;
            dst[di + 2] = (pr[a as usize] as u32 + mul255(dst[di + 2] as u16, inv as u16)) as u8;
            dst[di + 3] = (sa + mul255(dst[di + 3] as u16, inv as u16)).min(255) as u8;
        }
    }
}

/// 双线性采样字形 alpha（整数权重）。图集像素中心按整数坐标处理；图集外
/// 一圈按 0 参与插值，这样亚像素偏移为 0.5 时边缘能得到正确的半覆盖。
#[inline]
fn sample_alpha(font: &AtlasFont, g: &Glyph, sx: f32, sy: f32) -> u8 {
    if sx < -1.0 || sy < -1.0 || sx >= g.w as f32 || sy >= g.h as f32 {
        return 0;
    }
    let x0 = sx.floor() as i32;
    let y0 = sy.floor() as i32;
    // 0..=256：1.0 权重正好是 256，最后统一 >>16。
    let tx = ((sx - x0 as f32) * 256.0) as u32;
    let ty = ((sy - y0 as f32) * 256.0) as u32;
    let at = |x: i32, y: i32| -> u32 {
        if x < 0 || y < 0 || x >= g.w as i32 || y >= g.h as i32 {
            return 0;
        }
        font.alpha[(g.y as usize + y as usize) * font.atlas_w + g.x as usize + x as usize] as u32
    };
    let w00 = (256 - tx) * (256 - ty);
    let w01 = tx * (256 - ty);
    let w10 = (256 - tx) * ty;
    let w11 = tx * ty;
    let sum = at(x0, y0) * w00 + at(x0 + 1, y0) * w01 + at(x0, y0 + 1) * w10
        + at(x0 + 1, y0 + 1) * w11;
    ((sum + 32768) >> 16).min(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_loads_and_covers_skin_text() {
        let a = GlyphAtlas::load().expect("atlas must parse");
        // 雅黑 14 字号 × 2 字重 + Segoe UI Symbol 图标 20/34 常规 = 30
        assert_eq!(a.fonts.len(), 30);
        let text = "今日碎片昨晚睡眠近天起睡分—→0123456789h: -/ \
                    天气行情等待据…°体感湿度风今最高晴大朗云阴雾冻毛雨暴雷阵伴冰粒雪雹 \
                    上证成创业板指A市 \
                    行情盘前午休中已收刚钟前刷分时日开高低连接腾控股讯数贵茅台¥阿里巴巴平安银行美团苹果 \
                    未小来降水值峰预计无更间量向出日落日期概率入黄埔区开源大道东 \
                    流量行阈用";
        for &size in &[8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 18.0, 21.0, 24.0, 28.0, 30.0, 40.0] {
            for bold in [false, true] {
                let f = a.font(size, bold).unwrap();
                for ch in text.chars().filter(|c| !c.is_whitespace()) {
                    assert!(
                        f.has(ch),
                        "missing {ch:?} at {size}/{bold}"
                    );
                }
            }
        }
        // 图标字形：只在图标字体（20/34 常规）里
        let icons = "☀⛅☁≋☂❄⚡";
        for &size in &[20.0, 34.0] {
            let f = a.font(size, false).unwrap();
            for ch in icons.chars() {
                assert!(f.has(ch), "missing icon {ch:?} at {size}");
            }
        }
        // 新字号（18/21/24/28/40 两个权重都该存在）
        for &size in &[18.0, 21.0, 24.0, 28.0, 40.0] {
            assert!(a.font(size, false).is_some(), "missing size {size}");
            assert!(a.font(size, true).is_some(), "missing bold size {size}");
        }
    }

    #[test]
    fn width_matches_advance_sum() {
        let a = GlyphAtlas::load().unwrap();
        let w = a.text_width("12:34", 9.0, false);
        assert!(w > 10.0 && w < 60.0, "unexpected width {w}");
    }

    /// 临时探针：打印字体 baseline 与关键字形度量（排查布局压线用）。
    #[test]
    #[ignore]
    fn dump_font_metrics() {
        let a = GlyphAtlas::load().unwrap();
        for (size, bold) in [(8.0f32, false), (9.0, false), (11.0, true), (28.0, false), (34.0, false)] {
            let f = a.font(size, bold).unwrap();
            println!(
                "font size={size} bold={bold} atlas_size={} baseline={:.2}",
                f.size, f.baseline
            );
            for ch in ['日', '期', '概', '率', '0', '8', ':', '/', '°', 'C', '☂', '☀'] {
                match f.glyph(ch) {
                    Some(g) => println!(
                        "  {ch:?} advance={:.2} bx={:.2} by={:.2} w={} h={}",
                        g.advance, g.bx, g.by, g.w, g.h
                    ),
                    None => println!("  {ch:?} MISSING"),
                }
            }
        }
    }
}
