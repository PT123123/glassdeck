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

    /// 离屏渲染验收（默认忽略；人工排查布局时跑）：
    /// `cargo test --release dump_card_renders -- --ignored --nocapture`
    ///
    /// 把全部皮肤按 1.0 / 1.25 / 1.5 三档用**样例数据**渲染成 PNG 写到
    /// `target/card_renders/`，并打印真实墨迹（字形 bx/by/h，非设计稿框）
    /// 的边缘边距与「文字 vs 矩形」重叠分析——用户肉眼看到的贴边/压线
    /// 只有这条路能复现。
    #[test]
    #[ignore]
    fn dump_card_renders() {
        let atlas = GlyphAtlas::load().unwrap();
        let snap = sample_snapshot();
        inject_sample_feeds();
        let dir = std::path::Path::new("target/card_renders");
        let _ = std::fs::create_dir_all(dir);

        for &scale in &[1.0f32, 1.25, 1.5] {
            println!("\n=== ink analysis @ scale {scale} ===");
            for spec in crate::skins::SKINS {
                let (lw, lh) = spec.size;
                let pw = (lw * scale).ceil() as usize;
                let ph = (lh * scale).ceil() as usize;
                let mut buf = vec![0u8; pw * ph * 4];
                let mut runs: Vec<TextRunRec> = Vec::new();
                {
                    let mut c = SoftwareCanvas::new(&mut buf, pw, ph, &atlas, scale);
                    c.clear();
                    let mut rec = RecordCanvas {
                        inner: &mut c,
                        runs: &mut runs,
                    };
                    (spec.draw)(&mut rec, &snap, spec.size);
                    c.flush_text();
                }
                let path = dir.join(format!("{}@{}.png", spec.id, scale));
                write_png(&path, pw, ph, &buf);
                dump_ink_analysis(&atlas, scale, spec, &runs);
            }
        }
    }

    /// 验收用样例快照（覆盖各皮肤的典型/最坏文案长度）。
    fn sample_snapshot() -> crate::layout::WidgetSnapshot {
        use crate::layout::SleepNight;
        let base = crate::timeutil::ymd_to_epoch_day(2026, 12, 8);
        let mk = |day: i64, total: i64| SleepNight {
            epoch_day: day,
            total_minutes: total,
            bed_minutes: 1390,
            wake_minutes: 420,
            deep_minutes: total / 4,
            light_minutes: total / 2,
            rem_minutes: total - total / 4 - total / 2,
        };
        crate::layout::WidgetSnapshot {
            sleeps: vec![mk(base, 699), mk(base - 1, 583), mk(base - 2, 441)],
            usage_days: (0..56).rev().map(|i| (base - i, 3600 + i * 137)).collect(),
            screen_last: Some(((base * 86_400 - 3600) * 1000, (base * 86_400) * 1000)),
            weather: None,
            stocks: vec![],
            now_millis: (base * 86_400 + 14 * 3600) * 1000,
        }
    }

    /// 给天气/行情卡注入样例数据（走运行时同一读取路径 `feed::weather()`）。
    fn inject_sample_feeds() {
        use crate::feed::{FcDay, PrecipSlot, StockCard, TrendMode, WeatherFull};
        let now = crate::feed::now_secs() * 1000;
        let weather = WeatherFull {
            area: "广州 · 黄埔区 · 开源大道东".into(),
            code: 61,
            is_day: true,
            temp: Some(23.4),
            feels: Some(24.1),
            humidity: Some(87.0),
            wind: Some(12.3),
            wind_dir: Some(45),
            precip: Some(0.5),
            rise: "06:55".into(),
            set: "17:45".into(),
            uv: Some(3.2),
            rain_sum: Some(12.3),
            days: [
                FcDay {
                    date: "12/08".into(),
                    code: 61,
                    hi: Some(24.1),
                    lo: Some(19.2),
                    pop: Some(80.0),
                },
                FcDay {
                    date: "12/09".into(),
                    code: 3,
                    hi: Some(22.0),
                    lo: Some(18.0),
                    pop: Some(40.0),
                },
                FcDay {
                    date: "12/10".into(),
                    code: 0,
                    hi: Some(25.0),
                    lo: Some(17.0),
                    pop: Some(10.0),
                },
            ],
            slots: [
                PrecipSlot { time: "14:00".into(), mm: Some(0.8), prob: Some(90.0) },
                PrecipSlot { time: "14:15".into(), mm: Some(0.5), prob: Some(85.0) },
                PrecipSlot { time: "14:30".into(), mm: Some(0.2), prob: Some(60.0) },
                PrecipSlot { time: "14:45".into(), mm: Some(0.0), prob: Some(30.0) },
                PrecipSlot { time: "15:00".into(), mm: None, prob: Some(20.0) },
                PrecipSlot { time: "15:15".into(), mm: None, prob: Some(10.0) },
                PrecipSlot { time: "15:30".into(), mm: None, prob: Some(5.0) },
                PrecipSlot { time: "15:45".into(), mm: None, prob: Some(0.0) },
            ],
            peak_mm: Some(0.8),
            fetched_ms: now,
        };
        let stock = StockCard {
            secid: "116.00700".into(),
            name: "腾讯控股".into(),
            code: "00700".into(),
            currency: "HK$",
            price: Some(363.4),
            prev_close: Some(360.0),
            chg: Some(3.4),
            pct: Some(0.94),
            open: Some(358.0),
            high: Some(365.0),
            low: Some(357.2),
            mode: TrendMode::Intraday,
            limit: 80,
            trend: (0..80)
                .map(|i| 358.0 + (i as f64 * 0.7).sin() * 4.0 + i as f64 * 0.06)
                .collect(),
            fetched_ms: now,
        };
        crate::feed::inject_for_render(Some(stock), Some(weather));
        // Clash 流量卡：样例快照（走运行时同一读取路径 `clash::snapshot()`）。
        crate::clash::inject_for_render(Some(crate::clash::ClashSnapshot {
            up_bytes: 323_573_436,
            down_bytes: 644_184_675,
            threshold_bytes: 2 * 1024 * 1024 * 1024,
            alerted: false,
            updated_ms: now,
        }));
    }

    /// 逐字符串的精确墨迹分析：RecordCanvas 记下皮肤发出的每个 text() 调用，
    /// 按图集里**实际用到的字形**算墨迹框（非设计稿 1.35em 假设框），对照
    /// 编译期矩形（分隔线/图表槽/量条轨道）与卡片边缘，打印压线与边距。
    fn dump_ink_analysis(atlas: &GlyphAtlas, scale: f32, spec: &crate::skins::SkinSpec, runs: &[TextRunRec]) {
        use crate::design::overlaps;
        let table = compiled_card(spec.id, scale);
        let mut worst_top = f32::MAX;
        let mut worst_left = f32::MAX;
        let mut worst_right = f32::MAX;
        let mut worst_bottom = f32::MIN;
        let mut hits: Vec<String> = Vec::new();
        for (i, r) in runs.iter().enumerate() {
            let Some(f) = atlas.font(r.size, r.bold) else {
                continue;
            };
            let baseline = r.y + f.baseline;
            let (mut top, mut bottom, mut left, mut right) =
                (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
            let mut pen = r.x;
            for ch in r.s.chars() {
                match f.glyph(ch) {
                    Some(g) if g.w > 0 && g.h > 0 => {
                        let gx0 = pen + g.bx;
                        let gx1 = gx0 + g.w as f32;
                        let gy0 = baseline - g.by;
                        let gy1 = gy0 + g.h as f32;
                        top = top.min(gy0);
                        bottom = bottom.max(gy1);
                        left = left.min(gx0);
                        right = right.max(gx1);
                        pen += g.advance;
                    }
                    _ => pen += f.size * 0.5,
                }
            }
            if top > bottom {
                continue; // 空串/无墨迹
            }
            worst_top = worst_top.min(top);
            worst_bottom = worst_bottom.max(bottom);
            worst_left = worst_left.min(left);
            worst_right = worst_right.min(table.w - right);
            for (k, rc) in table.rects.iter().enumerate() {
                if overlaps(
                    (left, top, right - left, bottom - top),
                    (rc.x, rc.y, rc.w, rc.h),
                ) {
                    hits.push(format!(
                        "run{i} {:?} ink ({left:.1},{top:.1})..({right:.1},{bottom:.1}) × rect#{k} ({:.1},{:.1} {:.1}x{:.1})",
                        r.s, rc.x, rc.y, rc.w, rc.h
                    ));
                }
            }
        }
        println!(
            "{} {}x{}: ink margins top={:.1} left={:.1} right={:.1} bottom={:.1}",
            spec.id, table.w, table.h, worst_top, worst_left, worst_right, table.h - worst_bottom
        );
        for o in &hits {
            println!("  OVERLAP {o}");
        }
    }

    struct TextRunRec {
        x: f32,
        y: f32,
        s: String,
        size: f32,
        bold: bool,
    }

    /// 包一层 SoftwareCanvas，把 text() 调用记下来供墨迹分析。
    struct RecordCanvas<'a, 'b> {
        inner: &'a mut SoftwareCanvas<'b>,
        runs: &'a mut Vec<TextRunRec>,
    }

    impl Canvas for RecordCanvas<'_, '_> {
        fn fill_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgba: [u8; 4]) {
            self.inner.fill_rounded(x, y, w, h, r, rgba);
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
            self.inner.stroke_rounded(x, y, w, h, r, rgba, width);
        }
        fn text(&mut self, x: f32, y: f32, s: &str, size: f32, bold: bool, rgba: [u8; 4]) {
            self.runs.push(TextRunRec {
                x,
                y,
                s: s.to_string(),
                size,
                bold,
            });
            self.inner.text(x, y, s, size, bold, rgba);
        }
        fn text_width(&self, s: &str, size: f32, bold: bool) -> f32 {
            self.inner.text_width(s, size, bold)
        }
        fn scale(&self) -> f32 {
            self.inner.scale()
        }
        fn stroke_polyline(&mut self, pts: &[(f32, f32)], rgba: [u8; 4], width: f32) {
            self.inner.stroke_polyline(pts, rgba, width);
        }
        fn fill_area_gradient(
            &mut self,
            pts: &[(f32, f32)],
            bottom_y: f32,
            top: [u8; 4],
            bottom: [u8; 4],
        ) {
            self.inner.fill_area_gradient(pts, bottom_y, top, bottom);
        }
    }

    /// 编译期布局表（与运行时同一份静态数据）。
    fn compiled_card(id: &str, scale: f32) -> &'static crate::design::Card {
        let t = crate::precomp::tier(scale);
        match id {
            "fragment" => &crate::precomp::FRAGMENT[t],
            "sleep" => &crate::precomp::SLEEP[t],
            "weather" => &crate::precomp::WEATHER[t],
            "stock" => &crate::precomp::STOCK[t],
            "lyrics" => &crate::precomp::LYRICS[t],
            "clash" => &crate::precomp::CLASH[t],
            other => unreachable!("unknown skin id {other}"),
        }
    }

    /// 最小 PNG 编码器（RGBA8、zlib stored 块，不压缩——验收产物够用）。
    fn write_png(path: &std::path::Path, w: usize, h: usize, premul_bgra: &[u8]) {
        // 预乘 BGRA → 直通 RGBA
        let mut raw = Vec::with_capacity(h * (1 + w * 4));
        for y in 0..h {
            raw.push(0u8); // filter: none
            for x in 0..w {
                let i = (y * w + x) * 4;
                let a = premul_bgra[i + 3] as u32;
                let (r, g, b) = if a == 0 {
                    (0, 0, 0)
                } else {
                    (
                        (premul_bgra[i + 2] as u32 * 255 / a).min(255),
                        (premul_bgra[i + 1] as u32 * 255 / a).min(255),
                        (premul_bgra[i] as u32 * 255 / a).min(255),
                    )
                };
                raw.extend_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        png_chunk(&mut out, b"IHDR", &ihdr);
        // zlib 头 + stored deflate 块 + adler32
        let mut idat = vec![0x78u8, 0x01u8];
        let mut pos = 0usize;
        while pos < raw.len() {
            let n = (raw.len() - pos).min(65535);
            let last = pos + n >= raw.len();
            idat.push(if last { 1 } else { 0 });
            idat.extend_from_slice(&(n as u16).to_le_bytes());
            idat.extend_from_slice(&(!(n as u16)).to_le_bytes());
            idat.extend_from_slice(&raw[pos..pos + n]);
            pos += n;
        }
        idat.extend_from_slice(&adler32(&raw).to_be_bytes());
        png_chunk(&mut out, b"IDAT", &idat);
        png_chunk(&mut out, b"IEND", &[]);
        std::fs::write(path, &out).unwrap();
    }

    fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = Vec::with_capacity(4 + data.len());
        body.extend_from_slice(kind);
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c: u32 = 0xFFFF_FFFF;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &x in data {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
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
