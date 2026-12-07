# VigorHub

一个基于 **Rust + GPUI** 的 Windows 桌面应用，作为你手机上两款应用的数据「桌面中转站」：

- **手环应用**（`com.mibandhub.app`，如 Mi Band 类应用）
- **gymbuddy**（`com.pt123123.gymbuddy`，兼容旧包名 `com.gymbuddy` / `com.example.fitness`）

主路径是**局域网自动发现 + 后台自动同步**：手机端 app 通过 UDP 组播宣告自己，桌面端发现后自动定期拉取数据，界面上不需要填任何 IP。WiFi 无线 ADB 只作为 gymbuddy 训练数据的补充链路（目标 IP 由发现结果自动带入）。数据归一化后落盘为本地 JSON，并在原生 GPUI 窗口里以多视图仪表盘展示。**数据只存你自己的电脑，不上传任何服务器。**

---

## 功能特性

- 📡 全自动局域网同步：组播自动发现手机、上线即自动拉取，**无需手填 IP**；顶栏可一键关闭自动同步
- 🏋️ 训练记录 / 笔记 / HIIT / 爬楼 汇总
- 😴 睡眠统一用**小时**显示，并写清「哪天几点 → 哪天几点」的起止时刻
- ❤️ 心率样本 / 测量与按小时平均
- 📊 多视图图表仪表盘：总览 / 趋势 / 分布 / 日历 / 明细，配合 7 / 14 / 30 天 / 全部 范围切换
- 🖥️ **桌面小组件（独立进程）**：半透明玻璃质感的「今日碎片」（近 8 周活跃热力点阵）与「昨晚睡眠」（分期条 + 近 3 晚）常驻桌面，由独立进程 `vigorhub-widget.exe` 以 GPU（D3D11 + D2D + DirectWrite）渲染、不占主程序资源；主程序只负责拉起/回收，数据经 `state.json` 单向传递（落盘即刷新）。拖整卡移动、点标题唤醒主窗口、圆角外点击穿透；桌面层级与 Rainmeter OnDesktop 同模型（无 owner 绑定，前台事件驱动重排 z 带），Win+D 显示桌面时无缝可见、切回窗口时不会盖在窗口上，设置页 / 托盘可开关
- 📮 **状态报告推送（默认每 5 天一次）**：把最近 N 天的睡眠 / 运动 / 心率 / 屏幕使用汇总成一份报告，**电脑弹系统通知 + 手机弹本地通知**，手机不在线会每小时重投直到送达
- ⚙️ **「设置」页集中开关**：自动同步 / 桌面小组件 / 局域网伴随服务 / 开机自启 / 状态报告推送都能单独关闭，关闭后重启仍保持关闭
- 💾 本地持久化（再次打开自动回显上次数据）
- 📌 系统托盘常驻（右键菜单：显示窗口 / 隐藏窗口 / 立即同步 / 退出；悬停提示显示 `VigorHub v<版本号>`，便于确认跑的是哪个版本）
- 🪶 **开机自启 = 托盘后台模式**：默认不创建 GPUI 主窗口（常驻内存约 54 MB，比开窗省 ~64 MB），同步/托盘/桌面组件照常运行；再次双击 exe、托盘「显示」或点组件标题才按需建窗（隐藏 IPC 唤醒同一实例，不会起第二个进程）。关闭主窗口即退出（与旧行为一致）
- 🪟 **启动无黑框**：exe 以 Windows **GUI 子系统**链接，双击 / 开机自启 / 托盘重启都不会再弹出 cmd 控制台窗口；它自己拉起的 `adb` / `netsh` / `powershell` 也统一 `CREATE_NO_WINDOW`，不闪窗口
- 🚀 **首次运行默认开机自启**（写入注册表 `Run` 键）；界面右上角可关闭，之后永久尊重用户选择
- 🌐 局域网同步（LAN sync）：桌面常驻 HTTP 伴随服务器接收手机推送，同时可主动「拉取」手机数据；参考 LocalSend 的 UDP 组播发现 + Quire 的伴随服务器模型
- ⏱️ **ActivityWatch 使用数据接入**：桌面使用数据由 aw-qtui 内嵌 relay 推送（`Snapshot.aw`），手机 ActivityWatch 走 adb 端口转发拉取；AFK 自动裁剪、增量幂等，无需改动 ActivityWatch 本身
- 🌙 **深空玻璃界面**：墨蓝近黑底 + 薄荷青 / 电光蓝双主色，大圆角浮层卡片、细描边、分段控件与真开关；配色与视觉尺度集中在 `src/ui/theme.rs`，可复用视觉组件集中在 `src/ui/components.rs`，Windows 原生标题栏也强制沉浸暗色
- 🎨 自带应用图标：exe / 任务栏 / 托盘 / 侧边栏共用同一套「心电波形」图案
- 🛠️ 提供 `just` 任务（`build` / `run` / `clean` / `test` / `icon` / `release` / `bump-version` / `deploy` / `run-workshop`），部署到版本化目录 `C:\workshop\vigorhub-<版本>`
- 🧪 内置单元测试覆盖数据解析、去重合并、来源标注、端口顺延、自动同步、图表聚合、ActivityWatch 接入、事件分页翻页逻辑、图标绘制编码与小组件数据推导（热力分级 / 分期条宽 / 近 3 晚 / 时间口径）

---

## 工作原理

```
手机 (WiFi ADB, tcpip 5555)
   │  adb connect <ip>:5555
   │  adb exec-out run-as <pkg> cat <path>   （调试版应用可读自身私有数据，无需 root）
   ▼
本机 vigorhub
   ├─ gymbuddy: 读取 files/fitness_data.json（JSON）
   └─ 手环:     读取 files/datastore/band.preferences_pb（Android DataStore = protobuf）
                其中历史数据为 CSV 字符串，手写 protobuf 解码器解析
   │
   ▼
归一化 → %LOCALAPPDATA%/vigorhub/state.json → GPUI 仪表盘
```

---

## 局域网同步（LAN sync）

除了 WiFi ADB 直连手机之外，本应用还内置了一套**局域网发现 + 推送 / 拉取**机制，灵感来自两款开源项目：

- **LocalSend**——去中心化的局域网发现（UDP 组播广播自身、监听邻居），无需任何服务器即可在设备间点对点传输。
- **Quire**——桌面端作为「伴随服务器（companion server）」，手机应用把进度 / 数据推送到你自己跑的本地服务器，本地优先、不上云。

本应用把两者结合：**桌面端同时扮演「伴随服务器」和「发现 / 拉取客户端」两个角色**。

### 拓扑

