//! 渲染后端：两种实现，同一套 [`Canvas`] 契约。
//!
//! - **GPU**（[`FrameD2D`]）：D3D11 + D2D 光栅 → staging 读回 → DIB；
//! - **CPU**（[`SoftwareCanvas`]）：SDF 圆角 + 扫描线渐变 + 字形图集直接合成进
//!   分层 DIB，完全不创建设备、不加载显卡驱动。
//!
//! 集显机器默认走 CPU 后端：Rust 侧省掉 D3D11/D2D 设备，驱动侧也不用把
//! `igd10umt64xe.dll` / `igc64.dll` 映射进进程（实测这一项就是几十 MB 的
//! 共享内存 + 工作集）。启动时按显示适配器自动选择，环境变量
//! `GLASSDECK_RENDER=gpu|software` 可强制覆盖。独显机器仍走 GPU 后端。
//!
//! 文字两条路径都不走运行时 DirectWrite：字形由 [`crate::glyph_atlas`] 的
//! 构建期预栅格化图集提供（省掉 dwrite.dll + 字体映射的 ~60MB 私有内存）。
//!
//! 注：D2D 普通纹理目标不能显式设 PREMULTIPLIED alpha（E_INVALIDARG），
//! 传 properties=None 时 D2D 仍正确写入预乘 alpha（实测角=0、体=96/255）。

use std::cell::RefCell;

use windows::core::{Interface, PCWSTR};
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
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayDevicesW, GetDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DISPLAY_DEVICEW, HBITMAP,
    HDC, HGDIOBJ,
};
use windows_numerics::{Matrix3x2, Vector2};

use super::canvas::Canvas;
use super::platform;
use super::software::SoftwareCanvas;
use crate::glyph_atlas::GlyphAtlas;

// ================================================================ 后端选择

/// 渲染后端。集显默认 CPU，独显默认 GPU。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderBackend {
    /// 纯 CPU：无 D3D11/D2D 设备、不加载显卡驱动，直接合成分层 DIB。
    Software,
    /// D3D11 + D2D：图形走 GPU 光栅，读回后合成字形。
    Gpu,
}

impl RenderBackend {
    /// 环境变量 `GLASSDECK_RENDER=gpu|software` 强制指定；否则按适配器自动选。
    pub fn select() -> Self {
        match std::env::var("GLASSDECK_RENDER").ok().as_deref() {
            Some("gpu") => Self::Gpu,
            Some("software") | Some("cpu") => Self::Software,
            _ => {
                if integrated_gpu_only() {
                    Self::Software
                } else {
                    Self::Gpu
                }
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::Gpu => "gpu",
        }
    }
}

/// 仅存在集显（没有独显）时返回 true。虚拟/镜像显示适配器（远程桌面、
/// 投屏驱动）不算数，避免在远程会话里误判成独显。
fn integrated_gpu_only() -> bool {
    let mut integrated = false;
    for i in 0..16u32 {
        let mut dd = DISPLAY_DEVICEW::default();
        dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0) }.as_bool() {
            break;
        }
        let name = String::from_utf16_lossy(&dd.DeviceString);
        let name = name.to_ascii_lowercase();
        if name.is_empty() || is_virtual_adapter(&name) {
            continue;
        }
        if is_discrete_adapter(&name) {
            return false;
        }
        if is_integrated_adapter(&name) {
            integrated = true;
        }
    }
    integrated
}

fn is_virtual_adapter(name: &str) -> bool {
    [
        "oray",
        "idd",
        "virtual",
        "remote",
        "mirror",
        "indirect",
        "basic render",
        "basic display",
    ]
    .iter()
    .any(|k| name.contains(k))
}

fn is_discrete_adapter(name: &str) -> bool {
    [
        "nvidia",
        "geforce",
        "quadro",
        "rtx",
        "gtx",
        // Intel 独显：Arc A/B 系列、Arc Pro；集显的官方名是 "Arc(TM) Graphics"。
        "arc(tm) a",
        "arc(tm) b",
        "arc(tm) pro",
        // AMD 独显型号（RX / Pro / XT）；APU 的官方名是 "Radeon(TM) Graphics"。
        "radeon rx",
        "radeon(tm) rx",
        "radeon pro",
        "radeon(tm) pro",
    ]
    .iter()
    .any(|k| name.contains(k))
}

fn is_integrated_adapter(name: &str) -> bool {
    [
        "intel",
        "uhd graphics",
        "iris",
        "hd graphics",
        "arc(tm) graphics",
        "radeon(tm) graphics",
        "radeon graphics",
        "vega",
        "apu",
    ]
    .iter()
    .any(|k| name.contains(k))
}

