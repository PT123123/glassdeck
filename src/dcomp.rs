//! 亚克力模式的呈现后端：DirectComposition surface + DWM accent blur。
//!
//! 管线（无 D3D/D2D 设备，全 CPU 光栅）：
//! 1. `IDCompositionSurface::BeginDraw` → 拿到预乘 BGRA 内存；
//! 2. [`crate::software::SoftwareCanvas`] 就地绘制（皮肤同一份代码）；
//! 3. `EndDraw` + `Commit`，DWM 把 surface 以 per-pixel alpha 合成到窗口，
//!    窗口矩形背后是 accent 亚克力模糊（`platform::enable_acrylic`）。
//!
//! 相比默认的 layered 路径（GPU 光栅 + UpdateLayeredWindow），亚克力路径
//! 重绘全在 CPU——卡片尺寸小、重绘频率低（数据变化/跨天/拖动停），够用。
//! 属实验特性，需系统「透明效果」开启。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGISurface1, DXGI_MAPPED_RECT, DXGI_MAP_FLAGS};

use crate::canvas::Canvas;
use crate::glyph_atlas::GlyphAtlas;
use crate::software::SoftwareCanvas;
use crate::{platform, theme};

/// 一张亚克力卡片的呈现目标。
pub struct AcrylicCard {
    index: usize,
    hwnd: HWND,
    w: i32,
    h: i32,
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    surface: IDCompositionSurface,
}
unsafe impl Send for AcrylicCard {}

impl AcrylicCard {
    /// 窗口已由 platform 层以 `WS_EX_NOREDIRECTIONBITMAP` 创建；这里搭
    /// DirectComposition 管线并开启 accent 亚克力背景。
    pub fn new(hwnd: HWND, index: usize, w: i32, h: i32) -> Option<AcrylicCard> {
        unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice(None).ok()?;
            let target: IDCompositionTarget = device.CreateTargetForHwnd(hwnd, true).ok()?;
            let surface: IDCompositionSurface = device
                .CreateSurface(
                    w as u32,
                    h as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
                .ok()?;
            let visual = device.CreateVisual().ok()?;
            visual.SetContent(&surface).ok()?;
            target.SetRoot(&visual).ok()?;
            device.Commit().ok()?;
            // DWM accent 亚克力 + 原生圆角
            platform::enable_acrylic(hwnd, theme::CARD_BG);
            Some(AcrylicCard {
                index,
                hwnd,
                w,
                h,
                device,
                target,
                surface,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// 渲染一帧并提交。
    pub fn present(&self, atlas: &GlyphAtlas, draw: impl FnOnce(&mut dyn Canvas)) {
        unsafe {
            let rect = RECT {
                left: 0,
                top: 0,
                right: self.w,
                bottom: self.h,
            };
            let mut offset = windows::Win32::Foundation::POINT::default();
            // BeginDraw<T> 泛型返回更新的 surface（IDXGISurface1）
            let dxgi: IDXGISurface1 = match self.surface.BeginDraw(Some(&rect), &mut offset) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("dcomp: BeginDraw failed: {e:?}");
                    return;
                }
            };
            let mut mapped = DXGI_MAPPED_RECT::default();
            if dxgi.Map(&mut mapped, DXGI_MAP_FLAGS(0)).is_err() {
                let _ = self.surface.EndDraw();
                eprintln!("dcomp: Map failed");
                return;
            }
            let w = self.w as usize;
            let h = self.h as usize;
            let pitch = mapped.Pitch as usize;
            // DComp surface 内存按行独立 pitch；包装成连续行视图给 Canvas。
            // SoftwareCanvas 假定像素连续紧凑——pitch==w*4 时直用，否则逐行画。
            let data = std::slice::from_raw_parts_mut(mapped.pBits, pitch * h);
            let scale = platform::window_dpi(self.hwnd) as f32 / 96.0;
            if pitch == w * 4 {
                let mut canvas = SoftwareCanvas::new(data, w, h, atlas, scale);
                canvas.clear();
                draw(&mut canvas);
            } else {
                // 非连续 pitch：画到临时紧凑 buffer 再逐行拷回
                let mut tmp = vec![0u8; w * h * 4];
                let mut canvas = SoftwareCanvas::new(&mut tmp, w, h, atlas, scale);
                draw(&mut canvas);
                for y in 0..h {
                    let src = &tmp[y * w * 4..(y + 1) * w * 4];
                    let dst = &mut data[y * pitch..y * pitch + w * 4];
                    dst.copy_from_slice(src);
                }
            }
            let _ = dxgi.Unmap();
            let _ = self.surface.EndDraw();
            let _ = self.device.Commit();
        }
    }
}

impl Drop for AcrylicCard {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.Commit();
            drop(&self.target);
            drop(&self.surface);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}