```
手机 (手环 / gymbuddy 应用)               桌面 vigorhub
   │  UDP 组播 224.0.0.167:53317           │
   │  ── 宣告自身 alias/指纹/端口 ──▶       │  监听 & 记录为「已发现设备」
   │  ◀── 桌面也广播自身 ──                │
   │                                        │
   │  ① 推送：POST /api/health-motion/v1/push ─▶  桌面接收 Snapshot → 归并
   │  ② 拉取：桌面 GET /api/health-motion/v1/snapshot ◀── 手机响应 Snapshot

aw-qtui (ActivityWatch 伴随服务，可能就在本机，也可能是局域网里另一台主机)
   │  同一个组播组、同一套端点，device_type="aw"
   │  ── 宣告 ──▶ 桌面发现并每 60 秒 GET /snapshot（全量使用聚合）
   │  ── POST /push ──▶ 桌面（原有推送链路，报本次触达的那几天）
```

> **本机传输也走局域网那套代码。** aw-qtui 的对等服务监听 `0.0.0.0` + 系统分配端口，
> 宣告里报实际端口，代码里没有一处把目标写死成 `127.0.0.1`。桌面从回环拉本机、
> 从局域网拉另一台 AW 主机，走的是完全相同的发现与拉取路径；后续加主机不用改这里。

- **角色 1 · 伴随服务器（Quire 式）**：桌面常驻监听本地 HTTP 端口（默认 `18765`）。手机发现桌面后，把数据快照 `POST /api/health-motion/v1/push` 推过来，桌面解析后归并进本地模型。
- **角色 2 · 发现 + 拉取客户端（LocalSend 式）**：桌面通过 UDP 组播 `224.0.0.167:53317` 广播自身并监听局域网内的手机宣告；用户在「局域网」标签页点击「拉取」，桌面主动向手机暴露的 `GET /api/health-motion/v1/snapshot` 拉取。

> 端口说明：HTTP 伴随服务器首选 `18765`，刻意避开 LocalSend 的 `53317`；`53317` 仅用于 UDP 发现组播。
> **端口被占用时程序会自动换端口**（详见下文「端口冲突的程序内处理」），不要求管理员权限、`netsh` 预留端口或任何脚本。

### 手机端需要实现的接口（契约）

要让手机侧的「手环应用」或「gymbuddy」接入本同步，手机端需要实现一组对称的 HTTP 端点：

| 方法 | 路径 | 用途 | 手机 / 桌面 |
| --- | --- | --- | --- |
| `GET` | `/api/health-motion/v1/info` | 返回自身 `DeviceInfo`（alias / device_type / port / fingerprint） | 双方都实现 |
| `POST` | `/api/health-motion/v1/push` | 接收对方推送的 `Snapshot` JSON，应答 `{"ok":true}` | 桌面实现（收推送） |
| `GET` | `/api/health-motion/v1/snapshot` | 返回本机 `Snapshot` JSON（供对方「拉取」） | 手机 / AW 主机实现（被拉取） |
| `POST` | `/api/health-motion/v1/report` | 接收桌面推来的「状态报告」，弹手机通知；应答 `{"ok":true,"report_id":"…"}` | 手机实现（收报告） |
| `GET` | `/api/health-motion/v1/report` | 返回最近一份状态报告（手机错过推送时可主动来取） | 桌面实现（被拉取） |

> **状态报告的报文**（`StatusReport`，snake_case）：
> `report_id` / `generated_at` / `window_days` / `window_start` / `window_end` /
> `title` / `summary` / `lines[]` + `sleep` / `exercise` / `heart` / `usage` 四个子对象。
> 手机端**只依赖 `report_id` / `title` / `summary` / `lines`** 就能弹通知，
> 其余字段是为「将来在 App 里展示完整报告」预留的。
> **回执必须 echo `report_id`**：桌面端据此判断「真的收到了」，
> 只看 HTTP 200 会把「没实现该端点的手机」误判成已送达，导致报告再也不重投。

`DeviceInfo.device_type` 决定桌面端怎么对待一条宣告（`lan.rs::peer_from_announce`）：

| 值 | 谁 | 桌面端行为 |
| --- | --- | --- |
| `phone` | 手环保姆 / gymbuddy | 发现为对端，自动拉 `/snapshot` |
| `aw` | aw-qtui 的 ActivityWatch 伴随服务 | 同上；界面上显示「电脑使用」 |
| `desktop` | 另一台VigorHub hub | **整条丢掉**——它的 `/snapshot` 明确回 404 `ok:false`（桌面不对外提供快照），互拉只会刷屏失败 |

指纹等于自身的宣告也丢掉（否则同机会把自己当成对端）。由此有一条**跨仓库硬契约**：
hub 的指纹派生用 `health-motion|{主机名}|{用户名}`，aw-qtui 必须用 `aw-qtui|{主机名}|{用户名}`。
两者常跑在同一台机器同一个用户下，命名空间若相同，指纹就相等，本机 AW 会被当成环回宣告丢掉，
同机传输整条不通。两边各自钉了门（本仓库 `aw_fingerprint_namespace_differs_from_hub`，
aw-qtui 自测里独立重算 hub 那一套再断言不相等），改一边必须同时改另一边。

`Snapshot` 的请求 / 响应体（JSON）结构：

```json
{
  "gym": {
    "records": [ { "id": "...", "date": "2024-01-01", "...": "..." } ],
    "notes": [ "..." ],
    "hiit_sessions": [ "..." ],
    "stair_sessions": [ "..." ]
  },
  "band": {
    "sleeps":      [ { "epoch_day": 1, "total_minutes": 480, "...": "..." } ],
    "hr_samples":  [ { "at_millis": 1, "bpm": 70 } ],
    "measures":    [ { "bpm": 80, "finished_at_millis": 1, "duration_sec": 30, "source": "band" },
                     { "bpm": 76, "finished_at_millis": 5, "duration_sec": 20, "source": "phone_ppg", "quality": 87 } ],
    "device_name": "Mi Band",
    "device_mac":  "AA:BB:CC:DD:EE:FF"
  },
  "aw": {
    "app_usage": [ { "day": 20400, "source": "desktop", "app": "Code", "active_sec": 3600 } ],
    "cursors":   [ { "bucket": "aw-watcher-window_PC", "last_id": 201620 } ]
  }
}
```

- `gym` / `band` / `aw` **三块都各自可选**（`Option` + `#[serde(default)]`），只推一种数据源也可以。
- 字段含义与「支持的数据结构」一节中 gymbuddy / 手环的字段一致；手机端按同样命名序列化即可无缝归并。
- **`aw` 由桌面侧 aw-qtui 的 relay 推送**（不经手机）：`app_usage[]` 每条是「某天 × 某来源 × 某应用」的
  全量累计，`active_sec` 单位是**秒**（`day` 为东八区 epochDay，`source` 固定 `"desktop"`），
  `merge_usage_full` 按 `(day, source, app)` 替换而非累加，因此重复推送 / 重试不会把时长算重；
  `cursors[]` 只作进度展示，不参与去重。手机 ActivityWatch 走 ADB 拉取，是另一条链路。
