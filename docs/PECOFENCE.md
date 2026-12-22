# 与 PecoFence 共存

GlassDeck 卡片和 PecoFence 栅栏都在「桌面之上、普通窗口之下」这一 z 带。
两者同时可见时，PecoFence 可能反复把自己的栅栏抬到卡片上面，日志刷：

```text
pecofence::anchor: fences covered; placing them above the desktop again
  reason="periodic check" window=HWND(...) class=glassdeck_card desktop=false
```

表现出来是桌面层反复重排 / 闪烁，游戏（尤其无边框全屏）下可能有帧时间尖刺。

## PecoFence 的锚定模型（源码结论）

`crates/app/src/anchor.rs::first_intruder` 从桌面 host 往上走，要求 PecoFence
自己的窗口形成**紧贴 host 的连续块**；任何夹在 host 和栅栏块之间的可见窗口
都被当成 intruder，触发重新置顶。因此：

- 卡片放到栅栏**下面** = 必然落在 host 和栅栏块之间 = 一定会被顶回来；
- 卡片放到整块栅栏**上面** = 不在 host → 块 的路径上 = 稳定。

日志里的 `desktop=false` 只是说 intruder 不是 host 本身，不是按类名白名单
忽略卡片；PecoFence 0.5.6 没有可配置的类忽略项。

## GlassDeck 0.1.24 的做法

`platform::place_above_desktop` 在常规桌面带放置之后，找
`PecoFence.Fence / GrabEdge / Shadow / Sentinel` 的最上层可见窗口（块顶）；
如果卡片不在块顶之上，就把它们插到块顶上方、其上方第一个非卡片窗口之下。
Peek / 置顶期间跳过，避免把卡片抬到普通窗口上面。

实测 PecoFence 默认 `zorder=insertAboveHost` 下：卡片块 189–192 位于栅栏块
193–203 之上，20 秒内 `class=glassdeck_card` 的 `fences covered` 为 0。

> 早期方案 `pecofence-cli settings set zorder hwndBottom` 仍可作为兜底
> （把栅栏块整体沉到桌面带底部），但 0.1.24 起不再需要。
> 恢复默认：`pecofence-cli settings set zorder insertAboveHost`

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
