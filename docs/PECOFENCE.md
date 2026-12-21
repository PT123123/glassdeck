# 与 PecoFence 共存

GlassDeck 卡片和 PecoFence 栅栏都在「桌面之上、普通窗口之下」这一 z 带。
两者同时可见时，PecoFence 会反复把自己的栅栏抬到卡片上面，日志刷：

```text
pecofence::anchor: fences covered; placing them above the desktop again
  reason="periodic check" window=HWND(...) class=glassdeck_card desktop=false
```

表现出来是桌面层反复重排 / 闪烁，游戏（尤其无边框全屏）下可能有帧时间尖刺。

## 结论：GlassDeck 单方面改 z 序解决不了

PecoFence 0.5.6 的锚定检查把「桌面 host 之上的任意可见窗口」都当成遮挡，
并不比较它和栅栏的相对顺序；`desktop=false` 是按窗口类判定的。实测这些位置
都会被它的周期检查（约 250ms）顶回去：

- 卡片在栅栏下面（`SetWindowPos` 到最低 `PecoFence.Shadow` 之后）；
- 卡片在 `PecoFence.Sentinel`（0×0 锚点）下面、Progman 上面；
- 把卡片的 owner 设成 Progman（日志仍是 `desktop=false`）。

所以不要试图在 GlassDeck 里跟它抢 z 序；**让 PecoFence 换一种放置模式**：

```powershell
pecofence-cli settings set zorder hwndBottom
```

`hwndBottom` 下 PecoFence 把栅栏放到桌面带底部，GlassDeck 卡片保持在它上方；
实测 60 秒内 `class=glassdeck_card` 的 `fences covered` 事件为 0，z 序稳定：

```text
glassdeck_card ... (最上)
PecoFence.Sentinel
PecoFence.Fence / GrabEdge / Shadow
Progman
```

回退：

```powershell
pecofence-cli settings set zorder insertAboveHost
```

## 另一个独立问题：PecoFence 的回收站线程

PecoFence 0.5.6 在「回收站很大」时，`recycle bin` 的 5 个线程会长期吃满
约一个 CPU 核。2026-12-22 本机实测：

- 日志里 442 条 `busy`，`threads=recycle bin (5 threads) 97.x %`；
- `recycle_bin_ask_ms` 出现过 819701 / 932897（13–15 分钟）；
- `C:\$Recycle.Bin\<SID>` 下有 401,715 项。

这跟 GlassDeck 无关，但会实打实压 Valorant 的帧率。处理方式：清空/整理
回收站，或打游戏前直接退出 PecoFence（`hide-all` 不会停掉这些线程）。

## 0.1.23 的全屏隐藏

GlassDeck 0.1.23 起，前台出现全屏应用（游戏 / 全屏视频）时，自动隐藏该
显示器上的卡片，退出全屏再恢复，减少 DWM 对亚克力/分层窗口的合成开销。
命令行 `--no-fullscreen-hide` 可关闭。判定条件：前台窗口无标题栏且矩形
覆盖显示器完整 bounds（不是 workArea）。