- **`measures[].source` 是逐条来源**：`"band"` = 手环 BLE 测量，`"phone_ppg"` = 手机摄像头 + 闪光灯 PPG 测量；后者另有可选 `quality`（0–100 信号质量）。`model::Measure` 里这两个字段是 `Option` + `serde(default)`，旧版手机端不带它们也能解析，不会静默丢整批数据。UI 的「心率测量记录」列表按来源分色（蓝=手环 / 紫=手机闪光灯）。
- 去重键从 `finished_at_millis` 改成 `finished_at_millis|source`：两条测量流恰好同一毫秒结束时不会互相吞掉。
- 桌面端收到推送 / 拉取后，会调用与 WiFi ADB 同步完全相同的去重合并逻辑（`merge_gymbuddy` / `merge_shouhuan`），所以两种来源的数据会自然合并、不会重复。

> **手机端接入现状（2026-11-09 实测更新）**：契约两端都实现了，但「装上了就能同步」不成立，
> 要逐台设备验过才算数。本轮验了两台：OPPO 手机 A / Android 16（发现问题）与
> 小米手机 B / Android 15（修复后复验）。全过程与一手数字见
> [docs/VERIFICATION.md](docs/VERIFICATION.md)，未修的问题按「谁能修」分组见
> [docs/KNOWN-ISSUES.md](docs/KNOWN-ISSUES.md)。**两台机器不能互相背书。**
>
> - **gymbuddy（`lansync/`）：这台设备上通。** 冷启动自报随机端口，桌面 4 秒后发现并拉取；
>   554 条训练 / 38 条笔记 / 0 条 HIIT / 4 条爬楼与手机快照逐项相等，554 个 `id` 全命中、
>   语义差异 0（报出的 4 条 `weight` 差异是手机侧缺键、桌面侧序列化成 `null`，语义相同）；
>   当天 8 次拉取 + 1 次推送之后条数一条没涨。上传方向从手机 shell 直接 GET 到 200，
>   把 App 自己产出的 136461 字节快照 POST 回来得到 `{"ok":true}` 且条数不变。
>   **缺的一格**：App 自己的 `LanSyncClient.push()` 还没在真机触发过（需要在 App 里记一条训练
>   或点「立即同步」）；重放证明的是传输 + 解析 + 幂等归并，不是 App 级推送。
> - **手环应用（`shouhuan` 的 `relay/`）：OPPO 上不通，根因已修，小米上复验通。**
>   OPPO 那台中转模式停在「模拟中转」，不监听、不宣告、不触网，而界面上总开关还是开的。
>   根因是 `RelayPrefs.kt` 的 `if (p[Keys.MODE] == "mock") MOCK else LAN`——「默认 LAN」只对
>   **没存过这个键**的设备生效，早期跑过模拟中转的机器（该机 `firstInstallTime=2026-01-01`）
>   升级多少次都原样继承 `"mock"`。
>   **已修**：加 `relay_schema_version` + 一条 `DataMigration`，版本键落后时把模式迁成 LAN
>   并盖满版本键，此后用户主动选回模拟会被保留。JVM 门 7 条（control 逐字节相同仍绿、
>   一行 mutant 红在 3 条预期用例上）；小米手机 B 装新构建后桌面每 60 秒拉一次，
>   46 晚睡眠 / 1195 条心率 / 1 条测量与手机快照逐项相等，14 次拉取条数不涨。
>   翻转本身在真机上用注入夹具证的（拿该机真实 prefs 只改模式为 `mock`，冷启动后迁移日志
>   与伴随服务都起来了，prefs 与自然迁移后的那份逐字节相同）。
>   见 [docs/evidence/2026-11-09-xiaomi/](docs/evidence/2026-11-09-xiaomi/)。
>   **修复要重新构建并安装 APK 才在设备上生效**；2026-11-09 晚已把 2.1.1 / vc20 release
>   装到 OPPO，升级后监听 `0.0.0.0:34437`、持 `relay-discovery` 组播锁、每 2 秒宣告、
>   hub 每 61 秒拉取成功。升级后首次启动的 logcat 没留下迁移那一行（装包触发的自动拉起
>   可能已跑过迁移，取证用的 `logcat -c` 晚于它），所以只按四条外部行为声明 LAN 态，
>   见 [docs/evidence/2026-11-09-deploy/](docs/evidence/2026-11-09-deploy/)。
>   手动绕过依旧有效：进「中转」页往下滚，把「模式」切到「局域网中转」。
> - **ColorOS 后台冻结**：App 退后台约 6 秒被 `OplusHansFreezeMonitor` 冻住，同一端口前台
>   200 / 后台超时 8012 ms，组播同时被过滤。进程还在、端口还挂在 `/proc/net/tcp6` 监听表里，
>   所以**光看监听表会误判成服务正常**。桌面自动拉取失败走静默分支，界面上只表现为「就是不同步」。
> - 2026-11-07 曾在小米手机 B / Android 15 上验过手环 LAN 模式的双向组播发现、
>   `GET /info` + `GET /snapshot`、`POST /push` → `state.json` 归并落盘（一次 51861 字节：
>   46 晚睡眠 / 1195 条心率 / 1 条测量，设备名与 MAC 一并写入，连推两次条数不变）。
>   2026-11-09 修掉 MOCK 残留后在同一台机器上复验，拉取侧仍然是这三个数、14 次不涨；
>   但那次与这次的结论都**不能替 OPPO 背书**——OPPO 上手环曾经验出是不通的。
>
> 字段名必须是 **snake_case**，且 `sleeps` / `hr_samples` / `measures` 三个数组
> **必须始终存在**（无数据给 `[]`）—— 桌面端 `ShouhuanData` 对它们没有 `serde(default)`，
> 缺键会让整段 Snapshot 解析失败，表现为静默丢数据。

### 发现机制与降级

- 桌面优先绑定 `0.0.0.0:53317` 并 `join_multicast_v4` 加入组播组（接口地址通过「连 8.8.8.8 读取本机出站 IP」的技巧取得）。
- **绑定时显式开启 `SO_REUSEADDR`**：Rust 标准库的 `UdpSocket::bind` 在 Windows 上默认不共享端口，只要本机跑着 LocalSend 就会报 `WSAEADDRINUSE (10048)`，组播接收彻底失效。用 `socket2` 开启复用后可与 LocalSend 同机共存。
- **发送时显式设置 `IP_MULTICAST_IF`**：Windows 对组播有独立路由表，多网卡机器（尤其装了 WSL2、带 `172.25.x.x` 虚拟网卡）默认可能把宣告从虚拟网卡发出，手机所在的 WiFi 网段根本收不到。现已把出口钉到默认路由网卡（本机实测 `192.168.x.x`）。
- `fingerprint` 按「主机名 + 用户名」派生并进程内缓存，跨重启稳定；否则同一台电脑会被手机反复当成新设备，桌面端也认不出自己的宣告。
- 若组播端口仍无法绑定，会**退化为仅广播自身**（仍可宣告，但收不到手机的组播宣告）；此时只能等手机主动推送，请检查 `53317` 占用与防火墙。界面上**没有**手填 IP 的入口。
- 发现到的设备按 `fingerprint` 去重，每 2 秒刷新一次 `last_seen`。

### 自动同步（无需人工干预）

