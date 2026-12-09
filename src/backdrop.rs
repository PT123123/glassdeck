//! 真模糊底图：抓取桌面壁纸（Progman）→ 缩小模糊 → 按卡片位置合成到内容下层。
//!
//! 背景：这台机器的（远程/虚拟显示）会话里 DWM 的系统背板
//! （`DWMWA_SYSTEMBACKDROP_TYPE`）虽然返回成功，但实际不绘制任何材质，
//! 窗口只剩纯色。于是改为**自己把卡片背后的桌面模糊掉**——卡片位于桌面层，
//! 背后就是壁纸，视觉与亚克力玻璃一致，且在所有显示器/远程会话都有效。
//!
//! 为什么抓 Progman 而不是屏幕：屏幕 BitBlt 会把自己的卡片也抓进去（反馈糊）；
//! Progman 只是桌面窗口，`PrintWindow(PW_RENDERFULLCONTENT)` 能拿到完整
//! 多屏壁纸（本机实测 6960×2169 全壁纸），且不含任何顶层窗口。
//!
//! 管线：PrintWindow → 每 8×8 块做盒式平均（缩小）→ 小图空间两遍可分离盒式
//! 模糊（≈ 高斯，物理 σ ≈ 22px）→ 缓存。
//! 合成时按卡片的屏幕矩形做双线性放大，写入预乘 BGRA 内容的**下层**，
//! 并把该区域的不透明度抬到 `GLASS_OPACITY`——否则背后桌面仍以原清晰度
//! 透出，观感就是「全透明」而不是毛玻璃。
//!
//! 坐标系：glassdeck.exe 的 manifest 声明 **PerMonitorV2**（见 build.rs），
//! 进程内所有窗口坐标/壁纸截图/合成缓冲都是**物理像素**，此处映射是恒等
//! （`step=1`）。per-monitor 换算代码仍保留：manifest 失效（例如换构建
//! 方式丢了前面那段 `set_manifest`）时进程退化为 DPI 非感知，窗口坐标被
//! 虚拟化、PrintWindow 也只给半分辨率位图，亚克力取样会整体错位——届时
//! `EnumDisplayMonitors`（虚拟矩形）+ `EnumDisplaySettings`（物理分辨率）
//! 能把逻辑坐标尽量换算回来，但**根治办法是把 manifest 补回去**。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    EnumDisplaySettingsW, GetMonitorInfoW, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DEVMODEW, DIB_RGB_COLORS, ENUM_CURRENT_SETTINGS, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
    MONITORINFOEXW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};

// PrintWindow 在 windows crate 0.62 里被归到 Win32_Storage_Xps 特性下；为省一个
// 大特性，这里直接声明 user32 导出（签名稳定：HWND, HDC, UINT -> BOOL）。
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

/// 缩小倍数（降采样分辨率）：每个小图像素覆盖 SCALE×SCALE 物理像素。
/// 降采样本身只贡献一个 8px 盒式的轻度柔化，真正的毛玻璃模糊见
/// `BLUR_RADIUS` / `BLUR_PASSES`。
const SCALE: usize = 8;
/// 小图空间的盒式模糊半径（以 SCALE 为单位）。两遍可分离盒式 ≈ 高斯：
/// 物理 σ ≈ SCALE × R / √3 × √2 ≈ 22px（原先只靠 8px 盒式，观感偏清晰）。
const BLUR_RADIUS: usize = 3;
/// 盒式模糊的遍数（两遍近似高斯；一遍是方盒状，边缘发硬）。
const BLUR_PASSES: usize = 2;
/// 壁纸缓存兜底过期时间。壁纸/分辨率变化由系统广播驱动（见 platform 的
/// WM_SETTINGCHANGE/WM_DISPLAYCHANGE → 立即重抓），这里只是兜底；拉长到
/// 10 分钟避免周期性重抓 15MP 桌面（每次几百毫秒会破坏闲置 CPU=0）。
const STALE: Duration = Duration::from_secs(600);

