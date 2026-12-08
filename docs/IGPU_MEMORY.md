# 集显内存优化：CPU / GPU 双后端

2026-12-09 · GlassDeck 0.1.12

## 结论

集显机器上，桌面组件的内存大头不是字形图集，而是 **D3D11 + D2D 设备本身**：
它会把 Intel 用户态驱动（`igd10umt64xe.dll` 25MB、`igc64.dll` 82MB 映射）拉进
进程，并占用几十 MB 共享显存。GlassDeck 现在按显示适配器自动选择后端：

- **集成显卡 → CPU 软件光栅**（`software::SoftwareCanvas`）：不创建设备、
  不加载显卡驱动，直接写分层窗口 DIB；
- **独立显卡 → GPU 光栅**（`render::FrameD2D`，沿用原 D3D11 + D2D 管线，
  质量/CPU 占用保持原样）。

环境变量 `GLASSDECK_RENDER=gpu|software` 可强制覆盖自动选择。

## 实测（release、5 张卡、layered 背景、同一份 state.json）

| 指标 | CPU 后端 | GPU 后端 | 差值 |
|---|---:|---:|---:|
| 私有工作集 | **4.9 MB** | 37.99 MB | -33.1 MB |
| Private Bytes（提交） | **5.6 MB** | 53.88 MB | -48.2 MB |
| 总工作集 | 20.9 MB | 70.85 MB | -49.9 MB |
| GPU 共享内存（集显即系统内存） | **0** | 19.86 MB | -19.9 MB |
| Intel 驱动模块 | 不加载 | igc64 / igd10umt64xe / igdgmm… | — |

CPU 后端单帧成本（5 张卡全量重绘，release）：约 6 ms；数据更新/歌词进度
才会重绘（空闲 CPU 0%）。拖动卡片时只移动窗口，不再重绘内容（layered 模式
下像素与位置无关），亚克力模式只重绘移动的那一张卡。

## 实现

1. **`render::Renderer`**：持有后端、屏幕 DC 与字形图集；`Card` 的 GPU
   目标变成可选，CPU 模式下只有 DIB。`app` 不再直接持有 `Gpu`。
2. **`render::RenderBackend::select()`**：`EnumDisplayDevicesW` 枚举适配器
   （不创建 D3D 设备）；跳过 Oray/远程/Idd 等虚拟显示器；识别到集显且没有
   独显时选 CPU。型号判断见 `is_integrated_adapter` / `is_discrete_adapter`。
3. **CPU 路径**：清空 DIB → 亚克力底图垫底（source-over 可结合，与 GPU 路径
   「先画内容再垫底」等价）→ `SoftwareCanvas` 画圆角/渐变/折线/文字 →
   `UpdateLayeredWindow`。没有 `CopyResource`/`Map` 读回。
4. **字形索引瘦身**：`AtlasFont::glyphs` 从 `HashMap<char, Glyph>`（每字形
   约 64 字节 + 桶数组）改为 24 字节紧凑 `Glyph` 的**排序 `Vec`** + 二分。
   3.5 万个字形，索引从 ~2.2MB 降到 ~0.8MB（本次提交内实测 -2.5MB）。
5. **文字混合整数化**：覆盖率 0..255 → 预乘色表 + `mul255` 整数混合，
   替代每像素 f32 往返；每千字混合 0.4–1.8ms（9–30px）。
6. **拖动不重绘**：`WM_MOVE` 只落盘位置；layered 模式下内容不随位置变化，
   亚克力模式只重绘移动的卡片。

## 为什么没有做「运行时动态图集 + LRU」

那份方案的前提是「全量图集常驻内存」。实际情况：

- `assets/glyph_atlas.bin`（6.7MB）通过 `include_bytes!` 内联在 exe 的只读
  镜像段，**没有拷贝进私有堆**；未被字形使用的页不驻留，内存压力下可回收。
- 运行时按需栅格化需要重新加载 DirectWrite + 字体文件（历史实测 +60MB
  私有内存），恰好抵消收益；GPU 图集在集显上还会把系统内存复制进共享显存。
- `HashMap` 索引才是图集相关的真实私有分配，已改成紧凑数组（见上）。

同理，「实例化渲染 / GPU 文字布局 / 细分着色器」都需要保留 D3D 设备；在
集显上先把设备拿掉，收益比在设备里优化文字路径大一个数量级。

## 验证

```bash
cargo test --release
cargo test --release frame_cost_probe -- --ignored --nocapture   # 单帧/文字带宽
GLASSDECK_RENDER=software cargo run --release -- --state <state.json>
GLASSDECK_RENDER=gpu      cargo run --release -- --state <state.json>
```

内存口径（PowerShell）：

```powershell
Get-Counter '\Process(glassdeck)\Working Set - Private',
            '\Process(glassdeck)\Private Bytes',
            '\GPU Process Memory(*)\Shared Usage'
```
