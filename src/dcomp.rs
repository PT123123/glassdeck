//! 亚克力模式的呈现后端：DirectComposition surface + DWM accent blur。
//!
//! 管线（CPU 光栅，surface 由共享 D3D11 设备承载）：
//! 1. `DCompositionCreateDevice` 传入**共享 D3D11 设备的 IDXGIDevice**——
//!    没有 DXGI 设备时 `CreateSurface` 会返回 E_ILLEGAL_METHOD_CALL；
//! 2. `IDCompositionSurface::BeginDraw`；
//! 3. [`crate::software::SoftwareCanvas`] 画到紧凑预乘 BGRA 缓冲；
//! 4. 用共享 D2D 上下文把缓冲 DrawBitmap 到 surface（DComp 表面不能 Map，
//!    也不能用 GDI——GDI 会清掉 alpha，表现为窗口在、内容全透明）；
//! 5. `EndDraw` + `Commit`，DWM 以 per-pixel alpha 合成，窗口背后是 accent
//!    亚克力模糊（`platform::enable_acrylic`）。
//!
//! 属实验特性，需系统「透明效果」开启。

use std::sync::OnceLock;

use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DeviceContext, ID2D1Factory1, ID2D1Image, D2D1_BITMAP_OPTIONS,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface, IDXGISurface1};

use crate::canvas::Canvas;
use crate::glyph_atlas::GlyphAtlas;
use crate::software::SoftwareCanvas;
use crate::{platform, theme};

// ================================================================ 共享 D3D11 设备

/// DComp surface 需要一个 DXGI 设备来承载；五张卡片共用一台即可。
struct SharedD3d {
    _device: ID3D11Device,
    dxgi: IDXGIDevice,
}
// D3D11 设备本身是线程安全的（未用 SINGLETHREADED 标志）。
unsafe impl Send for SharedD3d {}
unsafe impl Sync for SharedD3d {}

/// 上传 CPU 光栅结果用的 D2D 上下文（与 DComp 共用同一台 D3D11 设备）。
/// 走 D2D 而不是 GDI：DComp 表面按 DXGI 预乘 alpha 合成，GDI 会把 alpha
/// 字节清掉，表现为「窗口在、内容全透明」。
struct SharedD2d {
    _factory: ID2D1Factory1,
    _device: windows::Win32::Graphics::Direct2D::ID2D1Device,
    ctx: ID2D1DeviceContext,
}
unsafe impl Send for SharedD2d {}
unsafe impl Sync for SharedD2d {}

fn shared_d2d() -> Option<&'static SharedD2d> {
    static SHARED: OnceLock<Option<SharedD2d>> = OnceLock::new();
    SHARED
        .get_or_init(|| unsafe {
            let d3d = shared_d3d()?;
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let device = factory.CreateDevice(&d3d.dxgi).ok()?;
            let ctx = device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .ok()?;
            Some(SharedD2d {
                _factory: factory,
                _device: device,
                ctx,
            })
        })
        .as_ref()
}

fn shared_d3d() -> Option<&'static SharedD3d> {
    static SHARED: OnceLock<Option<SharedD3d>> = OnceLock::new();
    SHARED
        .get_or_init(|| unsafe {
            for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                let mut device: Option<ID3D11Device> = None;
                let mut ctx = None;
                let hr = D3D11CreateDevice(
                    None,
                    driver,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                );
                if hr.is_err() {
                    continue;
                }
                if let Some(device) = device {
                    if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
                        return Some(SharedD3d {
                            _device: device,
                            dxgi,
                        });
                    }
                }
            }
            eprintln!("dcomp: no D3D11 device available for composition");
            None
        })
        .as_ref()
}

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
            let shared = shared_d3d()?;
            let device: IDCompositionDevice = match DCompositionCreateDevice(Some(&shared.dxgi)) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("dcomp: DCompositionCreateDevice failed: {e:?}");
                    return None;
                }
            };
            let target: IDCompositionTarget = match device.CreateTargetForHwnd(hwnd, true) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("dcomp: CreateTargetForHwnd failed: {e:?}");
                    return None;
                }
            };
            let surface: IDCompositionSurface = match device.CreateSurface(
                w as u32,
                h as u32,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            ) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("dcomp: CreateSurface({w}×{h}) failed: {e:?}");
                    return None;
                }
            };
            let visual = match device.CreateVisual() {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("dcomp: CreateVisual failed: {e:?}");
                    return None;
                }
            };
            if let Err(e) = visual.SetContent(&surface) {
                eprintln!("dcomp: SetContent failed: {e:?}");
                return None;
            }
            if let Err(e) = target.SetRoot(&visual) {
                eprintln!("dcomp: SetRoot failed: {e:?}");
                return None;
            }
            if let Err(e) = device.Commit() {
                eprintln!("dcomp: initial Commit failed: {e:?}");
                return None;
            }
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
            let mut offset = POINT::default();
            let dxgi: IDXGISurface1 = match self.surface.BeginDraw(Some(&rect), &mut offset) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("dcomp: BeginDraw failed: {e:?}");
                    return;
                }
            };
            let w = self.w as usize;
            let h = self.h as usize;
            let scale = platform::window_dpi(self.hwnd) as f32 / 96.0;
            // 先画到紧凑的预乘 BGRA 缓冲（DComp 表面不是 staging 纹理，不能 Map）。
            let mut tmp = vec![0u8; w * h * 4];
            {
                let mut canvas = SoftwareCanvas::new(&mut tmp, w, h, atlas, scale);
                canvas.clear();
                draw(&mut canvas);
            }
            let Some(d2d) = shared_d2d() else {
                let _ = self.surface.EndDraw();
                return;
            };
            let pixel_format = D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            };
            let src_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: pixel_format,
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS(0),
                ..Default::default()
            };
            let src = match d2d.ctx.CreateBitmap(
                D2D_SIZE_U {
                    width: self.w as u32,
                    height: self.h as u32,
                },
                Some(tmp.as_ptr() as *const core::ffi::c_void),
                (w * 4) as u32,
                &src_props,
            ) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("dcomp: CreateBitmap failed: {e:?}");
                    let _ = self.surface.EndDraw();
                    return;
                }
            };
            let base: IDXGISurface = match dxgi.cast() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("dcomp: cast IDXGISurface failed: {e:?}");
                    let _ = self.surface.EndDraw();
                    return;
                }
            };
            let target_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: pixel_format,
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target = match d2d
                .ctx
                .CreateBitmapFromDxgiSurface(&base, Some(&target_props))
            {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("dcomp: CreateBitmapFromDxgiSurface failed: {e:?}");
                    let _ = self.surface.EndDraw();
                    return;
                }
            };
            let Ok(target_img) = target.cast::<ID2D1Image>() else {
                let _ = self.surface.EndDraw();
                return;
            };
            d2d.ctx.SetTarget(Some(&target_img));
            d2d.ctx.BeginDraw();
            d2d.ctx.Clear(None); // 全透明底，保留逐像素 alpha
            let dst = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: self.w as f32,
                bottom: self.h as f32,
            };
            let _ = d2d.ctx.DrawBitmap(
                &src,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            let _ = d2d.ctx.EndDraw(None, None);
            d2d.ctx.SetTarget(None);
            drop(target_img);
            drop(target);
            drop(src);
            let _ = self.surface.EndDraw();
            let _ = self.device.Commit();
        }
    }
}

impl Drop for AcrylicCard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}
