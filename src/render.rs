//! 渲染后端：D3D11 + D2D GPU 光栅 → staging 读回 → DIB → 分层窗口呈现。
//!
//! 本模块实现 [`super::canvas::Canvas`] 契约（[`FrameD2D`]），皮肤层通过它
//! 画图，完全不知道背后是 GPU 还是分层窗口。窗口的创建/销毁/移动属于
//! [`super::platform`]；本模块只持有每张卡片的渲染目标（纹理 + DIB）。
//!
//! 文字不走运行时 DirectWrite：D2D 只画背景/条形等图形，字形由
//! [`crate::glyph_atlas`] 的构建期预栅格化图集在 CPU 阶段合成进 DIB
//! （省掉 dwrite.dll + 字体映射的 ~60MB 私有内存，质量与原生一致）。
//!
//! 注：D2D 普通纹理目标不能显式设 PREMULTIPLIED alpha（E_INVALIDARG），
//! 传 properties=None 时 D2D 仍正确写入预乘 alpha（实测角=0、体=96/255）。

use std::cell::RefCell;

use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory, ID2D1Factory1,
    ID2D1GradientStopCollection, ID2D1Image, ID2D1PathGeometry, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BRUSH_PROPERTIES, D2D1_BUFFER_PRECISION_8BPC_UNORM,
    D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT, D2D1_COLOR_SPACE_SRGB,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows_numerics::{Matrix3x2, Vector2};

use super::canvas::Canvas;
use super::platform;
use crate::glyph_atlas::GlyphAtlas;

// ================================================================ GPU 设备

pub struct Gpu {
    d3d_device: ID3D11Device,
    d3d_ctx: ID3D11DeviceContext,
    d2d_ctx: ID2D1DeviceContext,
    _factory: ID2D1Factory1,
    screen_dc: HDC,
    /// 构建期预栅格化字形图集。运行时不加载 dwrite.dll / 字体文件，
    /// 这是私有内存从 ~106MB 降到 ~30MB 的关键。
    atlas: GlyphAtlas,
}

impl Gpu {
    pub fn new() -> Option<Gpu> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .ok()?;
            let d3d_device = device?;
            let d3d_ctx = ctx?;
            let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice = d3d_device.cast().ok()?;

            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let d2d_device = factory.CreateDevice(&dxgi).ok()?;
            let d2d_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .ok()?;
            d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            // D2D 上下文按 96 设一次基准；每帧在 Card::present 里按该卡
            // 所在显示器的真实 DPI 重设（混合缩放屏两张卡比例可不相同）。
            d2d_ctx.SetDpi(96.0, 96.0);
            let atlas = GlyphAtlas::load()?;

            Some(Gpu {
                d3d_device,
                d3d_ctx,
                d2d_ctx,
                _factory: factory,
                screen_dc: GetDC(None),
                atlas,
            })
        }
    }
}

// ================================================================ 卡片渲染目标

/// 一张卡片的渲染目标集合：GPU 纹理（D2D 目标）+ staging 读回 + 分层 DIB。
pub struct Card {
    /// 对应的皮肤注册表索引（`SKINS[index]`），引擎调度绘制用。
    index: usize,
    hwnd: HWND,
    w: i32,
    h: i32,
    tex: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    d2d_bitmap: ID2D1Bitmap1,
    dib: HBITMAP,
    mem_dc: HDC,
    old_bmp: HGDIOBJ,
    dib_bits: *mut u8,
}
unsafe impl Send for Card {}