struct Wallpaper {
    /// 虚拟屏原点（物理像素）。截图的 (0,0) 对应这个屏幕坐标。
    origin: (i32, i32),
    /// 缩小后的 BGRA（A 恒为 255，GDI 截图不填 alpha）。
    small: Vec<u8>,
    sw: usize,
    sh: usize,
    at: Instant,
}

static WALLPAPER: Mutex<Option<Wallpaper>> = Mutex::new(None);

/// 壁纸缓存代数：每次重新截图 +1。渲染层用它判断「按卡缓存的模糊底图
/// 是否还有效」（位置/大小不变且壁纸没换 = 可以整体复用）。
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 当前壁纸代数（缓存失效判定用）。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// 是否启用壁纸模糊（= 亚克力模式）。引擎启动/切换背景时设置。
static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if on {
        refresh(false);
    }
}

/// 刷新壁纸底图（`force=false` 时只在过期后重新抓）。返回是否真的刷新了。
pub fn refresh(force: bool) -> bool {
    let mut guard = WALLPAPER.lock().unwrap();
    if !force {
        if let Some(wp) = guard.as_ref() {
            if wp.at.elapsed() < STALE {
                return false;
            }
        }
    }
    if let Some(wp) = capture() {
        *guard = Some(wp);
        GENERATION.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    false
}

/// 亚克力底板的最终不透明度：足够盖住背后桌面的清晰细节，只留一点透光，
/// 与系统亚克力的「毛玻璃」观感对齐。
const GLASS_OPACITY: f32 = 0.86;

/// 在 `pixels`（预乘 BGRA, w×h）的卡片形状内铺一层模糊壁纸，作为**底层**。
/// `screen` 是该像素缓冲左上角对应的屏幕坐标；`radius` 是卡片圆角（物理像素）；
/// `on` 是**这张卡**是否启用亚克力（每卡可独立配置，见 `persist::card_backdrop`）。
///
/// 注意这不是「给透明卡片加一点淡色」：那样子像素 alpha 不变，背后的桌面
/// 仍然清晰透出，观感就是全透明。这里按 `GLASS_OPACITY` 提升每个像素的
/// alpha（内容越透明提升越多），真正把背景换成模糊壁纸。
pub fn composite_under(
    pixels: &mut [u8],
    w: usize,
    h: usize,
    screen: (i32, i32),
    radius: f32,
    on: bool,
) {
    if !on || !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let guard = WALLPAPER.lock().unwrap();
    let Some(wp) = guard.as_ref() else {
        return;
    };
    if pixels.len() < w * h * 4 {
        return;
    }
    let scale = SCALE as f32;
    let (fw, fh) = (w as f32, h as f32);
    let radius = radius.max(0.0).min(fw.min(fh) * 0.5);
    // 逻辑坐标 → 物理坐标（多屏不同缩放时逐显示器换算）。
    let scales = monitor_scales();
    let (p0, step) = physical_origin(&scales, screen.0, screen.1)
        .unwrap_or(((screen.0 as f32, screen.1 as f32), (1.0, 1.0)));
    for y in 0..h {
        let phys_y = p0.1 + (y as f32 + 0.5) * step.1;
        let fy = (phys_y - wp.origin.1 as f32) / scale - 0.5;
        for x in 0..w {
            // 圆角形状覆盖率（1px 抗锯齿）；形状外保持完全透明。
            let cov = rounded_coverage(x as f32 + 0.5, y as f32 + 0.5, fw, fh, radius);
            if cov <= 0.0 {
                continue;
            }
            let phys_x = p0.0 + (x as f32 + 0.5) * step.0;
            let fx = (phys_x - wp.origin.0 as f32) / scale - 0.5;
            let Some([b, g, r]) = wp.sample(fx, fy) else {
                continue;
            };
            let i = (y * w + x) * 4;
            let a = pixels[i + 3] as f32 / 255.0;
            let k = GLASS_OPACITY * cov * (1.0 - a);
            pixels[i] = (pixels[i] as f32 + b as f32 * k).min(255.0) as u8;
            pixels[i + 1] = (pixels[i + 1] as f32 + g as f32 * k).min(255.0) as u8;
            pixels[i + 2] = (pixels[i + 2] as f32 + r as f32 * k).min(255.0) as u8;
            pixels[i + 3] = ((a + k).min(1.0) * 255.0).round() as u8;
        }
    }
}

/// 把一张**预乘 BGRA 的模糊壁纸层**垫到内容之下（source-over 的
/// under 合成）：`out = content + layer × (1 − content_alpha)`。
///
/// 与 [`composite_under`] 的逐像素公式等价：在零内容上生成的层
/// `layer = backdrop × GLASS_OPACITY × cov`、`layer_alpha` 同值，先缓存
/// 下来反复使用，避免每帧对整卡几万像素重新做双线性采样（2× DPI 下
/// 单卡约 40–60ms，拖动会明显卡顿）。
pub fn blend_under(pixels: &mut [u8], layer: &[u8]) {
    let n = pixels.len().min(layer.len());
    if n < 4 {
        return;
    }
    for i in (0..n).step_by(4) {
        let a = pixels[i + 3] as u32;
        if a == 255 {
            continue; // 内容完全不透明：底图看不见
        }
        let inv = 255 - a;
        pixels[i] = (pixels[i] as u32 + layer[i] as u32 * inv / 255).min(255) as u8;
        pixels[i + 1] = (pixels[i + 1] as u32 + layer[i + 1] as u32 * inv / 255).min(255) as u8;
        pixels[i + 2] = (pixels[i + 2] as u32 + layer[i + 2] as u32 * inv / 255).min(255) as u8;
        pixels[i + 3] = (a + layer[i + 3] as u32 * inv / 255).min(255) as u8;
    }
}

/// 一台显示器的「矩形 ↔ 物理分辨率」对照。
/// 丢了），`EnumDisplayMonitors` 返回虚拟矩形而 `EnumDisplaySettings`
/// 仍是物理分辨率，两者之差用于把逻辑坐标换算回物理空间。
struct MonitorScale {
    logical: (i32, i32, i32, i32),
    physical: (i32, i32, i32, i32),
}

unsafe extern "system" fn collect_monitor(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
        list.push(hmon);
    }
    BOOL::from(true)
}