`src/lan.rs::start_auto_sync` 在启动时拉起后台线程：手机一旦组播上线，30 秒内视为在线并
立刻拉一次 `/snapshot`，之后每台设备最多每 60 秒拉一次。失败静默（手机没开 LAN 服务时
不会把日志刷屏），成功经 `SnapshotReceived` 归并落盘。顶栏「自动同步：开/关」可随时关闭，
状态持久化；「立即同步」按钮与托盘菜单则对**所有在线设备**立刻拉一次。

手机端 `shouhuan` 的默认模式是 `LAN`（`RelayConfig.mode` / `RelayPrefs`），并且带一条
一次性 `DataMigration`：早期版本落盘过 `relay_mode="mock"` 的设备，升级后第一次读配置时
会被迁成 LAN 并盖上 `relay_schema_version`，此后用户主动选回模拟会被保留。
所以老设备也是开箱即会组播宣告并开放 `GET /snapshot`，不需要手动切模式或填桌面地址；
gymbuddy 的 `lansync/` 同样默认开启。两处都要**重新构建并安装对应 APK** 才会在设备上生效。

### 状态报告推送（每 5 天一次）

桌面端每隔 **5 天**（界面可改 3 / 5 / 7 / 14 天）自动把「最近状态」推一次，
**同一份报告同时发到这台电脑和手机**：电脑弹一条系统通知，手机弹一条本地通知。
报告覆盖窗口内的四类数据：

| 板块 | 口径 |
| --- | --- |
| 😴 睡眠 | 有记录晚数、平均 / 最短 / 最长时长、平均分、深浅 REM 清醒构成、最近一晚起止时刻、较上一周期的变化 |
| 🏋️ 运动 | 训练天数 / 组数 / 总次数 / 总容量（kg）、常练部位与动作、爬楼次数与层数、HIIT 次数与时长 |
| ❤️ 心率 | 样本数与平均 / 最低 / 最高心率、测量次数（按手环 / 手机闪光灯分来源） |
| 💻 屏幕 | 有记录天数、总时长、日均时长、用得最多的应用 |

**数据只在本机汇总，不经过任何服务器**：报告由桌面端算好后，走局域网直接推给手机。

- 桌面 → Windows：`src/notify.rs` 用系统自带 PowerShell 调 WinRT toast
  （AUMID 用已注册的 `Microsoft.Windows.PowerShell`，免去给自己注册 AppUserModelID），
  失败退回系统气泡提示。
- 桌面 → Android：发现到的每台手机都会收到 `POST /api/health-motion/v1/report`，
  手机端按 `report_id` 去重后弹通知。**回执必须 echo 报告编号**才算「真的收到了」——
  只看 HTTP 200 会把「手机没实现这个端点」误判成已送达。
- 桌面自己也暴露 `GET /api/health-motion/v1/report`，手机错过推送可以主动来取。

**手机不在线不会丢报告**：没送达就留在待投队列里，每小时重试一次，直到某次送达为止。
「状态报告」页能看到上次推送时间、下次推送时间、投递结果、报告正文与历史记录，
也能点「立即推送一次」不等周期。

### 端口冲突的程序内处理

Windows 的动态端口范围可能被改成从 `1024` 起（本机即如此），于是任何进程都可能把
`18765` 当成出站连接的**本地临时端口**占住。此时 `bind` 会报 `WSAEADDRINUSE (10048)`，
旧版实现直接放弃，局域网服务整个不可用。现在全部在 Rust 进程内解决，不依赖 `netsh`
预留端口、改默认端口或任何部署脚本：

1. `src/lan.rs::bind_http_server` 按「持久化端口 → 向后最多 15 个」逐个尝试绑定；
   都占满就绑 `0.0.0.0:0` 让系统挑一个空闲端口。
2. 用 `tiny_http::Server::server_addr()` 读回**实际端口**写入 `ACTIVE_PORT`；
   组播宣告、`GET /info` 响应、界面显示都读它，不会再出现「宣告 18765、实际监听 18766」
   这种手机连错端口的情况。手机端本来就解析宣告里的 `port`，无需改动。
3. `ServerStarted(实际端口)` 事件把端口回写模型并落盘，下次启动直接以它为首选；
   顺延时日志会记一条 `warn` 说明换到了哪个端口。全部失败则 `ServerFailed` 把开关回退成「关」。
4. 服务未启动时**不广播**桌面宣告（避免手机推给一个没人听的端口），但组播接收仍常驻，
   所以「拉取」手机数据不受影响。
5. 快速「停止 → 启动」用 `SERVER_SLOT` 令牌保证旧线程立刻释放端口退出，不会两个服务并存。
6. 应用退出（`on_app_quit`）时调用 `lan::shutdown()`，停 HTTP 服务与发现线程、清空端口记录。

