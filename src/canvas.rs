//! 绘制契约：皮肤与渲染后端之间的**唯一接口**（跨平台纯 Rust）。
//!
//! 皮肤层只看得到这个 trait——没有任何 Win32 / D2D 类型。当前有两个后端：
//! `render::FrameD2D`（GPU 光栅）与 `software::SoftwareCanvas`（CPU），由
//! `render::Renderer` 按显示适配器自动选择；以后若要换后端、或做离屏软件
//! 渲染（截图回归测试 / 导出 PNG），实现同一个 trait 即可，全部皮肤零改动。
//!
//! 坐标约定：全部 96dpi 逻辑像素；后端按卡片所在显示器的真实 DPI 换算。

/// 一帧画布。皮肤绘制函数收到的就是它。
pub trait Canvas {
    /// 圆角矩形填充。
    fn fill_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgba: [u8; 4]);

    /// 圆角矩形描边。
    fn stroke_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgba: [u8; 4], width: f32);

    /// 文字。后端可延后合成（当前实现：D2D 画图形，字形在 CPU 阶段用
    /// 预栅格化图集贴进 DIB，运行时不加载 DirectWrite）。
    fn text(&mut self, x: f32, y: f32, s: &str, size: f32, bold: bool, rgba: [u8; 4]);

    /// 精确文字宽度（96dpi 逻辑像素），来自构建期字形图集的 advance。
    /// 布局坐标已在编译期算好；运行时只有右对齐/居中的动态文字需要它。
    fn text_width(&self, s: &str, size: f32, bold: bool) -> f32;

    /// 本帧的显示缩放（物理像素 / 96）。用于选编译期布局档位。
    fn scale(&self) -> f32;

    /// 折线描边（≥2 个点；两点即直线）。走势线 / 分隔线用。
    fn stroke_polyline(&mut self, pts: &[(f32, f32)], rgba: [u8; 4], width: f32);

    /// 折线下方面积填充，垂直线性渐变：折线顶（各点最低 y）为 `top`，
    /// `bottom_y`（图表底边）为 `bottom`。走势图渐变淡出用。
    fn fill_area_gradient(
        &mut self,
        pts: &[(f32, f32)],
        bottom_y: f32,
        top: [u8; 4],
        bottom: [u8; 4],
    );
}