impl Card {
    /// 窗口已由 platform 层创建；这里只搭渲染管线。
    pub fn new(gpu: &Gpu, index: usize, hwnd: HWND, w: i32, h: i32) -> Option<Card> {
        unsafe {
            // GPU 渲染目标纹理（RGBA，D2D 目标）+ 读回 staging
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            if let Err(e) = gpu.d3d_device.CreateTexture2D(&desc, None, Some(&mut tex)) {
                eprintln!("render: texture create failed: {e:?}");
                return None;
            }
            let Some(tex) = tex else {
                eprintln!("render: texture null");
                return None;
            };
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            if let Err(e) = gpu
                .d3d_device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            {
                eprintln!("render: staging create failed: {e:?}");
                return None;
            }
            let Some(staging) = staging else {
                eprintln!("render: staging null");
                return None;
            };

            let surface: IDXGISurface = match tex.cast() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("render: surface cast failed: {e:?}");
                    return None;
                }
            };
            // D2D 普通纹理目标不能显式设 PREMULTIPLIED（E_INVALIDARG），
            // properties=None 时 alpha 仍正确（实测：圆角=0、卡体=96）。
            let d2d_bitmap = match gpu.d2d_ctx.CreateBitmapFromDxgiSurface(&surface, None) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("render: d2d bitmap failed: {e:?}");
                    return None;
                }
            };

            // 分层窗口呈现用的 DIB（BGRA 预乘）
            let mem_dc = CreateCompatibleDC(Some(gpu.screen_dc));
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(Some(mem_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("render: DIB create failed: {e:?}");
                    return None;
                }
            };
            if bits.is_null() {
                eprintln!("render: DIB bits null");
                return None;
            }
            let old_bmp = SelectObject(mem_dc, HGDIOBJ(dib.0));

            Some(Card {
                index,
                hwnd,
                w,
                h,
                tex,
                staging,
                d2d_bitmap,
                dib,
                mem_dc,
                old_bmp,
                dib_bits: bits as *mut u8,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 对应的皮肤注册表索引。
    pub fn index(&self) -> usize {
        self.index
    }

    /// 渲染一帧：D2D 画到 GPU 纹理 → 拷 staging 读回 → 写入 DIB →
    /// UpdateLayeredWindow 呈现（预乘 alpha）。`draw` 收到 [`Canvas`] 契约。
    pub fn present(&self, gpu: &Gpu, draw: impl FnOnce(&mut dyn Canvas)) {
        unsafe {
            // 绘制坐标按「96dpi 逻辑」设计；按本卡窗口的真实 DPI 映射到
            // 物理像素（同一 D2D 上下文服务两张卡，各自可能不同缩放）。
            let dpi = platform::window_dpi(self.hwnd) as f32;
            gpu.d2d_ctx.SetDpi(dpi, dpi);
            let Ok(img) = self.d2d_bitmap.cast::<ID2D1Image>() else {
                return;
            };
            gpu.d2d_ctx.SetTarget(Some(&img));
            gpu.d2d_ctx.BeginDraw();
            gpu.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            // 文字先入队：D2D 只画背景/条形等图形，字形在 DIB 里用预栅格化
            // 图集合成（见下方 blit），全程不碰 DirectWrite。
            let texts = RefCell::new(Vec::new());
            {
                let mut frame = FrameD2D {
                    ctx: &gpu.d2d_ctx,
                    texts: &texts,
                    atlas: &gpu.atlas,
                    scale: dpi / 96.0,
                };
                draw(&mut frame);
            }
            let _ = gpu.d2d_ctx.EndDraw(None, None);
            gpu.d2d_ctx.SetTarget(None);

            // 读回：纹理 → staging → CPU
            gpu.d3d_ctx.CopyResource(&self.staging, &self.tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if gpu
                .d3d_ctx
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .is_ok()
            {
                self.copy_rows(mapped.pData, mapped.RowPitch as usize);
                gpu.d3d_ctx.Unmap(&self.staging, 0);
            }

            // CPU 字形合成：按本卡 DPI 把 96dpi 逻辑坐标换算成物理像素，
            // source-over 混合进预乘 BGRA 的 DIB（UpdateLayeredWindow 直接读它）。
            let pixels = std::slice::from_raw_parts_mut(
                self.dib_bits,
                self.w as usize * self.h as usize * 4,
            );
            let scale = dpi / 96.0;
            // 亚克力底图：在卡片的圆角形状内铺一层高不透明度的模糊壁纸，
            // 桌面细节被盖住，只留下「背景被模糊」的观感；内容随后叠在上面
            // （文字 blit 在下面循环里，D2D 图形已在 DIB 里）。
            if let Some((sx, sy, _, _)) = crate::backdrop::window_screen_rect(self.hwnd) {
                crate::backdrop::composite_under(
                    pixels,
                    self.w as usize,
                    self.h as usize,
                    (sx, sy),
                    crate::theme::CARD_RADIUS * scale,
                );
            }
            for t in texts.into_inner() {
                gpu.atlas.blit(
                    pixels,
                    self.w as usize,
                    self.h as usize,
                    t.x,
                    t.y,
                    &t.s,
                    t.size,
                    t.bold,
                    t.rgba,
                    scale,
                );
            }

            // 分层窗口呈现（位置已由创建/拖动管理）
            platform::present_layered(self.hwnd, self.mem_dc, gpu.screen_dc, self.w, self.h);
        }
    }

    /// 把 staging 平面拷进 DIB。GPU 纹理是 RGBA，分层 DIB 要 BGRA：换 R/B。
    unsafe fn copy_rows(&self, data: *mut core::ffi::c_void, pitch: usize) {
        if data.is_null() {
            return;
        }
        let src = data as *const u8;
        let dst = self.dib_bits;
        for y in 0..self.h as usize {
            for x in 0..self.w as usize {
                let si = y * pitch + x * 4;
                let di = y * (self.w as usize) * 4 + x * 4;
                unsafe {
                    *dst.add(di) = *src.add(si + 2); // B
                    *dst.add(di + 1) = *src.add(si + 1); // G
                    *dst.add(di + 2) = *src.add(si); // R
                    *dst.add(di + 3) = *src.add(si + 3); // A
                }
            }
        }
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_bmp);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.mem_dc);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}

// ================================================================ FrameD2D：Canvas 契约的 GPU 实现

/// 一帧内延后合成的文字。D2D 只画背景几何，字形在 DIB 里用图集贴。
struct QueuedText {
    x: f32,
    y: f32,
    s: String,
    size: f32,
    bold: bool,
    rgba: [u8; 4],
}

/// D2D 绘制后端（借用共享设备上下文），实现 [`Canvas`] 契约。
pub struct FrameD2D<'a> {
    ctx: &'a ID2D1DeviceContext,
    texts: &'a RefCell<Vec<QueuedText>>,
    atlas: &'a GlyphAtlas,
    scale: f32,
}

