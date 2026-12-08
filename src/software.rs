//! CPU 软件光栅：[`Canvas`] 契约的第二个实现，集显机器的默认后端。
//!
//! 与 GPU 版（`render::FrameD2D`）共用皮肤代码——这验证了 canvas 契约的
//! 价值：换后端皮肤零改动。像素格式为预乘 BGRA：直接写 UpdateLayeredWindow
//! 的 DIB 内存，就地混合，不做 GPU 读回。
//!
//! 为什么集显默认走这里：D3D11/D2D 设备会把 Intel 驱动（`igd10umt64xe.dll`、
//! `igc64.dll`…）映射进进程，并占用几十 MB 共享显存；而卡片只是几块小图，
//! CPU 画一帧 ~6ms（数据更新才重绘，空闲 0%），内存却省 40MB+。
//! 独显机器仍由 `render::Renderer` 按适配器自动选 GPU。
//!
//! 圆角用 SDF 覆盖率抗锯齿；文字复用构建期字形图集（`glyph_atlas`）。

use crate::canvas::Canvas;
use crate::glyph_atlas::GlyphAtlas;

/// 一帧内延后合成的文字（与 GPU 后端 `FrameD2D` 的语义一致：文字总在
/// 全部图形之上，不受调用顺序影响）。
struct TextRun {
    x: f32,
    y: f32,
    s: String,
    size: f32,
    bold: bool,
    rgba: [u8; 4],
}

/// 画在一段预乘 BGRA 内存上的画布。
pub struct SoftwareCanvas<'a> {
    buf: &'a mut [u8],
    w: usize,
    h: usize,
    atlas: &'a GlyphAtlas,
    /// 96dpi 逻辑 → 物理像素的缩放（窗口 DPI / 96）。
    scale: f32,
    /// 文字先入队，`flush_text()` 时统一贴到图形之上。
    texts: Vec<TextRun>,
}

impl<'a> SoftwareCanvas<'a> {
    pub fn new(
        buf: &'a mut [u8],
        w: usize,
        h: usize,
        atlas: &'a GlyphAtlas,
        scale: f32,
    ) -> SoftwareCanvas<'a> {
        SoftwareCanvas {
            buf,
            w,
            h,
            atlas,
            scale,
            texts: Vec::new(),
        }
    }

    /// 把入队文字合成到画布上（一帧绘制结束时调用一次）。
    pub fn flush_text(&mut self) {
        for t in std::mem::take(&mut self.texts) {
            self.atlas.blit(
                self.buf,
                self.w,
                self.h,
                t.x,
                t.y,
                &t.s,
                t.size,
                t.bold,
                t.rgba,
                self.scale,
            );
        }
    }

    /// 清空为全透明（每帧第一步）。
    pub fn clear(&mut self) {
        for b in self.buf.iter_mut() {
            *b = 0;
        }
    }

    /// 圆角盒 SDF：返回该点到盒边界的带符号距离（盒内为负）。
    /// `px/py` 为相对盒中心的坐标。标准 rounded-box SDF（iq 公式）。
    fn sdf(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let qx = px.abs() - (hw - r);
        let qy = py.abs() - (hh - r);
        let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }
}

/// 预乘 alpha source-over：`out = src + dst * (1 - src_a)`。
/// `rgba` 是非预乘输入，coverage 0..1。
fn blend(buf: &mut [u8], i: usize, rgba: [u8; 4], cov: f32) {
    if cov <= 0.0 {
        return;
    }
    let a = rgba[3] as f32 / 255.0 * cov;
    if a >= 1.0 {
        // 全覆盖：直接写预乘色
        buf[i] = (rgba[2] as u32 * rgba[3] as u32 / 255) as u8;
        buf[i + 1] = (rgba[1] as u32 * rgba[3] as u32 / 255) as u8;
        buf[i + 2] = (rgba[0] as u32 * rgba[3] as u32 / 255) as u8;
        buf[i + 3] = rgba[3];
        return;
    }
    let inv = 1.0 - a;
    let dst_a = buf[i + 3] as f32 / 255.0;
    let out_a = a + dst_a * inv;
    for (ch, c) in [(0usize, 2usize), (1, 1), (2, 0)] {
        // 预乘域 source-over：out = src_pm + dst_pm * (1 - src_a)
        let src_c = rgba[c] as f32 / 255.0 * a; // 预乘
        let dst_c = buf[i + ch] as f32 / 255.0; // 已是预乘
        let v = (src_c + dst_c * inv).min(1.0);
        buf[i + ch] = (v * 255.0) as u8;
    }
    buf[i + 3] = (out_a.min(1.0) * 255.0) as u8;
}