fn monitor_scales() -> Vec<MonitorScale> {
    use windows::core::PCWSTR;
    let mut out = Vec::new();
    unsafe {
        let mut handles: Vec<HMONITOR> = Vec::new();
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut handles as *mut _ as isize),
        );
        for h in handles {
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
                continue;
            }
            let mut dm = DEVMODEW::default();
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if !EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm)
                .as_bool()
            {
                continue;
            }
            out.push(MonitorScale {
                logical: (
                    mi.monitorInfo.rcMonitor.left,
                    mi.monitorInfo.rcMonitor.top,
                    (mi.monitorInfo.rcMonitor.right - mi.monitorInfo.rcMonitor.left).max(1),
                    (mi.monitorInfo.rcMonitor.bottom - mi.monitorInfo.rcMonitor.top).max(1),
                ),
                physical: (
                    dm.Anonymous1.Anonymous2.dmPosition.x,
                    dm.Anonymous1.Anonymous2.dmPosition.y,
                    dm.dmPelsWidth.max(1) as i32,
                    dm.dmPelsHeight.max(1) as i32,
                ),
            });
        }
    }
    out
}

/// 把逻辑坐标换算成物理坐标，并返回该显示器的缩放步长。
fn physical_origin(scales: &[MonitorScale], x: i32, y: i32) -> Option<((f32, f32), (f32, f32))> {
    for m in scales {
        let (lx, ly, lw, lh) = m.logical;
        if x >= lx && x < lx + lw && y >= ly && y < ly + lh {
            let sx = m.physical.2 as f32 / lw as f32;
            let sy = m.physical.3 as f32 / lh as f32;
            return Some((
                (
                    m.physical.0 as f32 + (x - lx) as f32 * sx,
                    m.physical.1 as f32 + (y - ly) as f32 * sy,
                ),
                (sx, sy),
            ));
        }
    }
    None
}