impl Canvas for FrameD2D<'_> {
    fn fill_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgba: [u8; 4]) {
        let Some(brush) = self.brush(rgba) else {
            return;
        };
        unsafe {
            self.ctx.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
            );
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
        let Some(brush) = self.brush(rgba) else {
            return;
        };
        unsafe {
            self.ctx.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
                width,
                None,
            );
        }
    }

    fn text(&mut self, x: f32, y: f32, s: &str, size: f32, bold: bool, rgba: [u8; 4]) {
        self.texts.borrow_mut().push(QueuedText {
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
        if pts.len() < 2 {
            return;
        }
        let Some(brush) = self.brush(rgba) else {
            return;
        };
        unsafe {
            let Some(geo) = open_path_geometry(self.ctx, pts, false) else {
                return;
            };
            let _ = self.ctx.DrawGeometry(&geo, &brush, width, None);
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
        unsafe {
            // 面积多边形：曲线 + 右下角 + 左下角闭合。
            let mut poly: Vec<(f32, f32)> = pts.to_vec();
            poly.push((pts.last().unwrap().0, bottom_y));
            poly.push((pts.first().unwrap().0, bottom_y));
            let Some(geo) = open_path_geometry(self.ctx, &poly, true) else {
                return;
            };
            // 渐变纵向贯穿填充区：顶部 y = 折线最低点，底部 y = bottom_y。
            let y_min = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: color_f(top),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: color_f(bottom),
                },
            ];
            let Ok(collection) = self.ctx.CreateGradientStopCollection(
                &stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT,
            ) else {
                return;
            };
            let Ok(base) = collection.cast::<ID2D1GradientStopCollection>() else {
                return;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: 0.0, Y: y_min },
                endPoint: Vector2 {
                    X: 0.0,
                    Y: bottom_y,
                },
            };
            let brush_props = D2D1_BRUSH_PROPERTIES {
                opacity: 1.0,
                transform: matrix_identity(),
            };
            let Ok(brush) = self
                .ctx
                .CreateLinearGradientBrush(&props, Some(&brush_props), &base)
            else {
                return;
            };
            let _ = self.ctx.FillGeometry(&geo, &brush, None);
        }
    }
}

/// 用共享 factory 构建路径几何。`closed=true` 时首尾闭合（面积填充）。
unsafe fn open_path_geometry(
    ctx: &ID2D1DeviceContext,
    pts: &[(f32, f32)],
    closed: bool,
) -> Option<ID2D1PathGeometry> {
    let factory: ID2D1Factory = ctx.GetFactory().ok()?;
    let geo = factory.CreatePathGeometry().ok()?;
    let sink = geo.Open().ok()?;
    let figure_end = if closed {
        D2D1_FIGURE_END_CLOSED
    } else {
        D2D1_FIGURE_END_OPEN
    };
    sink.BeginFigure(
        Vector2 {
            X: pts[0].0,
            Y: pts[0].1,
        },
        if closed {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        },
    );
    sink.AddLines(
        &pts[1..]
            .iter()
            .map(|p| Vector2 { X: p.0, Y: p.1 })
            .collect::<Vec<_>>(),
    );
    sink.EndFigure(figure_end);
    sink.Close().ok()?;
    Some(geo)
}

fn color_f(rgba: [u8; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: rgba[0] as f32 / 255.0,
        g: rgba[1] as f32 / 255.0,
        b: rgba[2] as f32 / 255.0,
        a: rgba[3] as f32 / 255.0,
    }
}

fn matrix_identity() -> Matrix3x2 {
    Matrix3x2::identity()
}

impl FrameD2D<'_> {
    fn brush(&self, rgba: [u8; 4]) -> Option<ID2D1SolidColorBrush> {
        unsafe {
            self.ctx
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: rgba[0] as f32 / 255.0,
                        g: rgba[1] as f32 / 255.0,
                        b: rgba[2] as f32 / 255.0,
                        a: rgba[3] as f32 / 255.0,
                    },
                    None,
                )
                .ok()
        }
    }
}
