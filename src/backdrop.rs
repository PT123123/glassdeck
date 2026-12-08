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
//! 管线：PrintWindow → 每 8×8 块做盒式平均（缩小 + 模糊一步完成）→ 缓存。
//! 合成时按卡片的屏幕矩形做双线性放大，源-over 到预乘 BGRA 内容**下层**：
//! 只有内容 alpha>0 的像素才吃壁纸底（圆角外的透明像素保持透明）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};

// PrintWindow 在 windows crate 0.62 里被归到 Win32_Storage_Xps 特性下；为省一个
// 大特性，这里直接声明 user32 导出（签名稳定：HWND, HDC, UINT -> BOOL）。
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

/// 缩小倍数（既是降采样也是模糊半径，8 ≈ 亚克力的毛玻璃感）。
const SCALE: usize = 8;
/// 壁纸缓存过期时间：桌面壁纸/分辨率变化最多滞后这么久。
const STALE: Duration = Duration::from_secs(30);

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
        return true;
    }
    false
}

/// 把壁纸模糊底图合成到 `pixels`（预乘 BGRA, w×h）的**下层**。
/// `screen` 是该像素缓冲左上角对应的物理屏幕坐标。
pub fn composite_under(pixels: &mut [u8], w: usize, h: usize, screen: (i32, i32)) {
    if !ENABLED.load(Ordering::Relaxed) {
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
    for y in 0..h {
        let fy = (screen.1 + y as i32 - wp.origin.1) as f32 / scale - 0.5;
        for x in 0..w {
            let i = (y * w + x) * 4;
            let a = pixels[i + 3] as u32;
            if a == 0 {
                continue; // 卡片形状之外：保持透明
            }
            let fx = (screen.0 + x as i32 - wp.origin.0) as f32 / scale - 0.5;
            let Some([b, g, r]) = wp.sample(fx, fy) else {
                continue;
            };
            let inv = 255 - a;
            pixels[i] = (pixels[i] as u32 + b as u32 * inv / 255).min(255) as u8;
            pixels[i + 1] = (pixels[i + 1] as u32 + g as u32 * inv / 255).min(255) as u8;
            pixels[i + 2] = (pixels[i + 2] as u32 + r as u32 * inv / 255).min(255) as u8;
        }
    }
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
    Wallpaper {
        origin,
        small,
        sw,
        sh,
        at: Instant::now(),
    }
}

/// 供调试：卡片窗口的屏幕坐标（截图/合成共用）。
pub fn window_screen_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc).ok()? };
    Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
}