/// 圆角矩形覆盖率（sdRoundedBox：形状内为负距离）。
fn rounded_coverage(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let qx = (x - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (y - h * 0.5).abs() - (h * 0.5 - r);
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

impl Wallpaper {
    /// 双线性采样缩小图（坐标为缩小图空间的浮点坐标）。
    fn sample(&self, fx: f32, fy: f32) -> Option<[u8; 3]> {
        if fx < -1.0 || fy < -1.0 {
            return None;
        }
        let x0 = fx.floor();
        let y0 = fy.floor();
        let tx = fx - x0;
        let ty = fy - y0;
        let (x0, y0) = (x0 as isize, y0 as isize);
        let mut rgb = [0u32; 3];
        for (dx, dy, wgt) in [
            (0, 0, (1.0 - tx) * (1.0 - ty)),
            (1, 0, tx * (1.0 - ty)),
            (0, 1, (1.0 - tx) * ty),
            (1, 1, tx * ty),
        ] {
            let x = x0 + dx;
            let y = y0 + dy;
            if x < 0 || y < 0 || x >= self.sw as isize || y >= self.sh as isize {
                continue;
            }
            let i = (y as usize * self.sw + x as usize) * 4;
            let wgt = (wgt * 256.0) as u32;
            rgb[0] += self.small[i] as u32 * wgt;
            rgb[1] += self.small[i + 1] as u32 * wgt;
            rgb[2] += self.small[i + 2] as u32 * wgt;
        }
        Some([
            (rgb[0] / 256) as u8,
            (rgb[1] / 256) as u8,
            (rgb[2] / 256) as u8,
        ])
    }
}

/// 抓桌面壁纸并缩小模糊。失败返回 None（保留旧缓存/不加底图）。
fn capture() -> Option<Wallpaper> {
    unsafe {
        let progman = match FindWindowW(windows::core::w!("Progman"), windows::core::PCWSTR::null())
        {
            Ok(h) if !h.is_invalid() => h,
            _ => {
                eprintln!("backdrop: Progman not found");
                return None;
            }
        };
        let mut rc = RECT::default();
        GetWindowRect(progman, &mut rc).ok()?;
        let (w, h) = ((rc.right - rc.left) as usize, (rc.bottom - rc.top) as usize);
        if w == 0 || h == 0 || w > 20000 || h > 20000 {
            return None;
        }

        let dc = CreateCompatibleDC(None);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, HGDIOBJ(dib.0));

        // PW_RENDERFULLCONTENT = 2：让 Progman 走完整渲染（含壁纸）。
        let mut wp = None;
        if PrintWindow(progman, dc, 2) != 0 && !bits.is_null() {
            let src = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
            wp = Some(downscale(src, w, h, (rc.left, rc.top)));
        } else {
            eprintln!("backdrop: PrintWindow(Progman) failed");
        }

        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(dc);
        wp
    }
}

/// 8×8 盒式平均：一次完成降采样 + 模糊。GDI 截图 alpha 不可信，统一写 255。
fn downscale(src: &[u8], w: usize, h: usize, origin: (i32, i32)) -> Wallpaper {
    let sw = w.div_ceil(SCALE);
    let sh = h.div_ceil(SCALE);
    let mut small = vec![0u8; sw * sh * 4];
    for sy in 0..sh {
        for sx in 0..sw {
            let mut sum = [0u32; 3];
            let mut n = 0u32;
            for dy in 0..SCALE {
                let y = sy * SCALE + dy;
                if y >= h {
                    break;
                }
                for dx in 0..SCALE {
                    let x = sx * SCALE + dx;
                    if x >= w {
                        break;
                    }
                    let i = (y * w + x) * 4;
                    sum[0] += src[i] as u32;
                    sum[1] += src[i + 1] as u32;
                    sum[2] += src[i + 2] as u32;
                    n += 1;
                }
            }
            let o = (sy * sw + sx) * 4;
            if n > 0 {
                small[o] = (sum[0] / n) as u8;
                small[o + 1] = (sum[1] / n) as u8;
                small[o + 2] = (sum[2] / n) as u8;
            }
            small[o + 3] = 255;
        }
    }
    for _ in 0..BLUR_PASSES {
        box_blur(&mut small, sw, sh, BLUR_RADIUS);
    }
    Wallpaper {
        origin,
        small,
        sw,
        sh,
        at: Instant::now(),
    }
}

/// 可分离盒式模糊（小图空间，边界 clamp）。每遍 = 水平 + 垂直两次一维卷积；
/// 两遍近似高斯，模糊半径以「小图像素」为单位（1 小图像素 = SCALE 物理像素）。
fn box_blur(buf: &mut [u8], sw: usize, sh: usize, r: usize) {
    if r == 0 || sw == 0 || sh == 0 {
        return;
    }
    let win = 2 * r + 1;
    let win_u = win as u32;
    let mut tmp = vec![0u8; buf.len()];
    // 水平：buf → tmp
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = [0u32; 3];
            for dx in 0..win {
                let sx = (x + dx).saturating_sub(r).min(sw - 1);
                let i = (y * sw + sx) * 4;
                sum[0] += buf[i] as u32;
                sum[1] += buf[i + 1] as u32;
                sum[2] += buf[i + 2] as u32;
            }
            let o = (y * sw + x) * 4;
            tmp[o] = (sum[0] / win_u) as u8;
            tmp[o + 1] = (sum[1] / win_u) as u8;
            tmp[o + 2] = (sum[2] / win_u) as u8;
            tmp[o + 3] = 255;
        }
    }
    // 垂直：tmp → buf
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = [0u32; 3];
            for dy in 0..win {
                let sy = (y + dy).saturating_sub(r).min(sh - 1);
                let i = (sy * sw + x) * 4;
                sum[0] += tmp[i] as u32;
                sum[1] += tmp[i + 1] as u32;
                sum[2] += tmp[i + 2] as u32;
            }
            let o = (y * sw + x) * 4;
            buf[o] = (sum[0] / win_u) as u8;
            buf[o + 1] = (sum[1] / win_u) as u8;
            buf[o + 2] = (sum[2] / win_u) as u8;
            buf[o + 3] = 255;
        }
    }
}