开机自启同样在程序内处理：版本化部署换目录后，`src/autostart.rs::refresh_if_stale`
在启动时把仍指向旧 `C:\workshop\vigorhub-<旧版本>\` 的 `Run` 条目重指到当前 exe；
**首次运行默认开启自启**（`needs_default_enable`：仅当「用户从未设置过」且「注册表没有条目」），
用户显式开关过之后不再自动改动；指向其它位置的自定义路径一律不动。

**旧版本实例退出**也在程序内处理：`src/instance.rs::retire_legacy_instances` 在启动最早期枚举
顶层窗口，找出 exe 名为 `vigorhub.exe` 或更名前 `health-motion.exe`、但路径与当前 exe 不同的
旧实例，向它的可见主窗口投递 `WM_CLOSE`，等它走完 `on_app_quit`（停 LAN / AW 线程、注销托盘）
退出后才继续读状态、开窗口；最多等 8 秒，超时只警告、**绝不 `TerminateProcess`**。
只依赖 Windows 标准消息，所以旧版本没带这段代码也能正常响应。因此无论 `just run`（debug）
还是 `just run-workshop`，都无需先手动从托盘退出旧版，也不会出现两个实例抢端口、托盘和
`state.json`。

### 从 health-motion 更名为 VigorHub（2026-11-09）

应用标识统一为 VigorHub：包名 / exe 名 `vigorhub.exe`、部署目录
`C:\workshop\vigorhub-<版本>`、数据目录 `%LOCALAPPDATA%\vigorhub\state.json`、
注册表 Run 值名 `vigorhub`、窗口标题 / 托盘提示 / 组播别名 / PE 版本信息里的产品名。

改名带来的三处兼容都在程序内自动完成，不需要外部脚本：

- **数据**：`src/store.rs` 在新目录还没有 `state.json` 时，把旧
  `%LOCALAPPDATA%\health-motion\state.json` 复制一份过来（旧文件保留不删），
  历史训练 / 睡眠 / 心率 / AW 游标不会清零，回滚旧构建也有原文件可用。
- **开机自启**：`src/autostart.rs::migrate_legacy_value` 把仍指向我们 exe 的旧
  `health-motion` Run 值迁成新值名再删旧值；只认自家 exe，不碰别人程序的同名值。
- **运行中的旧实例**：`src/instance.rs` 同时识别新旧 exe 名，新构建启动时会把还开着的
  `health-motion.exe` 一并优雅请走。

> **协议常量刻意不改**：`/api/health-motion/v1/*`、`{"app":"health-motion"}` 兜底响应和
> `health-motion|{host}|{user}` 指纹命名空间是手机端（shouhuan / gymbuddy）与 aw-qtui
> 同样硬编码的跨端契约，不是品牌名。改 URL 会立刻断掉局域网同步，改指纹前缀会让历史
> 数据被当成新数据重复合并。要连协议一起重命名，必须三端同时改并做数据去重迁移。

### ⚠️ Windows 防火墙

桌面 HTTP 服务（`18765`，端口被占用时顺延到 `18780`）和 UDP 组播（`53317`）默认会被 Windows Defender 防火墙拦截。按程序放行（「允许 vigorhub.exe」）只对那一个 exe 路径生效，版本化部署每次换目录都会再次弹窗并要管理员权限。

现在改成**按端口放行**：打开「设置 → 防火墙放行」，点一次「放行（仅一次）」并在 UAC 里确认即可。它会写入两条入站规则（TCP `18765-18780`、UDP `53317`，所有网络配置文件），规则与程序路径无关，以后换多少版本都不会再询问。

> 也可以手动在「防火墙 → 高级设置 → 入站规则」按同样端口建规则；不需要再为每个 `vigorhub.exe` 单独放行。

> 仅需在**桌面所在电脑**放行入站；手机端作为客户端 / 推送方通常不需要额外放行。手机与桌面需处于**同一 WiFi / 子网**。

---

## 使用前准备

> **主路径（LAN 自动同步）不需要任何 ADB 设置，也不需要记 IP**：手机与电脑在同一 WiFi、
> 手机端 app 是新版（默认 LAN 模式）即可自动发现并同步。首次使用只需在防火墙放行
> `vigorhub.exe` 入站（见上文「Windows 防火墙」）。
>
> 手机端「默认 LAN」改动在 `shouhuan` 仓库（`RelayConfig.mode = RelayMode.LAN`、
> `RelayPrefs` 读取时默认 LAN）；gymbuddy 的 `lansync/` 也已默认开启，且 manifest 必须带
> `android:usesCleartextTraffic="true"`（Android 9+ 默认禁明文，否则主动推送发不出去）。
> 两者都要重新构建安装对应 APK 才生效。

以下步骤**仅用于可选的 WiFi ADB 补充链路**（用来拉 gymbuddy 训练数据；手环数据走 LAN 已足够）：

1. **安装 Android Platform-Tools**（含 `adb`），并把其 `platform-tools` 目录加入系统 `PATH`；或保持默认安装位置，程序会自动在常见路径查找 `adb.exe`。
2. **手机开启「无线调试」**（开发者选项内）。
3. **首次用 USB 激活**（仅需一次）：
   ```bash
   adb tcpip 5555
   ```
   之后拔掉线也能 WiFi 连接。
4. **不需要记手机 IP** —— 程序从组播发现结果里自动带入，界面上也没有输入框。

> ADB 链路需要读取**调试版** App 的私有数据，release 版可能无法通过 `run-as` 读取；
> LAN 链路没有这个限制。ADB 不可用时只记一条 `warn`，不影响局域网同步。

---

## 构建与运行

需要 Rust 工具链（建议 stable）与 Windows + 显卡驱动（GPUI 走 wgpu/DirectX）。

项目使用 [`just`](https://github.com/casey/just) 作为任务运行器（类 `make`）：

```bash
just build              # 构建（debug）→ target/debug/vigorhub.exe
just run                # 构建并运行
just test               # 运行数据层单元测试
just test-widgets       # 桌面组件验收（需先 just run；真实鼠标拖动 / 持久化 / 真 Win+D）
just reset-widget-pos   # 把两张卡恢复默认位置（1203,383 / 1880,70）
just perf               # 桌面组件性能采样（空闲 CPU / 内存 / GPU），口径见 docs/PERFORMANCE.md
just clean              # 清理 target/
just icon               # 重新生成应用图标（app.ico / tray.rgba / icon-256.png）
just release            # 优化构建 → target/release/vigorhub.exe
just bump-version       # 把 Cargo.toml 的 patch 版本号 +1
just deploy             # PATCH +1 → release 构建 → 部署到 C:\workshop\vigorhub-<版本>
just run-workshop       # 启动 C:\workshop 下版本号最新的那份（不重新构建）
```

也可以直接用 cargo：

```bash
cargo build
cargo run
cargo test
```

### deploy

`just deploy` = 把 release 构建产物发布到**带版本号的目录**
`C:\workshop\vigorhub-<版本>\vigorhub.exe`：每次把 `Cargo.toml` 的 patch 位 +1
（例如 `0.1.5 → 0.1.6`），用新版本构建，再拷进同名目录。只发布二进制，不启动程序、
不碰 `%LOCALAPPDATA%` 里的用户数据；`target/release` 里的产物保留（是拷贝不是剪切，
与其它应用一致）。`deploy-workshop` 是保留的旧命令名，等价于 `just deploy`。

与其它 Windows 应用（`slidetrace` / `aura` / `flowtary` / `taskinformer`）保持同一套约定：

1. **构建前**先推进 `Cargo.toml` 的 patch 版本号（`0.1.0 → 0.1.1`）——版本号是编译期常量，
   被 `winresource` 写进 PE 的 `FileVersion`。若「先构建、再 bump、再拷贝」，目录名会与
   exe 内嵌版本对不上，回头分不清哪个目录是哪个构建。
2. `cargo build --release`（`Cargo.lock` 里根包版本由 cargo 自行更新，不能用 `--locked`）。
3. 拷贝到 `C:\workshop\vigorhub-<版本>\vigorhub.exe`，随后自检：
   - exe 内嵌 `FileVersion` 必须等于目录名版本（纯读 PE 资源，不启动进程）；
   - exe 的 mtime 必须晚于 `Cargo.toml`，防止「压根没重新构建」就照旧拷贝。

二进制放在版本化目录，用户数据仍写在 `%LOCALAPPDATA%\vigorhub\state.json`，
两者互不影响，替换构建不会动到数据。`C:\workshop` 已存在且当前用户可写，无需管理员权限。

部署脚本**只负责发布二进制与自检**，不碰注册表、不改端口、不调 `netsh`。版本化目录换路径后
的开机自启校正由程序启动时自己完成（见上文「端口冲突的程序内处理」）。

---

## 使用步骤

1. 启动应用。**首次运行会自动开启开机自启**，无需手动设置（不想要就在顶栏关掉，之后不会被改回来）。
2. 手机端 app（新版，默认 LAN 模式）与电脑连同一 WiFi。顶栏「自动发现」会从「等待手机上线…」变成「已发现 N 台设备」，后台随即自动拉取数据——**不用点按钮、不用填 IP**。
3. 想立刻刷新就点「立即同步」（或托盘右键 → 立即同步）；「自动同步：开/关」控制后台定时拉取。
4. 左侧分组导航切换页面：**数据**（概览 / 数据图表 / 训练记录 / 手环数据 / 使用数据）、**推送**（状态报告）、**连接**（局域网 / 同步日志）、**系统**（设置）。
5. **局域网**标签页可启停桌面 HTTP 伴随服务器、查看已发现设备，并对单台点「拉取」。
6. 数据自动落盘，下次打开直接回显，无需重新同步。

---

## 多视图图表仪表盘

「图表」页顶部有两组切换器（视图 / 范围），选中态高亮：

| 视图 | 内容 |
| --- | --- |
| **总览** | 训练次数 / 训练天数 / 平均睡眠小时 / 平均睡眠分 / 日均心率等 KPI，最近一晚时长与起止时刻，睡眠小时趋势、训练柱状图、睡眠阶段占比 |
| **趋势** | 训练次数、睡眠小时、日均心率、睡眠评分四条折线（带面积）＋ 每周训练汇总柱状 |
| **分布** | 睡眠阶段堆叠占比、心率区间直方图、训练部位 / 动作 Top 8、睡眠评分分布、心率测量来源占比 |
| **日历** | GitHub 风格热力图：训练日历与睡眠日历，每列一周、颜色深浅表示强度 |
| **明细** | 每晚睡眠（时长小时 + 起止时刻 + 各阶段小时 + 评分）、训练记录、心率测量表格 |

时间范围可选 **7 / 14 / 30 天 / 全部**（全部最多 180 个自然日）。折线用 GPUI 的
`canvas` + `PathBuilder` 绘制，柱状 / 堆叠占比 / 热力图用普通 `div` 拼；通用组件集中在
`src/ui/charts.rs`，按自然日聚合与五个视图在 `src/ui/dashboard.rs`。

**睡眠显示口径**：手机端 `bed_minutes` / `wake_minutes` 是「当天第几分钟」的**时刻**而不是时长，
`SleepNight::range_label()` 会把跨天算进去，显示成 `11-06 23:10 → 11-07 07:00`；
时长一律由 `total_minutes` 换算成小时（`7.8 小时`），界面不再出现「睡眠 / 分钟」。

---

## ActivityWatch 使用数据接入

「使用」页展示**应用使用数据**（屏幕时间），来源有两路：

| 来源 | 链路 | 说明 |
| --- | --- | --- |
| **桌面 · 推送** | aw-qtui 内嵌 vigorhub relay 聚合本机 aw-server 后，`POST /api/health-motion/v1/push` 推送（`Snapshot.aw` 字段，`lan.rs::merge_snapshot` 全量替换合并） | 在 aw-qtui「同步 → VigorHub」标签页开启；推送带的是**本次触达的那几天**，全量语义，重复推送/重试不会把时长算重 |
| **桌面 · 被拉取** | aw-qtui 的 `VigorHubPeer` 以 `device_type="aw"` 往同一个组播组宣告，并暴露 `GET /api/health-motion/v1/snapshot`；桌面发现后每 60 秒自动拉一次 | 报的是**已持久化的全量累计表**（所有天），所以桌面端重启后不用等推送就能补齐。监听 `0.0.0.0` + 系统分配端口，本机回环与局域网其它 AW 主机走同一条代码 |
| **手机 ActivityWatch** | `src/aw.rs` 对每台在线 adb 设备执行 `adb forward tcp:3560x tcp:5600`，再读同一个 REST API | 手机需安装并运行 ActivityWatch 安卓版（`dev.pt123123.awandroid`）；USB 或无线调试均可。**它的内嵌服务器只在主界面启动后才监听**（`startServerTask` 全仓只有一个调用点），没打开 App 时桌面会出一条点名序列号、让你去打开 App 的 warn 后跳过 |

推送与被拉取两条路报的是同一份聚合表，不会各算一套；两者都归一化为 `usage` 数组
（`%LOCALAPPDATA%\vigorhub\state.json`），按 `(day, source, app)` 替换合并，所以互相覆盖也不会算重。

`source` 默认是 `desktop`，aw-qtui 设置页里可以改（`vigorhub/sourceLabel`），留给「局域网里
不止一台 AW 主机」的情况。**只有一台时别改**：`(day, source, app)` 是替换键，
换标识会让同一天的数据另起一份、总量算重。

数据一律经 aw-qtui 中转，VigorHub **不直连 aw-server**：这样 VigorHub 不必与 aw-server
同机部署，也与手环/手机链路保持同一套「设备暴露快照、桌面发现并归并」的模型。

聚合口径与幂等：

- 只统计 `currentwindow` 桶（应用窗口），用 `afkstatus` 桶把「人离开」时段裁掉，
  剩下的是**有效使用时间**（不是开着就算）。
- 手机端没有 `afkstatus` 桶，睡眠推算改看 `currentwindow` 事件之间的**夜间空档**：
  最后一次用手机 ≈ 入睡、早上第一次用手机 ≈ 起床，这段「睡觉没在用手机」的时间
  会落成 `screen_days`（`kind = "phone-idle"`），与手环睡眠一起画在概览钟面上；
  手机空档优先于电脑熄屏（电脑白天离开工位也会产生长段，容易误判成睡眠）。
- 事件按**本地日（东八区）× 来源 × 应用**累计秒数，只存聚合，不存原始事件。
- 桌面（推送与被拉取）：`model.rs::merge_usage_full` 按 (day, source, app) **替换**为对方
  的全量累计，天然幂等——旧直连拉取残留、推送重试、推端游标重置都会被下一次
  全量数据校准回正确值，不会重复累计。
- 手机（拉取）：每个桶维护事件 `id` 游标（`aw_cursors`），增量拉取、重复轮询
  **不会重复累计**；首次接入只回溯最近 30 天历史。
  一次拉取会按闭区间 `end` **往回翻页到底**（不是只取最新一页），同毫秒并列事件按 `id`
  去重；撞 40 页上限会出一条 warn，不会静默把中间那段跳过去。
- 手机每 5 分钟自动轮询一次；顶栏「立即同步」也会立即触发一轮。
- 「使用」页包含：今日使用 / 近 7 天日均 / 今日最常用应用 / 数据源数，
今日使用时间轴碎片图（按应用时长占比拼成的彩色碎片带，仿 ActivityWatch Timeline 视图）、
近 14 天每日时长、今日与近 7 天 Top 应用、按设备（桌面 vs 手机）分布。
概览页只放图像：最近几晚的睡眠钟面（薄荷扇形 = 手环，内圈蓝弧 = 设备活动推算的入睡 / 醒来：优先用手机「最后一次用手机 → 早上第一次用手机」的夜间空档，没有手机数据才退回电脑熄屏；悬停显示两组具体时刻与时长）、胸 / 背 / 腿等部位的训练日历（月份 + 星期 + 格子日期，练过的那天按部位涂色）、各部位上次训练是几天前；不展示明细表格、评分与累计总数。

手机未安装 AW 安卓版、或装了但没打开（内嵌服务器没监听）时，这一路会跳过该设备，
但**不再静默**：日志里有一条点名 adb 序列号、说明原因并让你去打开 ActivityWatch 的 warn，
不影响桌面数据。装好并打开后无需配置，程序每轮轮询都会自动探测并接入。桌面侧需要 aw-qtui 在运行
（其「同步 → VigorHub」标签页可看推送状态、手动立即同步，以及被拉取半边的监听端口、
组播组与最近一次被拉取时刻）。

> **接入现状（2026-11-09）**：`VigorHubPeer` 与桌面端的 `aw` 发现逻辑都已实现并钉门
> （本仓库 `cargo test` 84/0；aw-qtui `just peer-selftest` 48 条 PASS、control + 2 mutant
> 三臂 `GATE_PASS`），跨进程也真的跑通过——运行中的 hub 自己发现并拉到了自测起的 AW 对端。
> 两端已装机（aw-qtui 0.1.44 / hub 0.1.5），组播里能同时看到本机的 `desktop:18765` 与
> `aw:37644` 两条宣告，hub 每 60 秒拉一次 aw 对端，用量已按 `desktop` 来源归并进
> `state.json`（126 行）；界面上的设备卡片没有截图复核。
> 另一台电脑的 AW 主机仍未验。详见
> [docs/evidence/2026-11-09-aw-peer/](docs/evidence/2026-11-09-aw-peer/) 与
> [docs/evidence/2026-11-09-deploy/](docs/evidence/2026-11-09-deploy/)。

## 系统托盘与开机自启

- **托盘图标**：应用启动后在 Windows 通知区显示「深色圆角方块 + 心电波形」图标（与 exe 图标同一套图案，像素由 `assets/tray.rgba` 编译进二进制）。右键菜单包含：
  - **显示窗口 / 隐藏窗口**：切换主窗口（隐藏即最小化到任务栏）。
  - **立即同步**：无需打开窗口，自动对所有已发现设备触发一次拉取。
  - **退出**：真正退出应用并移除托盘图标。
- **开机自启（默认开）**：首次运行时程序自动在注册表
  `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run` 写入
  `vigorhub` 条目（值为当前 exe 完整路径），并把「用户已配置」标记落盘。
  界面右上角的 **「开机自启：开/关」** 按钮可随时关闭；一旦用户显式设置过，
  后续启动一律尊重该选择，绝不会悄悄改回「开」。开关状态启动时按注册表实际值回显。
  部署到新的版本化目录后，程序**启动时自己**检测该条目：若已开启且指向旧的
  `C:\workshop\...` 路径，就重指到当前 exe（日志记一条 `ok`）；指向其它位置的自定义路径不动。
  这一步不需要部署脚本或外部命令。

---

## 界面设计与应用图标

![应用图标](assets/icon-256.png)

**「深空玻璃」设计系统**：界面按「窗口底 → 侧栏 / 顶栏 → 卡片 → 悬停」四层表面递进，
底色近黑略带蓝紫，主色为薄荷青（在线 / 健康）与电光蓝（数据 / 操作）。所有颜色、圆角与间距
集中在 `src/ui/theme.rs`（统一写 `rgb(theme::XXX)`），可复用积木集中在 `src/ui/components.rs`：
卡片、页面标题区、状态胶囊、真开关、分段控件、表格行、空状态、KPI 卡。图表组件在
`src/ui/charts.rs`，八个页面在 `src/ui/app.rs` 里统一按「眉标 → 大标题 → 说明 → 卡片内容」组装。
主按钮用 GPUI 原生线性渐变，侧栏选中态是淡蓝底 + 薄荷竖条（不再是整块亮色）。

GPUI 在 Windows 上按系统外观绘制原生标题栏，因此额外用 `src/dark_titlebar.rs` 调用
`DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)` 强制暗色，浅色系统下也不会顶一条亮标题栏。

**图标分三条独立链路，别混在一起**：

| 位置 | 资源 | 生效方式 | 谁在读 |
| --- | --- | --- | --- |
| exe 文件本身 | `assets/app.ico` | `build.rs` + `winresource` 编进 PE 资源 | 资源管理器、任务管理器、任务栏、Alt-Tab |
| 系统托盘 | `assets/tray.rgba`（32×32 原始 RGBA） | `include_bytes!` 编进二进制 | 运行时通知区 |
| 界面侧边栏 | `assets/icons/*.svg` | `src/ui/assets.rs` 内嵌为 GPUI `AssetSource` | 窗口里的 logo、7 个导航项与同步按钮图标 |

- `assets/app.ico` 由 `src/bin/make_icon.rs` 用 **Rust** 绘制（`cargo run --bin make_icon`）：深色圆角方块 + 青绿→蓝渐变心电波形，导出 16 / 24 / 32 / 48 / 64 / 128 / 256 七个尺寸（小尺寸 DIB、256 PNG）。PNG 用 `flate2` 的 zlib 流编码，不需要 Pillow，也不需要任何外部工具。
- 改图案后跑 `just icon`（或 `cargo run --bin make_icon`）重新生成；`just release` / `just deploy` 会在构建前自动刷新，避免「改了绘制代码、exe 里却还是旧图标」。
- exe 图标是**构建期静态资源**，运行期 API 改不了它。核验是否真内嵌：`just verify-icon`（`tools/verify_icon.ps1`，纯解析 PE 资源目录，列出 `RT_GROUP_ICON` / `RT_ICON` 条目与尺寸）。
- 侧边栏 SVG 由 GPUI 渲染成 alpha 遮罩后用 `text_color` 上色，选中态可直接换色；SVG 里画什么颜色无所谓，只取形状。

---

## 数据存储

- 位置：`%LOCALAPPDATA%/vigorhub/state.json`
- 内容为归一化后的全部数据（JSON），**仅存于本机**。
- 该文件已被 `.gitignore` 排除，不会进入版本库。

---

## 支持的数据结构

### gymbuddy（`fitness_data.json`）
包裹在 `{ "app", "ts", "keys": { ... } }` 中：

| 模块 | 内容 |
| --- | --- |
| `fitness_records_v5.records` | 训练记录（动作 / 部位 / 组数 / 重量 / 休息 / 备注） |
| `fitness_notes_v1` | 笔记 |
| `fitness_hiit_v2.sessions` | HIIT 课程 |
| `fitness_stair_v2.sessions` | 爬楼 |

### 手环（DataStore protobuf，值为 CSV 字符串）
| 键 | 列 |
| --- | --- |
| `sleep_history` | `epochDay,totalMinutes,score,bedMinutes,wakeMinutes,deepMinutes,lightMinutes,remMinutes,awakeMinutes` |
| `heart_rate_series` | `atMillis,bpm` |
| `measure_history` | `bpm,finishedAtMillis,durationSec`（手环 BLE，**固定 3 列，别加列**） |
| `ppg_measure_history` | `bpm,finishedAtMillis,durationSec,quality`（手机闪光灯 PPG，独立 key） |
| `device_name` / `device_mac` | 普通字符串 |

> PPG 记录刻意另开一个 key：`measure_history` 的列数是跨端契约，给它追加一列来源
> 会让旧版解析把新记录整行丢掉。桌面端 `sources/shouhuan.rs` 读两个 key 后合并成
> 一条带 `source` 的时间线，UI 再逐条标注。

---

## 开发

```
src/
├── main.rs            # 入口：建窗口 / 托盘 / 默认自启 / 启动后台自动同步
├── model.rs           # 归一化数据模型、去重合并、睡眠小时与起止时刻、日期换算
├── adb.rs             # WiFi ADB 传输层（仅作 gymbuddy 补充链路）
├── datastore.rs       # 手写 protobuf 解码器（PreferenceMap）
├── autostart.rs       # 开机自启（默认开启决策 + 注册表 Run 键 + 路径校正）
├── instance.rs        # 单实例升级握手（旧版本实例优雅退出）
├── tray.rs            # 系统托盘（图标 / 菜单 / 跨线程调度主窗口）
├── lan.rs             # 局域网同步（组播发现 + HTTP 伴随服务器 + 自动同步 + 端口顺延）
├── sources/
│   ├── gymbuddy.rs    # 解析 fitness_data.json
│   └── shouhuan.rs    # 解析手环 DataStore CSV
├── store.rs           # 本地 JSON 持久化
├── sync.rs            # WiFi ADB 补充同步编排
├── proc.rs            # 子进程启动规矩（Windows 下 CREATE_NO_WINDOW，不弹控制台窗口）
├── widget.rs          # 桌面组件引擎：独立进程、N 窗口、GPU 渲染、拖动、持久化、owned window
├── widget_skins.rs    # 皮肤注册表：尺寸/默认位置/标题点击区/绘制（新增组件只改这里）
├── widget_layout.rs   # 组件数据层：AppModel → WidgetSnapshot（纯函数、可单测）
├── widget_host.rs     # 主程序侧：拉起 / 回收 / 残留清理 vigorhub-widget.exe
├── ipc_host.rs        # 隐藏 IPC 窗口：托盘后台模式下双击/组件标题按需唤出界面、旧实例升级退出
├── bin/
│   ├── make_icon.rs   # 构建期工具：生成 app.ico / tray.rgba / icon-256.png（Rust 实现）
│   └── widget_main.rs # vigorhub-widget.exe 入口（小组件独立进程）
└── ui/
    ├── app.rs         # 主界面（分组侧栏 / 顶栏状态与开关 / 八个页面 / 图表入口）
    ├── components.rs  # 设计系统：卡片 / 标题 / 胶囊 / 开关 / 分段控件 / 表格 / 空状态
    ├── charts.rs      # 通用图表（折线 canvas / 带轨道条形 / 堆叠占比 / 热力图 / KPI 卡）
    ├── dashboard.rs   # 多视图仪表盘（5 视图 × 4 范围 + 按自然日聚合）
    ├── theme.rs       # 深空玻璃配色常量、语义色、渐变端点与视觉尺度
    ├── assets.rs      # 内嵌 SVG 图标资源
    └── text_input.rs  # 通用单行输入框（手填 IP 已移除，组件保留备用）
```
tools/
├── deploy_workshop.ps1 # 版本自增 / 版本化部署 / PE 版本与子系统核对（PowerShell，只发布二进制）
├── verify_icon.ps1     # 解析 PE 资源目录，核验 exe 内嵌图标（PowerShell）
├── test_widgets.ps1    # 桌面组件验收：双进程/几何/命中/真实拖动/持久化/真 Win+D（纯 ASCII）
├── probe_wind_latency.ps1 # Win+D 过渡期卡片的可见性/命中时间线（排查消失闪烁）
├── measure_widget_perf.ps1 # 采样主/组件进程的空闲 CPU、内存、线程/句柄与 GPU 引擎占用
├── measure_widget_startup.ps1 # 启动延迟：exe 启动 → 两块卡片可见（ms）
└── restore_widget_pos.ps1 # 把两张卡恢复默认位置（测试挪乱后用）
build.rs                 # 构建期把 app.ico 与版本号写进 exe 资源
justfile                 # 任务运行器：build/run/clean/test/test-widgets/icon/release/bump-version/deploy/run-workshop/verify-icon

> **整条构建与发布链路不依赖 Python**：图标生成是 Rust（`src/bin/make_icon.rs`），
> 部署与核验脚本是 PowerShell（Windows 自带）。机器上没装 Python 也能完整发布。

运行 `cargo test` 当前有 131 个单元测试，覆盖数据解析、去重合并、睡眠小时/跨天时刻格式化、
端口顺延、自动同步限频、默认自启决策、推送来源归属、组播宣告筛选（`aw` / `phone` 收、
`desktop` 与自身指纹丢）、跨仓库指纹命名空间、真 socket 拉取 AW 快照、
AW 事件分页翻页（闭区间 `end`、同毫秒并列按 id 去重、页数上限告警不静默）、
图表组件与按自然日聚合逻辑、图标绘制与 PNG / DIB / ICO 编码、小组件皮肤视图
（热力分级 / 分期条宽 / 近 3 晚 / 时间口径）与按皮肤 id 的位置存档迁移。
另有 1 条 `#[ignore]` 真机门：设 `AW_PROBE_BASE=http://127.0.0.1:35600` 后
`cargo test --offline real_device -- --ignored --nocapture`，只读不写。
真机验证的一手数字与复现命令在 [docs/VERIFICATION.md](docs/VERIFICATION.md)；
桌面组件的空闲 CPU / 内存 / GPU 与 Win+D 行为基线见
[docs/PERFORMANCE.md](docs/PERFORMANCE.md)。

---

## 隐私说明

- 所有数据**仅保存在本机** `%LOCALAPPDATA%/vigorhub/state.json`，不会上传、分享或转发。
- 代码仓库不包含任何真实健康数据（已被 `.gitignore` 排除），也不包含个人用户名 / 路径等硬编码信息（`adb.exe` 路径按当前用户环境变量推断）。
- 真机验证的原始 dump（完整快照、`state.json`、无障碍树）放在 `docs/evidence/<日期>/raw/`，
  该子目录被 `.gitignore` 整条排除，只留本地；入库的只有脱敏后的汇总数字与诊断输出。

---

## 已知限制

- 日志与「最近同步」时间使用 UTC，对中国用户会比本地时间早 8 小时（后续可引入本地时区）。
- 需要读取**调试版** App 的私有数据；release 版可能无法通过 `run-as` 读取。
- 主要在 Windows 上测试；GPUI 为跨平台框架，但当前面向 Windows 桌面使用。
- **托盘「隐藏窗口」** 调用的是 GPUI 的「最小化」（`minimize_window`），窗口仍会停留在任务栏；GPUI 0.2.2 未暴露真正隐藏窗口的 API，故未做「关闭即最小化到托盘」。
- `deploy` 每次会递增 patch 版本号并提交到版本化目录；旧目录不会自动清理，长期频繁部署会累积多份 exe。