impl Canvas for SoftwareCanvas<'_> {
    fn fill_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgba: [u8; 4]) {
        if rgba[3] == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.scale;
        // 逻辑坐标 → 物理像素
        let (px, py) = (x * s, y * s);
        let (pw, ph) = (w * s, h * s);
        let pr = (r * s).min(pw / 2.0).min(ph / 2.0);
        let (hw, hh) = (pw / 2.0, ph / 2.0);
        let (cx, cy) = (px + hw, py + hh);
        let x0 = px.max(0.0).floor() as usize;
        let x1 = ((px + pw).ceil() as usize).min(self.w);
        let y0 = py.max(0.0).floor() as usize;
        let y1 = ((py + ph).ceil() as usize).min(self.h);
        for yy in y0..y1 {
            for xx in x0..x1 {
                let d = Self::sdf(xx as f32 + 0.5 - cx, yy as f32 + 0.5 - cy, hw, hh, pr);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend(self.buf, (yy * self.w + xx) * 4, rgba, cov);
                }
            }
        }
    }

    fn stroke_rounded(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        rgba: [u8; 4],
        width: f32,
    ) {
        if rgba[3] == 0 || w <= 0.0 || h <= 0.0 || width <= 0.0 {
            return;
        }
        let s = self.scale;
        let (px, py) = (x * s, y * s);
        let (pw, ph) = (w * s, h * s);
        let t = width * s; // 描边厚（物理）
        let outer_r = (r * s).min(pw / 2.0).min(ph / 2.0);
        let inner_r = (outer_r - t).max(0.0);
        let (hw, hh) = (pw / 2.0, ph / 2.0);
        let (cx, cy) = (px + hw, py + hh);
        let x0 = px.max(0.0).floor() as usize;
        let x1 = ((px + pw).ceil() as usize).min(self.w);
        let y0 = py.max(0.0).floor() as usize;
        let y1 = ((py + ph).ceil() as usize).min(self.h);
        for yy in y0..y1 {
            for xx in x0..x1 {
                let d = Self::sdf(xx as f32 + 0.5 - cx, yy as f32 + 0.5 - cy, hw, hh, outer_r);
                let d_in = Self::sdf(
                    xx as f32 + 0.5 - cx,
                    yy as f32 + 0.5 - cy,
                    hw - t,
                    hh - t,
                    inner_r,
                );
                // 在外盒内且不在内盒内 = 描边带（各自 SDF 覆盖率近似）
                let cov = ((0.5 - d).clamp(0.0, 1.0)) * ((0.5 + d_in).clamp(0.0, 1.0));
                if cov > 0.0 {
                    blend(self.buf, (yy * self.w + xx) * 4, rgba, cov);
                }
            }
        }
    }

    fn text(&mut self, x: f32, y: f32, s: &str, size: f32, bold: bool, rgba: [u8; 4]) {
        // 与 GPU 后端一致：先入队，帧末统一贴到图形之上。
        self.texts.push(TextRun {
            x,
            y,
            s: s.to_string(),
            size,
            bold,
            rgba,
        });
    }

    fn text_width(&self, s: &str, size: f32, bold: bool) -> f32 {
        self.atlas.text_width(s, size, bold)
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn stroke_polyline(&mut self, pts: &[(f32, f32)], rgba: [u8; 4], width: f32) {
        if rgba[3] == 0 || pts.len() < 2 {
            return;
        }
        let s = self.scale;
        let t = width * s;
        // 物理坐标下的折线
        let p: Vec<(f32, f32)> = pts.iter().map(|q| (q.0 * s, q.1 * s)).collect();
        // 沿线段步进、盖边长 t 的方块：1.6px 级别宽度的折线，方块拼接连成
        // 平滑粗线（抗锯齿由 SDF 风格的覆盖率近似承担，视觉上与 D2D 一致）。
        let step = 0.5;
        let half = t / 2.0;
        for seg in p.windows(2) {
            let (x0, y0) = seg[0];
            let (x1, y1) = seg[1];
            let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            let n = ((len / step).ceil() as usize).max(1);
            for k in 0..=n {
                let u = k as f32 / n as f32;
                let cx = x0 + (x1 - x0) * u;
                let cy = y0 + (y1 - y0) * u;
                self.stamp(cx, cy, half, rgba);
            }
        }
    }

    fn fill_area_gradient(
        &mut self,
        pts: &[(f32, f32)],
        bottom_y: f32,
        top: [u8; 4],
        bottom: [u8; 4],
    ) {
        if pts.len() < 2 {
            return;
        }
        let s = self.scale;
        let p: Vec<(f32, f32)> = pts.iter().map(|q| (q.0 * s, q.1 * s)).collect();
        let yb = bottom_y * s;
        let mut poly = p.clone();
        poly.push((p.last().unwrap().0, yb));
        poly.push((p.first().unwrap().0, yb));

        let y_min = p.iter().map(|q| q.1).fold(f32::MAX, f32::min);
        let y_min = y_min.min(yb);
        let y_max = yb;
        let span = (y_max - y_min).max(1.0);

        let yy0 = (y_min.floor() as i32).max(0);
        let yy1 = ((y_max.ceil() as i32) as usize).min(self.h) as i32;
        for yy in yy0..yy1 {
            // 偶奇扫描线求交
            let mut xs: Vec<f32> = Vec::with_capacity(8);
            for seg in poly.windows(2) {
                let (xa, ya) = seg[0];
                let (xb, yb2) = seg[1];
                if (ya <= yy as f32 && yb2 > yy as f32) || (yb2 <= yy as f32 && ya > yy as f32) {
                    let t = (yy as f32 - ya) / (yb2 - ya);
                    xs.push(xa + (xb - xa) * t);
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            // 渐变插值系数（物理行）
            let tt = ((yy as f32 - y_min) / span).clamp(0.0, 1.0);
            let mut col = [0u8; 4];
            for ch in 0..4 {
                col[ch] = (top[ch] as f32 + (bottom[ch] as f32 - top[ch] as f32) * tt) as u8;
            }
            for pair in xs.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                let x0 = pair[0].max(0.0).ceil() as usize;
                let x1 = ((pair[1]).floor() as usize).min(self.w);
                for xx in x0..x1 {
                    blend(self.buf, (yy as usize * self.w + xx) * 4, col, 1.0);
                }
            }
        }
    }
}

impl SoftwareCanvas<'_> {
    /// 在物理坐标 `(cx, cy)` 处盖一个边长 `2*half` 的实心方块（带 0.5px
    /// 软边）。折线描边的基本笔画。
    fn stamp(&mut self, cx: f32, cy: f32, half: f32, rgba: [u8; 4]) {
        let x0 = ((cx - half).floor() as i32).max(0);
        let x1 = ((cx + half).ceil() as usize).min(self.w) as i32;
        let y0 = ((cy - half).floor() as i32).max(0);
        let y1 = ((cy + half).ceil() as usize).min(self.h) as i32;
        for yy in y0..y1 {
            // 0.5px 软边：像素中心到方块边的距离 clamp
            let dy = (yy as f32 + 0.5 - cy).abs();
            let cov_y = (half - dy + 0.5).clamp(0.0, 1.0);
            for xx in x0..x1 {
                let dx = (xx as f32 + 0.5 - cx).abs();
                let cov = (cov_y * (half - dx + 0.5).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend(
                        self.buf,
                        (yy as usize * self.w + xx as usize) * 4,
                        rgba,
                        cov,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_sets_pixels_inside_and_clears_alpha() {
        let atlas = GlyphAtlas::load().unwrap();
        let mut buf = vec![0u8; 40 * 20 * 4];
        let mut c = SoftwareCanvas::new(&mut buf, 40, 20, &atlas, 1.0);
        c.clear();
        c.fill_rounded(5.0, 5.0, 20.0, 10.0, 2.0, [255, 0, 0, 255]);
        let center = (10 * 40 + 15) * 4; // 盒中心
        assert_eq!(buf[center + 2], 255); // R
        assert_eq!(buf[center + 3], 255); // A
        let outside = (2 * 40 + 2) * 4;
        assert_eq!(buf[outside + 3], 0);
    }

    #[test]
    fn text_is_deferred_until_flush() {
        let atlas = GlyphAtlas::load().unwrap();
        let mut buf = vec![0u8; 40 * 20 * 4];
        {
            let mut c = SoftwareCanvas::new(&mut buf, 40, 20, &atlas, 1.0);
            c.text(0.0, 0.0, "AB", 11.0, false, [255, 255, 255, 255]);
            // 入队阶段不落笔（保证文字总在图形之上）。
            assert!(c.buf.iter().all(|&b| b == 0), "text drawn before flush");
            c.flush_text();
        }
        assert!(buf.chunks(4).any(|p| p[3] > 0), "no glyph pixels after flush");
    }

    #[test]
    fn blend_premultiplied_source_over() {
        let mut buf = vec![0u8; 4];
        blend(&mut buf, 0, [255, 255, 255, 128], 1.0);
        // src=白 alpha 0.5 → 预乘 B=G=R=128, A=128
        assert_eq!(buf[0], 128);
        assert_eq!(buf[3], 128);
    }

    /// 性能探针（默认忽略；`cargo test --release frame_cost_probe -- --ignored --nocapture`）。
    /// 拖动卡片时每帧会重绘全部 5 张卡，这里给出 CPU 后端的单帧预算。
    #[test]
    #[ignore]
    fn frame_cost_probe() {
        let atlas = GlyphAtlas::load().unwrap();
        let snap = crate::layout::WidgetSnapshot::default();
        for spec in crate::skins::SKINS {
            let (w, h) = spec.size;
            let mut buf = vec![0u8; w as usize * h as usize * 4];
            let mut c = SoftwareCanvas::new(&mut buf, w as usize, h as usize, &atlas, 1.0);
            let n = 50;
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                c.clear();
                (spec.draw)(&mut c, &snap, spec.size);
                c.flush_text();
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!("{:<10} {}x{}: {:.3} ms/frame", spec.id, w, h, ms);
        }

        // 纯文字带宽：一行 ~70 字 × 200 次，报每 1000 字的混合耗时。
        let text = "今日碎片 12:34 昨晚睡眠 5h17分 天气 23.1°C 毛毛雨 HK$ 349.40 \
                    +3.01% 上证指数 创业板指 阿里巴巴 平安银行 美团 腾讯控股";
        let chars = text.chars().count() as f64;
        let mut buf = vec![0u8; 700 * 48 * 4];
        for size in [9.0f32, 11.0, 15.0, 30.0] {
            let n = 200;
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                atlas.blit(
                    &mut buf,
                    700,
                    48,
                    4.0,
                    4.0,
                    text,
                    size,
                    false,
                    [255, 255, 255, 255],
                    1.0,
                );
            }
            let per_k = t0.elapsed().as_secs_f64() * 1000.0 / n as f64 / chars * 1000.0;
            println!("text {size:>4.0}px: {per_k:.3} ms / 1000 chars");
        }
    }

    #[test]
    fn sdf_shape() {
        // 盒 (10x6, r=2) 中心在原点：中心距离 -3，边界 0，外 3x 远为 +3
        assert!((SoftwareCanvas::sdf(0.0, 0.0, 5.0, 3.0, 2.0) - (-3.0)).abs() < 1e-4);
        assert!(SoftwareCanvas::sdf(5.0, 0.0, 5.0, 3.0, 2.0).abs() < 1e-4);
        assert!(SoftwareCanvas::sdf(8.0, 0.0, 5.0, 3.0, 2.0) > 0.0);
        // 直边部分
        assert!(SoftwareCanvas::sdf(0.0, 3.0, 5.0, 3.0, 2.0).abs() < 1e-4);
    }
}