/// 供调试：卡片窗口的屏幕坐标（截图/合成共用）。
pub fn window_screen_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc).ok()? };
    Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 盒式模糊应把脉冲均摊到半径窗口内，且总能量守恒（边界 clamp）。
    #[test]
    fn box_blur_spreads_impulse() {
        let (sw, sh) = (9usize, 1usize);
        let mut buf = vec![0u8; sw * sh * 4];
        buf[4 * 4] = 255; // x=4 的 B 通道
        box_blur(&mut buf, sw, sh, 2);
        for x in 2..=6 {
            assert_ne!(buf[x * 4], 0, "x={x} 未被模糊扩散");
        }
        assert_eq!(buf[0], 0, "窗口外不应扩散（clamp 不越界回绕）");
        assert_eq!(buf[7 * 4], 0, "窗口外不应扩散");
        let sum: u32 = (0..sw).map(|x| buf[x * 4] as u32).sum();
        assert!((sum as i32 - 255).abs() <= 5, "能量不守恒: {sum}");
    }

    /// 两遍盒式后仍保持每行 alpha=255（截图缓冲的 alpha 约定）。
    #[test]
    fn box_blur_keeps_alpha_opaque() {
        let (sw, sh) = (4usize, 3usize);
        let mut buf = vec![0u8; sw * sh * 4];
        for i in 0..sw * sh {
            buf[i * 4 + 3] = 255;
        }
        box_blur(&mut buf, sw, sh, 3);
        box_blur(&mut buf, sw, sh, 3);
        assert!(buf.chunks(4).all(|p| p[3] == 255));
    }
}