// ================================================================ GPU 设备

pub struct Gpu {
    d3d_device: ID3D11Device,
    d3d_ctx: ID3D11DeviceContext,
    d2d_ctx: ID2D1DeviceContext,
    _factory: ID2D1Factory1,
}

impl Gpu {
    fn new() -> Option<Gpu> {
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

            Some(Gpu {
                d3d_device,
                d3d_ctx,
                d2d_ctx,
                _factory: factory,
            })
        }
    }
}

// ================================================================ 渲染器

/// 引擎持有的渲染器：后端 + 字形图集 + 屏幕 DC（DIB 创建用）。
pub struct Renderer {
    gpu: Option<Gpu>,
    screen_dc: HDC,
    /// 构建期预栅格化字形图集。运行时不加载 dwrite.dll / 字体文件，
    /// 这是私有内存从 ~106MB 降到 ~30MB 的关键。
    atlas: GlyphAtlas,
    backend: RenderBackend,
}

impl Renderer {
    pub fn new() -> Option<Renderer> {
        let atlas = GlyphAtlas::load()?;
        let requested = RenderBackend::select();
        let gpu = match requested {
            RenderBackend::Gpu => match Gpu::new() {
                Some(g) => Some(g),
                None => {
                    eprintln!("render: GPU 初始化失败，回退 software");
                    None
                }
            },
            RenderBackend::Software => None,
        };
        let backend = if gpu.is_some() {
            RenderBackend::Gpu
        } else {
            RenderBackend::Software
        };
        unsafe {
            Some(Renderer {
                gpu,
                screen_dc: GetDC(None),
                atlas,
                backend,
            })
        }
    }

    pub fn backend(&self) -> RenderBackend {
        self.backend
    }

    /// 为一张卡片建渲染目标。GPU 后端额外建纹理 + D2D 位图；
    /// CPU 后端只有分层窗口用的 DIB。
    pub fn create_card(&self, index: usize, hwnd: HWND, w: i32, h: i32) -> Option<Card> {
        Card::new(self.gpu.as_ref(), self.screen_dc, index, hwnd, w, h)
    }

    /// 渲染并呈现一帧。`acrylic` 是**这张卡**的背景模式（每卡可独立配置）：
    /// true = 壁纸真模糊底图，false = 纯深色玻璃（layered）。
    pub fn present(&self, card: &Card, acrylic: bool, draw: impl FnOnce(&mut dyn Canvas)) {
        card.present(self, acrylic, draw);
    }
}

// ================================================================ 卡片渲染目标

/// GPU 后端每张卡片独占的目标（CPU 后端为 `None`）。
struct GpuTarget {
    tex: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    d2d_bitmap: ID2D1Bitmap1,
}

/// 一张卡片的渲染目标集合：GPU 纹理（D2D 目标）+ staging 读回 + 分层 DIB。
pub struct Card {
    /// 对应的皮肤注册表索引（`SKINS[index]`），引擎调度绘制用。
    index: usize,
    hwnd: HWND,
    w: i32,
    h: i32,
    /// GPU 后端资源；CPU 后端不创建纹理/设备。
    gpu: Option<GpuTarget>,
    dib: HBITMAP,
    mem_dc: HDC,
    old_bmp: HGDIOBJ,
    dib_bits: *mut u8,
    /// 按卡缓存的模糊壁纸层（预乘 BGRA，整卡尺寸）：
    /// key = (屏幕 x, y, 宽, 高, 壁纸代数)，位置/尺寸/壁纸都不变时直接复用，
    /// 免掉每帧对整卡逐像素做双线性壁纸采样（2× DPI 下约 40–60ms/卡）。
    /// 内存约 = 卡面物理像素 ×4B（本机 200% 屏五卡合计 ≈ 4.5MB）。
    backdrop_cache: std::cell::RefCell<Option<((i32, i32, usize, usize, u64, u32), Vec<u8>)>>,
}
unsafe impl Send for Card {}

impl Card {
    /// 窗口已由 platform 层创建；这里只搭渲染管线。
    fn new(
        gpu: Option<&Gpu>,
        screen_dc: HDC,
        index: usize,
        hwnd: HWND,
        w: i32,
        h: i32,
    ) -> Option<Card> {
        unsafe {
            let gpu_target = match gpu {
                Some(gpu) => match Self::create_gpu_target(gpu, w, h) {
                    Some(t) => Some(t),
                    None => return None,
                },
                None => None,
            };

            let (dib, mem_dc, old_bmp, dib_bits) = Self::create_layered_dib(screen_dc, w, h)?;

            Some(Card {
                index,
                hwnd,
                w,
                h,
                gpu: gpu_target,
                dib,
                mem_dc,
                old_bmp,
                dib_bits,
                backdrop_cache: std::cell::RefCell::new(None),
            })
        }
    }

    /// 分层窗口用的 DIB + 内存 DC（`new` / `resize` 共用）。
    unsafe fn create_layered_dib(
        screen_dc: HDC,
        w: i32,
        h: i32,
    ) -> Option<(HBITMAP, HDC, HGDIOBJ, *mut u8)> {
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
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
            let dib =
                match CreateDIBSection(Some(mem_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("render: DIB create failed: {e:?}");
                        let _ = DeleteDC(mem_dc);
                        return None;
                    }
                };
            if bits.is_null() {
                eprintln!("render: DIB bits null");
                let _ = DeleteObject(HGDIOBJ(dib.0));
                let _ = DeleteDC(mem_dc);
                return None;
            }
            let old_bmp = SelectObject(mem_dc, HGDIOBJ(dib.0));
            Some((dib, mem_dc, old_bmp, bits as *mut u8))
        }
    }

    /// GPU 后端的纹理 + 读回 + D2D 位图。
    unsafe fn create_gpu_target(gpu: &Gpu, w: i32, h: i32) -> Option<GpuTarget> {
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

        Some(GpuTarget {
            tex,
            staging,
            d2d_bitmap,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 对应的皮肤注册表索引。
    pub fn index(&self) -> usize {
        self.index
    }

    /// 当前渲染目标的物理像素尺寸。
    pub fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    /// 跨屏 DPI 变化：按新的物理尺寸重建 GPU 纹理与分层 DIB。
    ///
    /// 先建新资源、成功后才替换旧资源；任何一步失败都保持原缓冲（宁可
    /// 暂时尺寸不符，也不把卡片内容弄丢）。调用方随后必须重绘一次，
    /// `UpdateLayeredWindow` 会用新尺寸更新窗口并保持当前位置。
    pub fn resize(&mut self, renderer: &Renderer, w: i32, h: i32) {
        let (w, h) = (w.max(1), h.max(1));
        if (self.w, self.h) == (w, h) {
            return;
        }
        unsafe {
            // GPU 纹理 / D2D 位图随尺寸重建；CPU 后端没有这一层。
            let gpu_target = match renderer.gpu.as_ref() {
                Some(gpu) => match Self::create_gpu_target(gpu, w, h) {
                    Some(t) => Some(t),
                    None => return,
                },
                None => None,
            };
            let Some((dib, mem_dc, old_bmp, dib_bits)) =
                Self::create_layered_dib(renderer.screen_dc, w, h)
            else {
                return;
            };

            // 新资源就绪，释放旧的。
            SelectObject(self.mem_dc, self.old_bmp);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.mem_dc);

            self.gpu = gpu_target;
            self.dib = dib;
            self.mem_dc = mem_dc;
            self.old_bmp = old_bmp;
            self.dib_bits = dib_bits;
            self.w = w;
            self.h = h;
            // 模糊底图按整卡尺寸缓存；尺寸/DPI 变了必须重新取景。
            self.backdrop_cache.borrow_mut().take();
        }
    }

    /// 渲染一帧并 UpdateLayeredWindow 呈现（预乘 alpha）。`draw` 收到
    /// [`Canvas`] 契约；走 GPU 还是 CPU 由 [`Renderer`] 决定，皮肤无感知。
    /// `acrylic` 决定本卡是否垫模糊壁纸底图。
    pub fn present(&self, renderer: &Renderer, acrylic: bool, draw: impl FnOnce(&mut dyn Canvas)) {
        unsafe {
            // 绘制坐标按「96dpi 逻辑」设计；按本卡窗口的真实 DPI 映射到
            // 物理像素（同一 D2D 上下文服务多张卡，各自可能不同缩放）。
            let dpi = platform::window_dpi(self.hwnd) as f32;
            let scale = dpi / 96.0;
            let pixels = std::slice::from_raw_parts_mut(
                self.dib_bits,
                self.w as usize * self.h as usize * 4,
            );
            match (renderer.gpu.as_ref(), self.gpu.as_ref()) {
                (Some(gpu), Some(target)) => {
                    Self::present_gpu(
                        self, gpu, target, &renderer.atlas, pixels, dpi, acrylic, draw,
                    );
                }
                _ => {
                    // CPU 后端：清空 → 亚克力底图垫底 → 图形/文字直接合成。
                    // source-over 可结合，先垫底与 D2D 路径「先画内容、再垫
                    // 底图」的结果一致。
                    pixels.fill(0);
                    if acrylic {
                        self.composite_backdrop(pixels, scale);
                    }
                    let mut canvas = SoftwareCanvas::new(
                        pixels,
                        self.w as usize,
                        self.h as usize,
                        &renderer.atlas,
                        scale,
                    );
                    draw(&mut canvas);
                    // 与 GPU 后端一致：文字在全部图形之后合成。
                    canvas.flush_text();
                }
            }

            // 分层窗口呈现（位置已由创建/拖动管理）
            platform::present_layered(
                self.hwnd,
                self.mem_dc,
                renderer.screen_dc,
                self.w,
                self.h,
            );
        }
    }

    /// GPU 路径：D2D 画图形 → 读回 DIB → 垫底图 → CPU 合成字形。
    #[allow(clippy::too_many_arguments)]
    unsafe fn present_gpu(
        card: &Card,
        gpu: &Gpu,
        target: &GpuTarget,
        atlas: &GlyphAtlas,
        pixels: &mut [u8],
        dpi: f32,
        acrylic: bool,
        draw: impl FnOnce(&mut dyn Canvas),
    ) {
        let scale = dpi / 96.0;
        gpu.d2d_ctx.SetDpi(dpi, dpi);
        let Ok(img) = target.d2d_bitmap.cast::<ID2D1Image>() else {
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
                atlas,
                scale,
            };
            draw(&mut frame);
        }
        let _ = gpu.d2d_ctx.EndDraw(None, None);
        gpu.d2d_ctx.SetTarget(None);

        // 读回：纹理 → staging → CPU
        gpu.d3d_ctx.CopyResource(&target.staging, &target.tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if gpu
            .d3d_ctx
            .Map(&target.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .is_ok()
        {
            card.copy_rows(mapped.pData, mapped.RowPitch as usize);
            gpu.d3d_ctx.Unmap(&target.staging, 0);
        }

        // 亚克力底图：在卡片的圆角形状内铺一层高不透明度的模糊壁纸，
        // 桌面细节被盖住，只留下「背景被模糊」的观感；D2D 图形已在 DIB 里，
        // 文字随后叠在最上层。layered 卡片（每卡开关）跳过这一步。
        if acrylic {
            card.composite_backdrop(pixels, scale);
        }
        for t in texts.into_inner() {
            atlas.blit(
                pixels,
                card.w as usize,
                card.h as usize,
                t.x,
                t.y,
                &t.s,
                t.size,
                t.bold,
                t.rgba,
                scale,
            );
        }
    }

    /// 亚克力底图（模糊壁纸）垫进圆角卡片形状内。按卡缓存模糊层：
    /// 位置/尺寸/壁纸代数不变时只做一次 `blend_under`（整卡 memcpy 级别），
    /// 不再逐像素重采样壁纸；拖动亚克力卡时每帧成本从 ~40–60ms 降到 ~2ms。
    fn composite_backdrop(&self, pixels: &mut [u8], scale: f32) {
        let Some((sx, sy, _, _)) = crate::backdrop::window_screen_rect(self.hwnd) else {
            return;
        };
        let (w, h) = (self.w as usize, self.h as usize);
        // key 带上 DPI 缩放（跨屏拖动时圆角半径跟着变）与壁纸代数。
        let key = (sx, sy, w, h, crate::backdrop::generation(), scale.to_bits());
        let mut cache = self.backdrop_cache.borrow_mut();
        if cache.as_ref().map(|(k, _)| *k) != Some(key) {
            let mut layer = vec![0u8; w * h * 4];
            crate::backdrop::composite_under(
                &mut layer,
                w,
                h,
                (sx, sy),
                crate::theme::CARD_RADIUS * scale,
                true,
            );
            *cache = Some((key, layer));
        }
        if let Some((_, layer)) = cache.as_ref() {
            crate::backdrop::blend_under(pixels, layer);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_heuristics_match_common_gpus() {
        // 本机：Intel Core Ultra 的 Arc 集显（不是 Arc A/B 独显）
        let arc_igpu = "intel(r) arc(tm) graphics";
        assert!(is_integrated_adapter(arc_igpu));
        assert!(!is_discrete_adapter(arc_igpu));
        // 独显型号
        assert!(is_discrete_adapter("intel(r) arc(tm) a770 graphics"));
        assert!(is_discrete_adapter("nvidia geforce rtx 4090"));
        assert!(is_discrete_adapter("amd radeon rx 7900 xtx"));
        // AMD APU
        assert!(is_integrated_adapter("amd radeon(tm) graphics"));
        assert!(!is_discrete_adapter("amd radeon(tm) graphics"));
        // 虚拟/投屏驱动不参与判断
        assert!(is_virtual_adapter("orayidddriver device"));
        assert!(is_virtual_adapter("microsoft basic display adapter"));
    }
}
