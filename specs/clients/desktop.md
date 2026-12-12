# 桌面端客户端交互与表面规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](../README.md) · [core.md](../core.md) · [adapters.md](../adapters.md) · [transport.md](../transport.md) · [protocol.md](../protocol.md) · [cli.md](./cli.md)

## 1. 概述与职责边界

本规范定义 OmniDrop 桌面端客户端（`DeviceKind = desktop`，客户端类别 `ClientKind = desktop`）的表面架构、功能挂载边界、多协议交互流程、断线重连恢复语义、错误提示映射与文案约束。

桌面端客户端遵循以下架构不变量：

- **无独立领域状态机**：桌面端仅作为本地运行时引擎的原生表现与交互层，所有设备发现、协议适配器状态检测、信任校验、传输生命周期与网页会话状态均由本地运行时驱动；客户端通过控制 API 提交意图，通过订阅有序事件流渲染界面。
- **能力驱动的多协议界面适配**：本地运行时通过可插拔协议适配器架构同时支持 OmniDrop 协议（`omnidrop`）与 `localsend`、`quick_share`、`airdrop` 互通协议（见 [adapters.md](../adapters.md)）。桌面端严格以运行时返回的 `ProtocolAdapterState`、`AdapterDirectionSupport` 与 `ProtocolAdapterCapabilities` 为准动态渲染协议入口、能力预检提示与配置控件，严禁在界面层假设所有协议能力等价，亦严禁弱化第三方协议的强制人工确认边界。
- **常驻轻量化交互**：默认以菜单栏 / 系统托盘常驻后台保持接收可达性与快捷投递能力，关闭主窗口不终止本地运行时。
- **单实例运行时托管与 CLI 协同**：桌面端默认托管本机唯一本地运行时（`RuntimeOwnerKind = desktop`）并暴露受同用户保护的本地 IPC 端点供命令行客户端附着共享；当后台守护进程（`daemon`）已持锁运行时，桌面端以客户端身份附着协同而不争抢锁（详见第 3.7 节与 [cli.md](./cli.md)）。
- **平台无关表述**：本规范仅通过操作系统通用角色（菜单栏 / 系统托盘、悬浮窗口、主窗口、系统通知、系统文件管理器、系统剪贴板、全局快捷键、默认浏览器、系统权限设置）描述交互契约，不绑定任何具体编程语言、界面框架或特定操作系统接口。

---

## 2. 表面模型与声明式功能挂载

### 2.1 桌面端表面定义

桌面端严格划分为六类交互表面，各自承担独立窗口角色与生命周期，避免高风险安全告警或配置项泄漏至轻量悬浮区：

| 表面标识 | 名称 | 窗口角色与生命周期 | 关闭与失焦语义 |
| --- | --- | --- | --- |
| `tray` | 菜单栏 / 系统托盘 | 随桌面端常驻的全局图标与轻量弹出面板（单实例），展示本机状态、协议适配器摘要与高频动作。 | 点击外部或完成动作后自动收起面板；图标与后台服务保持常驻。 |
| `drop_shelf` | 悬浮投放架 | 置顶无遮挡的轻量悬浮暂存区（单实例），支持跨窗口拖拽装配待发条目、按设备切换发送协议并执行发送前能力预检。 | 无暂存草稿时自动隐藏；存在未提交 `draft` 时保持可见或折叠至屏幕边缘角标，防止误丢暂存项。 |
| `main_window` | 主窗口 | 标准可调整尺寸的管理窗口（单实例），划分为**持久导航栏**、**主舞台区**（含按需展开的详情分栏）与**底部状态栏**。 | 关闭窗口仅隐藏至后台，不中断多协议发现、在途 `Transfer` 或活动 `WebSession`。 |
| `incoming_prompt` | 入站要约提示 | 面向入站 `Transfer` 的系统通知与锚定确认卡片（可叠加排队，受并发上限约束），展示来源协议徽章与必要核验信息。 | 决策完成、发送端撤回或超过 `expires_at` 时自动消失。 |
| `modal` | 模态对话框 | 独立于持久导航栏的高聚焦交互层，仅用于 `omnidrop` 配对核验、网页会话二维码托管、手动地址探测、第三方接收端 PIN 输入及密钥失配强阻断告警。 | 普通模态支持显式取消关闭；`trust.key_mismatch` 安全告警禁止点击空白处关闭，必须完成显式决策。 |
| `settings` | 设置视图 | 挂载于 `main_window` 独立导航页或独立偏好窗口，集中管理身份名称、协议适配器启停与 PIN 保护、接收策略、路径与网络边界。 | 修改即时提交至 `adapter.set_enabled`、`settings.update` 或 `identity.update_display_name`，校验失败就地提示。 |

#### `main_window` 持久框架与舞台结构

```mermaid
flowchart LR
    subgraph MainWindow["main_window（主窗口）"]
        Nav["持久导航栏：附近与设备 · 传输与历史 · 网页会话 · 设置"]
        subgraph Stage["主舞台区（单栏 / 列表-详情分栏）"]
            List["主列表 / 网格视图"]
            Detail["按需展开的详情侧栏：条目明细 / 设备与协议详情"]
        end
        StatusBar["持久底部状态栏：本机名称 · 可发现状态 · 协议适配器与通道/权限提示"]
    end
    Nav --> Stage
    Stage --> StatusBar
```

- **持久框架（Chrome）与模态分离**：导航栏与底部状态栏在主窗口内始终稳定可见；配对二维码、网页会话接入审批、发送前 PIN 输入、密钥失配阻断告警等短生命周期强交互任务统一进入 `modal`，不占据导航项。
- **分栏布局与持久化**：主舞台支持紧凑单栏与左右列表-详情分栏（窗口宽度充足时自动或按用户偏好展开），切换视图时实时响应且仅在本地持久化窗口尺寸与分栏偏好，不写入领域配置。

### 2.2 声明式功能挂载矩阵（Feature Placement Matrix）

下表显式声明每项功能允许挂载的表面（**主挂载** = 完整交互入口；**快捷入口** = 轻量摘要或触发器；**仅限模态** = 必须以模态呈现；**—** = 禁止挂载）：

| 功能域 | `tray` | `drop_shelf` | `main_window` | `incoming_prompt` | `modal` | `settings` |
| --- | --- | --- | --- | --- | --- | --- |
| 拖拽多条目暂存、单次协议切换与能力预检（`draft`） | 快捷入口（唤起） | **主挂载** | 快捷入口（拖入发送与协议选择） | — | 快捷入口（PIN 输入） | — |
| 发起单次剪贴板快照发送 | **主挂载** | 快捷入口（粘贴入架） | 快捷入口 | — | — | — |
| 快捷切换附近可见性（`discoverable`，覆盖全部已启用协议） | **主挂载** | — | 快捷入口（状态栏） | — | — | **主挂载** |
| 协议适配器状态与互通配置（`adapter.list` / `adapter.set_enabled` / `protocol_configs`） | 快捷入口（协议摘要与异常指示） | — | 快捷入口（状态栏摘要与跳转） | 快捷入口（第三方协议停用跳转） | — | **主挂载** |
| 附近在线设备（多协议聚合）与离线已信任设备视图 | 快捷入口（在线数） | 快捷入口（目标与协议选择器） | **主挂载** | — | — | — |
| 手动输入 `host:port` 探测对端（仅 `omnidrop`） | — | — | 快捷入口（触发） | — | **仅限模态** | — |
| 在途传输进度与取消 | 快捷入口（汇总与取消） | 快捷入口（提交后回执） | **主挂载** | — | — | — |
| 传输历史检索、定位文件、复制文本与清理 | — | — | **主挂载** | — | — | 快捷入口（保留上限） |
| 入站要约人工确认、验证码核对与单次目录/冲突策略覆写 | — | — | 快捷入口（待处理列表） | **主挂载** | — | — |
| 二维码 / 短码设备配对与 SAS 核验（仅 `omnidrop`） | 快捷入口（发起） | — | 快捷入口（发起） | — | **仅限模态** | — |
| 设备信任级别调整与解除钉扎（`TrustRecord`，仅 `omnidrop`） | — | — | **主挂载** | — | 快捷入口（失配重置） | — |
| 密钥不匹配安全阻断告警（`trust.key_mismatch`，仅 `omnidrop`） | 快捷入口（红点警示） | — | 快捷入口（设备标红） | — | **仅限模态** | — |
| 免安装网页会话创建、二维码展示与访客审批（仅 `omnidrop`） | 快捷入口（一键创建） | 快捷入口（发送至网页） | **主挂载**（会话列表） | — | **仅限模态**（二维码与审批） | 快捷入口（总开关） |
| 身份名称、接收目录、接收/冲突策略与中继配置 | — | — | — | — | — | **主挂载** |

---

## 3. 核心交互工作流与协议绑定

### 3.1 悬浮投放架（`drop_shelf`）

`drop_shelf` 面向跨窗口连续整理与快速定向投递，将“装配内容”与“决定目标及协议”解耦：

```mermaid
flowchart TD
    Trigger["触发唤起：拖拽内容至边缘 / 全局快捷键 / tray 点击"] --> Empty{"当前是否存在活动 draft ?"}
    Empty -- "否，首次放入内容" --> Create["调用 transfer.create_draft(items, target_protocol?)"]
    Empty -- "是，继续拖入、移除条目或调整协议" --> Update["调用 transfer.update_draft(transfer_id, add_items?, remove_item_ids?, target_protocol?)"]
    Create --> Staged["展示批次摘要：item_count · total_bytes · 条目列表 · 目标设备与协议选择器"]
    Update --> Staged
    Staged --> Action{"用户动作"}
    Action -- "选择在线/已信任设备并选定协议" --> Precheck{"按所选协议执行 ProtocolAdapterCapabilities 预检"}
    Precheck -- "不满足（如不支持目录或纯文本）" --> WarnCap["就地警告/拦截发送（ADAPTER_CAPABILITY_UNSUPPORTED），引导切换协议或移除条目"]
    Precheck -- "通过" --> SubmitPeer["调用 transfer.submit_draft(transfer_id, { peer_device_id }, protocol?, preferred_channel?, verification_pin?)"]
    SubmitPeer --> PinCheck{"是否返回 ADAPTER_PIN_REQUIRED / ADAPTER_PIN_INVALID ?"}
    PinCheck -- "是" --> PinModal["弹出 PIN 输入 modal，收集 verification_pin 后重试提交"]
    PinModal --> SubmitPeer
    PinCheck -- "否，进入 offering" --> Progress["显示协议/通道、核验码（如有）与进度摘要，或移交 main_window / tray"]
    Action -- "选择已配对 WebSession（仅 omnidrop）" --> SubmitWeb["调用 transfer.submit_draft(transfer_id, { web_session_id })"]
    Action -- "点击“分享给浏览器”（仅 omnidrop）" --> CreateWeb["确保草稿未锁定第三方协议后调用 web_session.create(mode=send_to_web, preset_transfer_id=transfer_id)"]
    Action -- "点击清空 / 取消" --> CancelDraft["调用 transfer.cancel(transfer_id) 并隐藏投放架"]
    SubmitWeb --> Progress
    CreateWeb --> WebModal["打开网页会话 modal 展示二维码与短码"]
```

1. **唤起与触发**：
   - 用户从文件管理器或其他应用拖拽文件、文件夹、选中文本或链接靠近预设触发热区（或激活拖拽手势），或按下全局快捷键，或点击 `tray` 中的“打开投放架”时，弹出 `drop_shelf`。
2. **多类型混合暂存（`draft`）**：
   - 首个条目落入时调用 `transfer.create_draft(items, target_protocol?)`，获得 `state = draft` 的 `Transfer`；支持混合拖入 `ItemKind`（`file`、`directory`、`text`、`link`），也支持在投放架聚焦时直接粘贴剪贴板内容（此时显式标记 `is_clipboard_snapshot = true`）。
   - 后续继续拖入新条目、移除单条条目或调整草稿预选协议时，调用 `transfer.update_draft(transfer_id, add_items[]?, remove_item_ids[]?, target_protocol?)`，实时刷新 `item_count`、`total_bytes` 与协议兼容性状态；当全部条目被移除导致 `item_count == 0` 时，客户端调用 `transfer.cancel(transfer_id)` 结束该空草稿并恢复空白待命态。
3. **多协议目标卡片、单次手动协议切换与能力预检**：
   - 投放架下方展示经运行时确定性去重后的在线与已配对目标列表（源自 `discovery.list_devices` 与 `web_session.list`，随 `device.discovered`、`device.updated`、`device.lost`、`web_session.updated` 与 `adapter.state_changed` 实时更新）。
   - **协议徽章与默认首选**：每张去重 `Device` 卡片展示 `supported_protocols` 协议徽章，并高亮 `preferred_protocol`（只要存在可用 `omnidrop` 端点，默认恒优先高亮 `omnidrop`）；同时展示可达通道图标（基于 `Device.available_channels` 与 `transport.get_capabilities`，区分局域网直连、近场无线直连与加密中继）。仅当设备包含 `omnidrop` 端点时展示 `trust_level` 标识与 `key_mismatch` 告警（`key_mismatch == true` 时禁用一键投递，点击唤起安全告警 `modal`）；纯第三方协议设备不展示配对/信任标识或入口。
   - **单次手动协议选择器**：当目标 `Device` 拥有多个本机具备发送能力（对应 `ProtocolAdapterState.status` 为 `available` 或未阻塞发送的 `degraded`，且 `direction_support` 为 `send_and_receive | send_only`）的协议端点时，卡片或发送栏提供显式单次协议下拉/胶囊选择器，允许用户手动覆写草稿 `target_protocol`（经 `transfer.update_draft`）或在提交时传入 `protocol`（`transfer.submit_draft`）；未显式指定时自动采用 `Device.preferred_protocol`。
   - **发送前 `ProtocolAdapterCapabilities` 预检**：在用户点击发送前，客户端依据所选协议的 `ProtocolAdapterState` 与 `capabilities` 实时预检当前暂存条目：
     - 若暂存列表包含 `directory` 且所选协议 `supports_directories == false`（如 `quick_share`、`airdrop`），或包含 `text` 且 `supports_text == false`（如 `airdrop`），或包含 `link` 且 `supports_links == false`，或单条目超出 `max_single_item_bytes`，或所选协议 `direction_support` 不支持发送：投放架立即在发送区就地提示不兼容原因并禁用/拦截提交（对应 `ADAPTER_CAPABILITY_UNSUPPORTED`），同时高亮可改选的兼容协议（如切换到该设备上的 `omnidrop` 或 `localsend`）或引导移除不兼容条目。**严禁**静默切换协议或后台静默打包压缩目录。
   - **提交、PIN 核验与发送端短核验码展示**：
     - 预检通过后调用 `transfer.submit_draft(transfer_id, target = { peer_device_id }, protocol?, preferred_channel?, verification_pin?)`；若选择已处于 `paired` 的网页会话，调用 `transfer.submit_draft(transfer_id, target = { web_session_id })`（强制锁定 `omnidrop`）；`item_count < 1` 时提交按钮保持不可用。
     - 若目标接收端开启了 PIN 保护（如 `localsend` 的 `require_pin == true`），接口返回 `ADAPTER_PIN_REQUIRED` 或 `ADAPTER_PIN_INVALID` 时，原草稿保持 `draft` 状态不丢失，客户端弹出轻量 PIN 输入 `modal` 提示用户输入接收端提供的 PIN 码，携带 `verification_pin` 重新提交同一 `transfer_id`；若连续错误触发 `RATE_LIMITED`，提示稍后再试。
     - 提交进入 `waiting_acceptance` 后，若 `transfer.state_changed` 或 `runtime.snapshot` 携带非空 `Transfer.verification_code`（如 `quick_share` 派生的短核验码），投放架提交回执区醒目展示该核验码，提示用户与接收端屏幕比对一致（同时可在 `main_window` 活跃传输区持续查看）。
   - **分享给浏览器（仅 `omnidrop`）**：
     - 点击“通过网页分享”时，若当前 `draft` 先前手动设置了非 `omnidrop` 的 `target_protocol`，客户端先提示并经 `transfer.update_draft` 清除或切回 `omnidrop`（否则接口返回 `ADAPTER_CAPABILITY_UNSUPPORTED`），再调用 `web_session.create(mode = send_to_web, preset_transfer_id = transfer_id)` 并打开网页会话 `modal`。浏览器访客获批进入 `paired` 后，该 `draft` 自动推进至 `offering` 发起传输；若 `WebSession` 在 `active` 阶段提前关闭或过期，运行时自动解绑 `web_session_id` 并在 `drop_shelf` 中**完整保留原 `draft` 条目**，用户可立即改选其他目标或重新创建网页会话。
4. **收起、自动隐藏与异常处理**：
   - 无活动 `draft` 时，拖拽结束或窗口失焦后延迟自动隐藏，不长期遮挡桌面。
   - 存在活动 `draft` 时，失焦不会销毁草稿；用户可折叠至屏幕边缘待命，或点击“清空”显式调用 `transfer.cancel(transfer_id)`（不产生任何网络流量，状态进入 `cancelled`）并收起。
   - 提交前若本地源文件被移动、删除或不可读，`transfer.submit_draft` 返回 `STORAGE_ITEM_NOT_FOUND` 或 `STORAGE_IO_ERROR`，投放架高亮失效条目供用户移除后重试，不清空其余有效条目。

### 3.2 菜单栏 / 系统托盘（`tray`）

`tray` 保证桌面端在无主窗口干扰的情况下持续待命并提供一步直达高频动作：

1. **后台常驻、协议摘要与退出规则**：
   - 关闭 `main_window` 时仅隐藏窗口，`tray` 保持驻留；多协议发现、入站要约、活跃 `Transfer` 与 `WebSession` 均正常持续运行。
   - 菜单栏图标按运行时状态呈现清晰轻量指示：默认待命、传输进行中（活动角标与进度态，覆盖桌面端及命令行客户端通过 `--detach` 移交的后台在途传输）、不可发现或拒收态（静音态）、存在未处理密钥告警或权限/适配器阻断（警示点）。
   - `tray` 面板内提供轻量**协议互通摘要行**（数据来自 `runtime.snapshot.adapters[]` 与 `adapter.state_changed`）：以紧凑徽章汇总当前已启用的协议及其健康态；若任一已启用适配器处于 `degraded`（如蓝牙关闭、无线直连不可用或缺少发现权限），显示简明告警点，点击直达 `settings` 对应协议配置区。
   - 用户点击“退出”时，客户端通过 `runtime.info` 判定当前宿主归属：
     - 若桌面端当前处于非托管附着模式（`owner_kind == daemon` 或短暂附着于 `cli_ephemeral`），退出桌面端仅调用 `runtime.detach(client_session_id)` 并关闭界面，**不停止外部宿主**，也不中断正在进行的后台服务或命令行传输；
     - 若桌面端自身为运行时宿主（`owner_kind == desktop`），且满足以下任一条件——存在未终结的 `Transfer`、存在活跃 `WebSession`，或存在其他已附着客户端（`RuntimeInstanceInfo.attached_clients > 1`，无论其正在传输还是处于命令行等待接收、配对或监听态）——必须弹出明确退出确认对话框，告知“退出应用将停止本地传输服务，并中止当前进行中的传输、网页会话及已连接的命令行会话；如需关闭窗口后继续保持后台运行，可改用后台守护模式”。用户确认后，运行时进入宿主关闭排空阶段：向所有活跃事件订阅者广播 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)`、对新写入/附着请求返回 `RUNTIME_OWNER_SHUTTING_DOWN`，将非终态传输收敛为 `cancelled`（`TRANSFER_CANCELLED_LOCAL`）、关闭活跃网页会话、调用 `discovery.stop`、断开客户端并释放 `runtime.lock` 后退出。
2. **一键发送当前剪贴板快照**：
   - 点击 `tray` 中的“发送当前剪贴板”或按下剪贴板发送快捷键时，客户端**仅在本次用户显式触发瞬间**读取系统剪贴板一次（严禁后台定时轮询或持续镜像）。
   - 客户端按剪贴板内容构造条目：文件/文件夹路径映射为 `file` / `directory`，合法安全链接映射为 `link`，其余纯文本映射为 `text`，并统一设置 `is_clipboard_snapshot = true`。
   - 若剪贴板为空或为不支持的专有二进制格式，直接提示“当前剪贴板没有可发送的文本、链接或文件”，不发起 API 调用；若用户选择了单个目标设备且该设备首选协议通过 `ProtocolAdapterCapabilities` 预检（例如发纯文本时 `supports_text == true`、发目录时 `supports_directories == true`），则直接调用 `transfer.create_and_send`；若目标设备支持多协议或首选协议不兼容当前剪贴板条目类型，则载入 `drop_shelf`（`transfer.create_draft`）供用户切换协议或确认目标。
3. **快捷可见性切换（`discoverable`）**：
   - `tray` 顶部提供“允许附近设备发现”开关，切换时调用 `settings.update({ discoverable })`，同步停止或恢复 `omnidrop` 及全部已启用第三方协议的对外可见性广播；关闭后仍可主动扫描发起发送或通过配对连接，不改变 `auto_accept_policy`。
4. **活跃传输摘要与快捷入口**：
   - 订阅 `transfer.state_changed` 与 `transfer.progress`，在面板内展示进行中传输条目（对端名称、方向、协议徽章、通道标记、进度百分比与速率 `bytes_per_second`），并提供单条取消按钮（`transfer.cancel(transfer_id)`）。
   - 提供直达入口：“打开投放架”（`drop_shelf`）、“打开主窗口”（`main_window`）、“新建网页会话”（触发 `web_session.create` 与 `modal`）、“配对新设备”（仅 `omnidrop`，触发配对 `modal`）。

### 3.3 主窗口（`main_window`）与设置（`settings`）

#### A. 附近与已信任设备视图

- **数据来源**：启动或重连后基于 `runtime.snapshot`（含 `adapters[]` 与 `devices[]`）初始化，配合 `adapter.list`、`discovery.list_devices(include_offline_trusted = true)` 与 `trust.list()` 合并呈现，并实时响应 `adapter.state_changed`、`device.discovered`、`device.updated`、`device.lost`。
- **多协议聚合设备卡片与分组**：
  - 分区展示“附近在线设备”与“离线已信任设备”（“离线已信任设备”仅包含持久化 `omnidrop` `TrustRecord`）。
  - 每条去重 `Device` 卡片展示：清洗后的 `display_name`、`device_kind` 图标、按优先级排列的协议徽章（源自 `supported_protocols`，其中 `preferred_protocol` 高亮标记，存在 `omnidrop` 端点时默认恒优先高亮 `omnidrop`）、`available_channels` 摘要（局域网直连 / 近场无线直连 / 加密中继）。
  - 仅当设备包含 `omnidrop` 端点时展示 `trust_level` 徽章（已信任 / 未配对 / 已屏蔽）与 `key_mismatch == true` 时的安全阻断警示；纯第三方协议设备清晰标明所属互通协议，不显示 `TrustRecord` 相关徽章。
- **操作绑定与协议能力门禁**：
  - **单次手动协议切换与发送**：点击“发送文件/文本”或向设备卡片拖放内容时，若该设备拥有多个本机具备发送能力的协议端点，可在发送确认条或卡片快捷菜单中显式选择本次传输协议（默认 `Device.preferred_protocol`）。提交前按所选协议执行 `ProtocolAdapterCapabilities` 预检（如发送 `directory` 给 `supports_directories == false` 的协议，或发送 `text` 给 `supports_text == false` 的协议时，就地提示并阻止发送，对应 `ADAPTER_CAPABILITY_UNSUPPORTED`，严禁静默切换协议）。通过后调用 `transfer.create_and_send(target = { peer_device_id }, items, protocol?, preferred_channel?, verification_pin?)`；若返回 `ADAPTER_PIN_REQUIRED` 或 `ADAPTER_PIN_INVALID`，弹出 PIN 输入 `modal` 收集 `verification_pin` 后重新发送。
  - **配对与信任操作严格限定于 `omnidrop`**：设备卡片上的“配对信任”（`pairing.join(peer_device_id)`）以及设备详情侧栏中的信任管理控件（`trust.set_level`、`trust.remove`）**仅对包含 `omnidrop` 端点的设备展示与启用**；对于仅通过第三方协议发现的设备（无 `omnidrop` 端点，`supports_trust_pinning == false`），**隐藏或彻底禁用**所有配对与信任操作，并在设备详情侧栏以一句简短说明提示“该设备仅通过第三方协议发现，每次接收均需手动确认，不支持长期信任配对”（客户端不得对纯第三方设备调用 `pairing.*` 或 `trust.*`，运行时对此会返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）。
  - **刷新与手动连接**：点击“刷新发现”调用 `discovery.refresh`（触发全部已启用适配器探活）。当 `omnidrop` 局域网广播受限（如收到 `DISCOVERY_UNAVAILABLE` 或列表为空）时，提供“手动连接地址”入口，打开 `modal` 输入 `host` 与 `port` 调用 `discovery.probe_endpoint(host, port)`（仅探测 `omnidrop` 端点；对端协议不兼容返回 `ADAPTER_PROTOCOL_INCOMPATIBLE`，命中公钥冲突立即转入密钥失配阻断 `modal`）。
- **底部状态栏协议摘要**：`main_window` 持久底部状态栏除展示本机名称与 `discoverable` 快捷开关外，额外展示已启用协议适配器摘要及受限/权限告警胶囊，点击直达 `settings` 的“协议与互通”分区。

#### B. 活跃传输与历史记录视图

- **活跃传输区**：展示所有处于 `draft`、`offering`、`waiting_acceptance`、`transferring`、`verifying` 的会话（完整包含通过命令行客户端发起及经 `--detach` / `detach_on_disconnect = true` 移交至持久运行时托管的后台传输），显示方向、对端名称、实际协议徽章（`Transfer.protocol`）、实际通道 `channel`（区分局域网直连、近场无线直连，回退至 `encrypted_relay` 或 `web_relay` 时显式标识“经加密中继”）、实时速率 `bytes_per_second`、已完成条目数 `completed_items / total_items` 与 `expires_at` 倒计时；当出站（`outgoing`）传输处于 `waiting_acceptance` 且存在非空 `Transfer.verification_code`（源自 `transfer.state_changed` / `runtime.snapshot` / `transfer.get`）时，在活跃传输卡片上醒目展示该短核验码，方便发送方与接收端屏幕比对一致；支持一键取消（`transfer.cancel(transfer_id)`）。
- **传输历史区**：通过 `transfer.list(direction?, states?, limit, cursor)` 分页加载已终结记录（`completed`、`rejected`、`cancelled`、`failed`、`expired`，涵盖桌面端与命令行客户端完成的全部记录），展示 `Transfer.protocol` 徽章与结果摘要；点击记录调用 `transfer.get(transfer_id)` 在详情侧栏查看每个 `TransferItem`（含 `size_bytes`、`conflict_resolution`、`final_path`、`inline_text`、`is_clipboard_snapshot` 与失败时的 `error_code`）。
- **历史项交互动作**：
  - **`file` / `directory` 条目**：入站已提交项提供“在文件管理器中显示”（定位 `final_path`）；出站项可定位本地 `source_path`（该路径仅本机使用，严禁发送给对端）。若文件已被外部移走或删除，提示“文件已不在原位置”，不报错崩溃；若 `conflict_resolution == skipped`，标注“已跳过同名文件”（对应 `STORAGE_CONFLICT_SKIPPED`）。
  - **`text` / `link` 条目**：安全展示 `inline_text` 预览并提供“复制内容”写入系统剪贴板；`link` 条目额外提供用户显式点击后在默认浏览器打开的动作，**严禁**接收完成后自动打开任何链接或执行任何文件。
  - **重试**：对 `failed`、`expired` 或 `cancelled` 的 `outgoing` 记录，提供“重新发送”动作，按原有效条目创建全新传输（`transfer.create_and_send` 或载入 `drop_shelf` 的 `transfer.create_draft`），生成新的 `transfer_id`，不修改既有历史记录；若上次失败原因为 OmniDrop 协议或第三方协议不可达，允许用户在重新发送时**显式**切换协议，严禁自动静默跨协议重试。
  - **删除与清空**：单条删除调用 `transfer.delete_history(transfer_id)`（活动传输不可删，避免触发 `INVALID_STATE_TRANSITION`）；清空历史调用 `transfer.clear_history(before_timestamp?)`。确认文案必须明确说明：**仅清除记录，不会删除磁盘上已保存的文件**。

#### C. 设置视图（`settings`）

通过 `identity.get`、`settings.get`、`adapter.list` 与 `transport.get_capabilities` 初始化，并实时订阅 `adapter.state_changed`；配置修改调用 `identity.update_display_name`、`adapter.set_enabled` 或 `settings.update`：

| 设置分组 | 绑定字段 / 操作 | 交互控件与约束 |
| --- | --- | --- |
| 本机身份 | `LocalIdentity.display_name`、`LocalIdentity.key_fingerprint` | 编辑设备名称并保存（实时刷新所有已启用协议的对外广播名称）；只读展示本机 `key_fingerprint` 与复制按钮，严禁暴露私钥信息。 |
| 协议与互通 | `adapter.list`、`adapter.set_enabled`、`ReceiveSettings.protocol_configs`（`ProtocolAdapterConfig[]`）、`adapter.state_changed` | 逐项展示 `omnidrop`、`localsend`、`quick_share`、`airdrop` 的实时 `AdapterStatus`、`AdapterDirectionSupport`、原因提示与能力摘要，提供第三方协议启停开关及按能力动态展示的接收 PIN 保护（详见下方规则）。 |
| 接收目录 | `ReceiveSettings.receive_directory` | 展示当前目录路径与“更改目录”选择器（覆盖全部协议适配器）；提交时若目录不可写或只读，就地显示 `STORAGE_PATH_NOT_WRITABLE` 提示并保留原有效配置。 |
| 接收策略 | `auto_accept_policy`、`max_auto_accept_bytes` | 三选一单选：`always_ask`（每次询问）、`trusted_only`（仅自动接收已信任的 OmniDrop 设备）、`never_receive`（暂停接收）。明确标注第三方互通协议始终强制人工确认、不参与自动接收；仅在 `trusted_only` 下展示可选的“自动接收单次大小上限”（留空表示不限）。 |
| 冲突处理 | `conflict_policy` | 三选一（覆盖全部协议适配器）：`auto_rename`（自动重命名，默认）、`overwrite`（覆盖现有文件，附简短不可逆覆盖提示）、`skip`（跳过同名文件）。 |
| 发现与网络 | `discoverable`、`allow_encrypted_relay`、`relay_endpoint`、`allow_web_sessions` | 开关变更立即生效；`discoverable` 同步控制全部已启用协议的可见性广播；关闭 `allow_encrypted_relay` 时说明 OmniDrop 跨网中继与跨网网页会话将被禁用（不影响局域网与近场直连）；`relay_endpoint` 默认指向 `omnidrop.dazzlabs.io`，支持自托管地址校验。 |
| 超时与历史 | `offer_timeout_seconds`、`keep_history_limit` | 正整数输入校验；修改 `keep_history_limit` 触发历史淘汰时提示不删除磁盘文件。 |

**协议与互通分组的精细交互契约**：

1. **核心协议无停用开关**：`omnidrop` 条目展示为“核心协议（始终开启）”，**不渲染停用开关**（运行时禁止关闭 `omnidrop`，否则返回 `INVALID_ARGUMENT`）；若本地网络或权限受限进入 `degraded`，仍如实展示原因与修复指引。
2. **动态状态与方向支持展示**：每个协议行实时绑定 `ProtocolAdapterState`，以自然语言状态徽章呈现：
   - `AdapterStatus`：`available`（可用）、`degraded`（部分受限）、`unsupported`（当前设备不支持）、`disabled`（已停用）；
   - `AdapterDirectionSupport`：`send_and_receive`（可收发）、`send_only`（仅支持发送）、`receive_only`（仅支持接收）、`none`（当前不可用）。
   - 切换第三方协议开关调用 `adapter.set_enabled(protocol, enabled)`（或通过 `settings.update({ protocol_configs })` 批量提交）；停用时若存在该协议在途传输，弹窗提醒停用将立即取消该协议的进行中传输。
3. **`status_reason_code` 可读原因提示与操作引导**：当 `status != available` 时，在该协议行下方展示清晰可读的原因说明：
   - `ADAPTER_UNSUPPORTED_ON_HOST`（`status == unsupported`）：置灰并禁用启用开关，说明“当前设备硬件或系统不支持此协议互通”；
   - `ADAPTER_BLUETOOTH_REQUIRED`：提示“需要开启蓝牙并授予蓝牙权限以发现附近设备”，提供前往系统设置的引导；
   - `ADAPTER_WIFI_DIRECT_UNAVAILABLE`：提示“当前无法建立近场无线直连（请检查无线网络是否开启或被占用）”；
   - `DISCOVERY_PERMISSION_DENIED`：提示“缺少局域网或附近设备发现权限”，提供前往系统权限设置的引导；
   - `ADAPTER_DISABLED_BY_USER`（`status == disabled`）：标注“已手动停用”。
4. **条件式 PIN 保护配置（`require_pin` / `pin_configured`）**：
   - 客户端检查每个适配器的 `capabilities.supports_pin_verification`：**仅当 `capabilities.supports_pin_verification == true`**（如 `localsend`）时，在该协议展开区显示“接收时要求发送方输入 PIN 码”（绑定 `ProtocolAdapterConfig.require_pin`）及本地接收 PIN 设置/更新控件：
     - 界面通过只读字段 `ProtocolAdapterConfig.pin_configured` 展示“已设置 PIN 码”或“尚未设置 PIN 码”（运行时永不回传明文或哈希 PIN）；
     - 当 `pin_configured == false` 且用户开启 `require_pin = true` 时，界面要求用户输入非空的新 PIN 码，并通过 `settings.update({ protocol_configs })` 随只写字段 `pin` 一同提交保存（若在 `pin_configured == false` 且未传入非空 `pin` 时提交 `require_pin = true`，运行时返回 `INVALID_ARGUMENT`）；已配置状态下用户可随时输入新的非空只写 `pin` 更新接收 PIN；
   - 对 `supports_pin_verification == false` 的协议（`omnidrop`、`quick_share`、`airdrop`）完全不渲染该控件（向其提交 `require_pin = true` 或 `pin` 会返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）；
   - 本地接收 PIN 仅在用户输入设置时掩码处理，严禁写入客户端诊断日志或明文展示于事件记录中。

### 3.4 入站传输与 `AutoAcceptPolicy` 交互（`incoming_prompt`）

运行时收到合法入站要约并推送 `transfer.offer_received` 事件（携带 `transfer`、`protocol`、`peer_device`、`channel`、`auto_accepted`、可选 `verification_code`、`expires_at`）时，桌面端按以下规则呈现：

1. **协议标识与第三方强制人工确认边界**：
   - 每张 `incoming_prompt` 确认卡片必须醒目展示 **`Transfer.protocol` 协议徽章**（如 “OmniDrop” / “LocalSend” / “Quick Share” / “AirDrop”）以及实际承载通道（局域网直连 / 近场无线直连 / 加密中继）；若来自第三方协议且对应 `DeviceEndpoint.verification_hint` 存在（如 LocalSend 对端证书指纹提示），在详情折叠区提供只读查看。
   - **第三方协议永不自动接收**：无论 `ReceiveSettings.auto_accept_policy` 设为 `always_ask` 还是 `trusted_only`，**所有 `protocol != omnidrop` 的入站传输一律进入 `waiting_acceptance`（`auto_accepted == false`）并弹出 `incoming_prompt`**，绝不自动接收——即便该物理设备在合并后的 `Device` 卡片上同时拥有一个已信任的 `omnidrop` 端点亦不例外。卡片上附带简短安全提示：“通过第三方互通协议发送，需手动确认后接收”。
2. **`always_ask`（默认）与第三方确认卡片**：
   - 弹出 `incoming_prompt`（同时推送系统通知以便后台可见）。
   - 提示卡片清晰展示：发送方名称、`Transfer.protocol` 协议徽章、承载通道、条目数 `item_count` 与总大小 `total_bytes`、条目摘要（首个文件名 / 文件夹名 / 文本片段）、倒计时至 `expires_at`、本次将生效的保存目录与冲突策略；仅当 `protocol == omnidrop` 时额外展示 `trust_level` 标识。
   - **短核验码核对（`verification_code`）**：当 `transfer.offer_received` 或 `transfer.state_changed` 携带非空 `verification_code`（如 `quick_share` 派生的短核验码）时，卡片醒目展示核验码并要求用户确认“与发送端屏幕上的核验码一致”后方可点击“接收”，点击时显式传入 `transfer.accept(transfer_id, receive_directory?, conflict_policy?, verification_code_confirmed = true)`（未传入 `verification_code_confirmed = true` 时运行时拒绝并返回 `INVALID_ARGUMENT`）。
   - **单次覆写能力**：用户在点击“接收”前可临时更改本次 `receive_directory`（调用系统目录选择器）或切换本次 `conflict_policy`（`auto_rename` / `overwrite` / `skip`），仅对本次传输生效而不改写全局 `ReceiveSettings`。
   - **安全操作区差异（`TrustRecord` 严格限定于 `omnidrop`）**：
     - 对 `protocol == omnidrop` 且非 `web_guest` 的入站要约，可按需提供前往设备详情执行配对/信任或屏蔽（`trust.set_level`）的入口；
     - 对 **`protocol != omnidrop` 的第三方协议入站要约**，**隐藏**“始终信任此设备”与“屏蔽此设备”等 `TrustRecord` 快捷操作（因为 `TrustRecord` 严格限定于 `omnidrop`，对纯第三方设备调用 `trust.*` 会返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）；仅提供 **“接收”**（`transfer.accept`）、**“拒绝”**（`transfer.reject`）以及次级链接 **“在设置中停用此协议”**（跳转至 `settings` 协议与互通分区关闭对应适配器）。
3. **`trusted_only`**：
   - 当 `auto_accepted == true`（运行时已验证 `protocol == omnidrop`、`trust_level == trusted`、`key_mismatch == false`、非 `web_guest` 且未超 `max_auto_accept_bytes`）时，不弹出阻塞确认卡，直接通过轻量通知提示“正在自动接收来自 <设备名> 的内容”，并在 `tray` 与 `main_window` 展示实时进度。
   - 当 `auto_accepted == false`（发送方为第三方协议、未信任的 `omnidrop` 设备、来自 `web_guest` 或 `total_bytes` 超过 `max_auto_accept_bytes`）时，正常弹出 `incoming_prompt`，并以一句简短原因标明为何需人工确认（如“第三方协议需手动确认”、“未配对设备”或“超过自动接收大小上限”）。
4. **`never_receive` 与 `blocked` 对端**：
   - `auto_accept_policy == never_receive` 时，运行时全局拒收所有非主动邀请的对端入站要约（覆盖 `omnidrop` 及全部第三方协议，回复 `TRANSFER_REJECTED_BY_POLICY`），桌面端不弹出 `incoming_prompt`，仅在 `tray` / `main_window` 状态栏维持“已暂停接收”指示；但若宿主主动创建并批准了 `mode` 为 `receive_from_web` 或 `bidirectional` 的 `WebSession`（`omnidrop`），该会话内浏览器上传仍按 `waiting_acceptance` 进入 `incoming_prompt` 等待人工显式调用 `transfer.accept`（绝不自动接收）。
   - 对 `TrustLevel == blocked` 的 `omnidrop` 设备，运行时在握手层静默拦截（`TRUST_PEER_BLOCKED`），桌面端零通知、零弹窗、不生成入站历史。
5. **原子完成反馈与过期清理（覆盖全部协议）**：
   - 无论何种协议，传输中文件均经统一路径沙箱校验并写入同卷隐藏暂存区，桌面端**不提供**未校验文件的“打开”入口。
   - 收到 `transfer.completed` 后（此时所有文件已完成完整性校验与原子提交，写入 `final_path` 与 `conflict_resolution`），推送完成通知并提供直达动作：文件/目录提供“在文件管理器中显示”（若有跳过或重命名项则附简要结果摘要）；`text` / `link` 提供“复制内容”。
   - 若传输中途取消或失败，仅对确实已完成原子提交（存在 `final_path`）的条目保留定位入口，绝不展示已清理的未提交暂存文件。
   - 若发送端撤回（`transfer.state_changed -> cancelled`）或等待超时（`expired` / `TIMEOUT_OFFER_EXPIRED`），`incoming_prompt` 立即自动收起；若用户迟到点击收到 `STALE_OPERATION_REJECTED` 或 `INVALID_STATE_TRANSITION`，静默关闭卡片并轻提示“该传输请求已结束”。
6. **与并发命令行接收（`omnidrop receive` / 前台 `omnidrop web create`）的入站协同**：
   - 普通命令行操作附着时声明 `claims_incoming_ui = false`，不影响桌面端正常弹出 `incoming_prompt`；仅当用户显式运行 `omnidrop receive`，或在前台（未传 `--detach`）运行可接收浏览器上传的 `omnidrop web create`（`mode` 为 `receive_from_web | bidirectional`）时，命令行以 `claims_incoming_ui = true` 与桌面端在单胜者乐观锁下并行参与同一入站要约决策。
   - 若命令行客户端率先完成 `transfer.accept` 或 `transfer.reject`，桌面端收到 `transfer.state_changed`（离开 `waiting_acceptance`）后立即**静默收起**对应的 `incoming_prompt`（若已被接受则自然转入 `main_window` 与 `tray` 的活跃传输进度，若已被拒绝则归入历史）。
   - 若桌面端用户几乎同时点击“接收”或“拒绝”而落败并收到 `STALE_OPERATION_REJECTED`（或 `INVALID_STATE_TRANSITION`），桌面端必须**静默关闭** `incoming_prompt` 并依事件流刷新界面状态，**严禁**弹出告警错误框干扰用户。

### 3.5 设备配对、信任管理与密钥失配阻断（`modal` & `main_window`，仅 `omnidrop`）

> **协议作用域说明**：本节全部配对、长期公钥钉扎、信任管理与密钥失配告警流程严格仅适用于具备 `omnidrop` 端点的设备（`ProtocolAdapterCapabilities.supports_trust_pinning == true`）。对于仅包含第三方协议端点的设备与 `web_guest`，桌面端界面不渲染任何 `pairing.*` 或 `trust.*` 入口。

#### A. 二维码与短码配对流程

1. **发起配对邀请（展示方）**：
   - 用户在 `main_window` 或 `tray` 点击“配对新设备”，打开配对 `modal`，调用 `pairing.create_invitation(allow_relay?, ttl_seconds?)`。
   - `modal` 渲染 `qr_payload` 二维码、清晰可读的 `pairing_code` 与 `expires_at` 倒计时；支持一键复制短码，过期后自动遮罩并提供“刷新邀请码”。
2. **加入配对（输入方 / 局域网直连发起方）**：
   - **扫码或短码配对**：用户切换到“输入配对码”标签，输入对端 `pairing_code`（或粘贴二维码载荷），调用 `pairing.join(qr_payload | pairing_code)`；
   - **局域网直连配对**：用户在 `main_window` 具备 `omnidrop` 端点的附近在线设备卡片点击“配对信任”，直接调用 `pairing.join(peer_device_id)` 建立加密握手；
   - 两种方式均返回 `{ pairing_id, peer_device, key_fingerprint, sas_code, expires_at }` 并进入双端短验证码核验视图。
3. **双端核验与确认**：
   - 展示方收到 `pairing.requested` 事件，或输入方完成 `pairing.join` 后，双方 `modal` 同屏展示对端名称、6 位短验证码 `sas_code` 与 `key_fingerprint`，引导用户确认两端验证码完全一致。
   - 点击“一致并信任”调用 `pairing.confirm(pairing_id, expected_key_fingerprint)`；收到 `pairing.completed` 后展示“已设为已信任设备”并关闭 `modal`。
   - 点击“不一致 / 取消”调用 `pairing.reject(pairing_id)`；收到 `pairing.failed` 时按错误码（`PAIRING_CODE_EXPIRED`、`PAIRING_VERIFICATION_FAILED`、`PAIRING_REJECTED_BY_USER`、`PAIRING_INVALID_PAYLOAD`）给出明确指引。

#### B. 信任管理（`TrustRecord`）

- 在 `main_window` 包含 `omnidrop` 端点的设备详情中展示 `TrustRecord`（`display_name_snapshot`、`key_fingerprint`、`paired_via`、`paired_at`、`last_verified_at`、`trust_level`）。
- 用户可执行：
  - **取消信任**：`trust.set_level(device_id, trust_level = untrusted)`，后续 `omnidrop` 入站传输恢复人工确认；
  - **屏蔽设备**：`trust.set_level(device_id, trust_level = blocked)`，提示“将立即中止与该设备的进行中传输并静默拦截后续请求”；
  - **移除记录**：`trust.remove(device_id)`，清除本地信任与公钥钉扎。
- 对于纯第三方协议设备与 `DeviceKind == web_guest` 的临时访客，界面**不渲染**“设为已信任”、“屏蔽”或任何 `TrustRecord` 管理按钮。

#### C. 密钥不匹配强阻断告警（`trust.key_mismatch` / `TRUST_KEY_MISMATCH`）

当收到 `trust.key_mismatch` 事件，或在 `discovery.probe_endpoint`、`transfer.submit_draft`、`transfer.create_and_send` 等调用中返回 `TRUST_KEY_MISMATCH` 时：

- **强制阻断模态**：立即弹出最高优先级安全警告 `modal`（不可点击外部关闭，不自动消失），同时在 `main_window` 对应设备卡片标记安全警告，**严禁**尝试切换至中继通道重试、**严禁**静默降级至第三方协议，亦不得触发自动接收。
- **信息呈现**：明确告知“设备身份密钥已变更，连接已自动中止”，并排对比展示：
  - 设备名称（`display_name`）与本次通信通道（`channel`）；
  - 本地已记录指纹（`pinned_fingerprint`）；
  - 当前对端出示指纹（`observed_fingerprint`）；
  - 简明原因提示：对端设备重装应用/重置身份或存在局域网冒充风险。
- **决策动作**：
  - **默认主按钮（安全优先）**：“保持拦截并关闭”——不修改本地钉扎记录，继续阻止交互；
  - **次级显式高危按钮**：“我已核实对端重装，更新密钥并重新信任”——需二次勾选/点击确认，将 `trust.key_mismatch` 事件载荷或 `TRUST_KEY_MISMATCH` 错误 `details` 中的 `observed_public_key` 作为 `expected_public_key` 调用 `trust.set_level(device_id, trust_level = trusted, reset_key_pinning = true, expected_public_key = observed_public_key)`（或引导执行 `trust.remove` 后重新走完整配对）；若观测锚点变化返回 `STALE_OPERATION_REJECTED`，要求重新探测核验。

### 3.6 免安装网页会话宿主体验（`modal` & `main_window`，仅 `omnidrop`）

> **协议作用域说明**：无客户端网页会话仅运行于 OmniDrop 协议（`omnidrop`，`ProtocolAdapterCapabilities.supports_web_session == true`），不经由任何第三方协议适配器。

1. **创建会话**：
   - 可从 `drop_shelf`（预带草稿 `preset_transfer_id`，`mode = send_to_web`）、`tray` 或 `main_window` 发起，支持选择流向模式：`receive_from_web`（从浏览器接收）、`send_to_web`（发送给浏览器）或 `bidirectional`（双向互传），并可选设置单次/次数限制 `max_transfers`。
   - 调用 `web_session.create(mode, preset_transfer_id?, items?, preferred_channel?, max_transfers?, ttl_seconds?)`（若绑定 `preset_transfer_id`，草稿不得锁定非 `omnidrop` 的 `target_protocol`，否则先清除/切回 `omnidrop` 再提交）。若本地设置关闭了网页会话（`allow_web_sessions == false`），入口展示禁用态并提示前往设置开启（接口返回 `TRANSFER_REJECTED_BY_POLICY`）；若局域网不可用且关闭了中继，呈现 `RELAY_DISABLED_BY_POLICY` 并提供跳转设置入口。
2. **等待接入态（`state == active`）**：
   - 在 `modal` 中呈现：
     - 依据 `qr_payload` 本地生成的二维码；
     - 可一键复制的 `access_url` 与大字号 `pairing_code`；
     - 显式通道徽章（`web_local` 显示“局域网直连”，`web_relay` 显示“通过加密中继连接”）；
     - 距离 `expires_at` 的实时倒计时。
   - 安全约束：客户端**严禁**将 `qr_payload` 或任何会话密钥写入本地诊断日志或持久化历史。
3. **浏览器访客接入审批**：
   - 订阅 `web_session.updated`：当载荷携带 `pending_peer`（`pending_peer_id`、`paired_guest_label`、`remote_hint`）时，在当前 `modal` 内（若用户最小化了 `modal` 则唤起系统通知并标红 `main_window` 网页会话标签）展示审批条：显示访客浏览器标签与来源提示，提供“允许接入”（`web_session.approve_peer(session_id, pending_peer_id)`）与“拒绝”（`web_session.reject_peer(session_id, pending_peer_id)`）。
4. **已配对运行态（`state == paired`）**：
   - 进入 `paired` 后立即隐藏二维码与短码并标注“已绑定单个浏览器访客，邀请码已失效”；若创建会话时携带了 `preset_transfer_id`，对应草稿自动进入 `offering` 并开始向 `paired_guest_id` 发起传输。
   - 展示 `paired_guest_label`、已用/剩余传输次数（若设定 `max_transfers`）、会话内正在进行与已完成的 `Transfer` 列表；在 `send_to_web` 或 `bidirectional` 模式下支持继续拖入文件调用 `transfer.create_and_send(target = { web_session_id }, items)`。
   - 浏览器上传文件触发入站传输时，即使本机处于 `never_receive` 亦正常进入 `waiting_acceptance` 供宿主显式 `transfer.accept` 确认，遵循统一接收目录、路径安全校验与冲突策略，且访客恒为临时未信任身份（`web_guest`），绝不提升为长期 `trusted`。
5. **结束与过期**：
   - 点击“结束会话”调用 `web_session.close(session_id)`；若会话内仍有在途 `Transfer`，弹窗提醒关闭将立即中止传输。
   - 收到 `web_session.updated` 且 `state` 进入 `closed` 或 `expired`（如 `TIMEOUT_WEB_SESSION_EXPIRED`、访客断开或达到 `max_transfers`）时，立即作废界面上的地址与二维码，展示结束状态并提供“创建新会话”按钮；若该会话在尚未配对（`active`）时关闭或过期，通过 `preset_transfer_id` 绑定的 `drop_shelf` 草稿自动解绑并保留在 `drop_shelf` 中，供用户改选目标或重新创建会话。

### 3.7 单实例本地运行时托管与 CLI 协同（Runtime Sharing）

桌面端与命令行客户端（[cli.md](./cli.md)）严格共享同一用户边界内的唯一本地运行时实例，杜绝多实例抢占端口、局域网/近场无线资源或本地存储锁：

1. **启动附着、崩溃恢复隔离与运行时托管决策**：
   - **崩溃恢复锁不变量**：桌面端**仅且只能**在新获取独占 `runtime.lock`（自托管启动或于 `cli_ephemeral` 退出后接管）时执行启动崩溃恢复（在途传输 `RUNTIME_INTERRUPTED` 收敛与未提交暂存区垃圾回收）；当桌面端处于附着模式（接入 `daemon` 或 `cli_ephemeral`）时，**严禁**直接访问持久化存储文件或扫描清理暂存目录，防止误中断宿主正在进行的传输。
   - **附着至既有 `daemon`（`RuntimeOwnerKind = daemon`）**：启动时若检测到本机已有 `daemon` 持有独占 `runtime.lock` 并暴露可达本地 IPC 端点，桌面端直接通过本地 IPC 认证并调用 `runtime.attach(client_kind = desktop, claims_incoming_ui = true)` 接入，不争抢 `runtime.lock`。在此模式下，关闭主窗口仅隐藏界面，显式退出桌面端仅调用 `runtime.detach(client_session_id)`，**绝不停止 `daemon`**。
   - **平滑接管短暂 `cli_ephemeral`（`RuntimeOwnerKind = cli_ephemeral`）**：启动时若检测到独立模式 CLI 短暂持有 `runtime.lock` 运行，桌面端立即调用 `runtime.attach(client_kind = desktop, claims_incoming_ui = true)` 附着以第一时间呈现界面与该 CLI 的在途传输（若用户在此时显式退出桌面端，同样仅调用 `runtime.detach` 而不中止正在运行的 CLI 传输）；当 `cli_ephemeral` 命令执行完毕、广播 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)` 并释放 `runtime.lock` 时，桌面端按短退避平稳获取独占 `runtime.lock`，执行必要的恢复检查后无缝接管成为 `owner_kind = desktop` 宿主，并基于新 `epoch` 的 `runtime.snapshot` 重同步视图（仅在锁持续无法收敛时提示 `RUNTIME_LOCK_BUSY` 并提供重试）。
   - **默认自托管（`RuntimeOwnerKind = desktop`）**：若无活跃运行时，桌面端获取本机用户级独占 `runtime.lock`，同步完成启动崩溃恢复后启动本地运行时引擎、暴露受同用户权限与单纪元随机令牌保护的本地 IPC 端点，并以 `runtime.attach(client_kind = desktop, claims_incoming_ui = true)` 注册自身会话。
2. **命令行传输实时可见性**：
   - 借助共享运行时与有序事件流，任何通过命令行发起的传输——包括经 `--detach`（`detach_on_disconnect = true`）移交至持久化运行时托管的后台传输——均实时呈现于 `main_window` 活跃传输/历史列表与 `tray` 活动角标/进度摘要中，支持在桌面端直接查看条目明细、定位已落盘文件或取消传输（`transfer.cancel`）。
3. **并发入站确认协调与退出排水**：
   - 与并发 `omnidrop receive`（及前台可接收网页会话 `omnidrop web create`）的入站要约遵循单胜者乐观锁（详见第 3.4 节第 6 项）；
   - 当桌面端作为宿主（`owner_kind == desktop`）且存在未终结 `Transfer`、活跃 `WebSession` 或其他附着客户端（`RuntimeInstanceInfo.attached_clients > 1`）时，显式退出须经用户确认，并通过 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)` 广播及优雅排空完成清理（详见第 3.2 节第 1 项）。

---

## 4. 韧性、离线恢复与文案规范

### 4.1 重连与 `(epoch, seq)` 快照恢复体验

桌面端与本地运行时之间的事件流必须严格遵循 `(epoch, seq)` 恢复语义，确保界面绝不出现“假进度”、过时协议状态或陈旧弹窗：

1. **启动与断线重连**：
   - 客户端记录最近消费的 `(epoch, last_seq)`；连接建立或异常断开重连（含附着于 `daemon` 后的重连、或从 `cli_ephemeral` 宿主平稳接管为 `desktop` 宿主导致 `RuntimeInstanceInfo.epoch` 变化）时调用 `events.subscribe(epoch, last_seq)`。
   - 若服务端下发 `runtime.snapshot`（首次启动、运行时重启或宿主接管导致 `epoch` 变化、或客户端长期挂起导致事件队列溢出重同步），客户端必须以该快照中的 `identity`、`settings`、`adapters[]`（`ProtocolAdapterState[]`）、`devices[]`、`active_transfers[]`、`active_web_sessions[]` **原子替换**本地视图模型，丢弃旧挂起弹窗与陈旧进度条，并将游标更新为 `snapshot_seq` 后继续消费增量事件。
   - 若桌面端在附着模式下收到 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)` 事件或控制调用返回 `RUNTIME_OWNER_SHUTTING_DOWN`（例如外部 `daemon` 停止或临时 `cli_ephemeral` 退出），客户端先停止提交变更并收起瞬态确认弹窗；若为 `cli_ephemeral` 退出则自动触发本地接管托管流程（获取 `runtime.lock` 并执行必要恢复后重同步），若为外部 `daemon` 被用户手动停止则按本地策略自动接管或提示重新连接。
2. **协议适配器动态变更收敛（`adapter.state_changed`）**：
   - 消费 `adapter.state_changed` 事件时，客户端立即同步更新 `settings` 协议列表、`tray` 协议摘要、`main_window` 状态栏指示以及设备卡片的可选发送协议集合。
   - 若用户正在 `drop_shelf` 或 `main_window` 中选定了某个第三方协议准备发送，而该适配器因蓝牙关闭、无线变更或用户停用发生降级/禁用，界面必须立即刷新能力预检状态并给出对应原因提示，防止发出无效请求。
3. **运行时重启收敛表现**：
   - 运行时崩溃或重启后，原先在途的 `Transfer` 已被收敛至 `failed`（`RUNTIME_INTERRUPTED`），原先的 `WebSession` 已失效，各协议适配器状态由运行时重新探测并通过 `runtime.snapshot.adapters[]` 下发。
   - 客户端在 `runtime.snapshot` 替换后自动收起失效的 `incoming_prompt`、PIN 输入 `modal` 与配对 `modal`；若网页会话 `modal` 仍处于打开状态，将其切换为“服务已重启，原网页链接已失效”并提供重新创建入口；被中断的出站传输可在历史中一键重新发送。
4. **进度节流与告警分级**：
   - 直接渲染运行时合并节流后的 `transfer.progress` 快照，并在传输进入任一终态后忽略任何早先排队的渲染帧。
   - `runtime.warning`（如局域网或近场发现权限缺失、无线能力降级、自动回退加密中继、磁盘空间偏低）以非阻塞横幅呈现在 `main_window` 状态栏或 `tray` 提示条，避免反复弹出模态打断用户；`runtime.error` 依据 `recoverable` 展示重试连接或重启服务指引。

### 4.2 界面文案与信息密度规则

- **零内部术语泄漏**：用户可见文案中严禁出现规范内部字段名、枚举字面量、接口名、线协议帧名、错误码原串或底层技术缩写（如禁止直接展示 `lan_direct`、`proximity_direct`、`encrypted_relay`、`ProtocolKind`、`AdapterStatus`、`AdapterDirectionSupport`、`ProtocolAdapterCapabilities`、`AutoAcceptPolicy`、`ConflictPolicy`、`ADAPTER_*`、`sha256`、`epoch`、`staging`、`mDNS`、`RPC`）。统一使用自然简体中文业务表达：
  - `omnidrop` / `localsend` / `quick_share` / `airdrop` -> “OmniDrop” / “LocalSend” / “Quick Share” / “AirDrop”
  - `lan_direct` / `web_local` -> “局域网直连”
  - `proximity_direct` -> “近场无线直连”
  - `encrypted_relay` / `web_relay` -> “加密中继”
  - `available` / `degraded` / `unsupported` / `disabled` -> “可用” / “部分受限” / “当前设备不支持” / “已停用”
  - `send_and_receive` / `send_only` / `receive_only` / `none` -> “可收发” / “仅支持发送” / “仅支持接收” / “不可用”
  - `trusted` / `untrusted` / `blocked` -> “已信任” / “未配对” / “已屏蔽”
  - `auto_rename` / `overwrite` / `skip` -> “自动重命名” / “覆盖现有文件” / “跳过同名文件”
- **低噪声信息密度**：标题或控件本身已自解释时，不堆砌重复副标题或长段说明。辅助文案仅用于**决策关键提示**：不可逆风险（覆盖文件、密钥变更告警）、反直觉边界（清空记录不删文件、双方需同时在线、第三方协议始终需手动确认且不支持自动接收）、以及阻塞态解决路径（开启蓝牙、授予发现权限、切换兼容协议、开启中继开关）。

### 4.3 错误码到用户提示与恢复动作映射

| 规范错误码 | 呈现表面 | 用户可读提示意图 | 建议用户动作 |
| --- | --- | --- | --- |
| `ADAPTER_UNSUPPORTED_ON_HOST` | `settings` / `drop_shelf` / `main_window` | 当前设备的硬件或系统不支持该互通协议 | 禁用该协议开关，引导改用 OmniDrop 或其他可用协议 |
| `ADAPTER_DISABLED_BY_USER` | `drop_shelf` / `main_window` / `settings` | 该互通协议当前已在设置中停用 | 提供“前往设置开启此协议”直达入口，或改选其他协议 |
| `ADAPTER_CAPABILITY_UNSUPPORTED` | `drop_shelf` / `main_window` / `settings` | 所选协议不支持当前内容类型、方向或操作（例如不支持直接发送文件夹或纯文本） | 提示改用支持该内容的协议（如 OmniDrop 或 LocalSend）或调整发送内容 |
| `ADAPTER_BLUETOOTH_REQUIRED` | `settings` / `tray` / `drop_shelf` / `main_window` | 该互通协议需要开启蓝牙并授予蓝牙权限 | 引导开启系统蓝牙或前往系统权限设置授权后重试 |
| `ADAPTER_WIFI_DIRECT_UNAVAILABLE` | `settings` / `tray` / `drop_shelf` / `main_window` | 当前无法建立近场无线直连（无线网络关闭或被系统占用） | 提示开启无线网络或连接至同一局域网后重试，或改选其他协议 |
| `ADAPTER_PROTOCOL_INCOMPATIBLE` | `drop_shelf` / `main_window` / 手动探测 `modal` | 对方设备不支持所选协议或协议版本不兼容 | 提示确认对方支持并开启对应功能，或改选对方支持的协议 |
| `ADAPTER_PIN_REQUIRED` | PIN 输入 `modal` | 对方设备已开启接收 PIN 保护，需要输入 PIN 码后才能发送 | 在模态框中输入对方提供的 PIN 码并重新提交 |
| `ADAPTER_PIN_INVALID` | PIN 输入 `modal` | 输入的接收 PIN 码不正确，已被对方拒绝 | 核对接收端显示的 PIN 码后重新输入 |
| `PEER_OFFLINE` | `drop_shelf` / `main_window` | 对端设备当前不在线（仅支持双方同时在线传输） | 提示确认对端已打开应用，提供“重试”或“通过网页分享” |
| `NETWORK_UNREACHABLE` / `CONNECTION_REFUSED` | `main_window` / `drop_shelf` | 无法连接到目标设备或本地网络不可用 | 检查网络连接后“重试”；局域网隔离时引导手动地址或启用中继 |
| `CONNECTION_RESET` / `TIMEOUT_TRANSFER_IDLE` | `main_window` / `tray` | 传输途中连接中断，未完成文件已自动清理 | 提供“重新发送”（创建新传输） |
| `DISCOVERY_PERMISSION_DENIED` | `main_window` 状态栏 / `tray` / `settings` | 缺少局域网或附近设备发现权限，无法自动发现周边设备 | 提供“前往系统权限设置”指引，同时保留手动地址与配对入口 |
| `DISCOVERY_UNAVAILABLE` | `main_window` 状态栏 | 当前网络限制了附近设备自动发现 | 引导使用“手动输入地址”或“扫码/短码配对” |
| `RELAY_DISABLED_BY_POLICY` | `drop_shelf` / `modal` / `main_window` | 无法局域网直连，且当前设置已关闭加密中继 | 提供“前往设置开启中继”直达入口 |
| `RELAY_UNREACHABLE` / `RELAY_RATE_LIMITED` | `main_window` / `modal` | 中继服务暂时不可达或请求过于频繁 | 稍后重试或切回同一局域网直连 |
| `RELAY_PAYLOAD_LIMIT_EXCEEDED` | `drop_shelf` / `main_window` | 本次内容超出加密中继单次大小限制 | 建议切至同一局域网直连或分批发送 |
| `TRUST_KEY_MISMATCH` | **阻塞 `modal`** | 已信任设备的身份密钥发生变更，为防冒充已中止连接 | 核对新旧指纹后选择“保持拦截”或显式确认重置密钥 |
| `TRUST_PEER_BLOCKED` | `main_window` | 该设备已被屏蔽，无法发起传输 | 需在设备详情中解除屏蔽后再试 |
| `RATE_LIMITED` | `drop_shelf` / `main_window` / PIN 输入 `modal` | 请求或验证尝试过于频繁，已被暂时限制 | 提示稍候片刻后再试 |
| `PAIRING_INVALID_PAYLOAD` / `PAIRING_CODE_EXPIRED` | 配对 `modal` | 配对码无效或已过期 | 提示在发起方刷新邀请码后重新扫码或输入 |
| `PAIRING_VERIFICATION_FAILED` / `PAIRING_REJECTED_BY_USER` | 配对 `modal` | 验证码核验未通过或对端已拒绝配对 | 关闭或重新发起配对 |
| `WEB_SESSION_TOKEN_INVALID` / `TIMEOUT_WEB_SESSION_EXPIRED` | 网页会话 `modal` | 当前网页会话链接已失效或已过期 | 隐藏旧二维码，提供“创建新会话” |
| `WEB_SESSION_NOT_APPROVED` | 网页会话 `modal` | 未批准的浏览器连接已被拒绝 | 无须额外操作，可继续等待目标访客接入 |
| `TRANSFER_REJECTED_BY_USER` | `main_window` / `tray` | 对方拒绝了本次传输 | 确认后可重新发起 |
| `TRANSFER_REJECTED_BY_POLICY` | `main_window` / `modal` | 对方当前暂停接收，或本机策略禁用了该功能 | 提示检查接收策略或网页会话总开关 |
| `STORAGE_PATH_NOT_WRITABLE` | `settings` / `incoming_prompt` | 所选接收文件夹不可写或不存在 | 引导重新选择可写目录（严禁静默改写其他路径） |
| `STORAGE_INSUFFICIENT_SPACE` | `incoming_prompt` / `main_window` | 目标磁盘剩余空间不足以保存本次内容 | 提示清理磁盘空间或更换目标目录后重试 |
| `STORAGE_ITEM_NOT_FOUND` / `STORAGE_IO_ERROR` | `drop_shelf` / `main_window` | 源文件已被移动、删除或读取失败 | 标出失效条目供移除或重新选择 |
| `PATH_TRAVERSAL_REJECTED` / `PATH_SYMLINK_REJECTED` / `PATH_INVALID_NAME` | `incoming_prompt` / `main_window` | 对端发送了不安全的文件路径，系统已自动拦截整批传输 | 建议核实发送方来源，无需人工清理残余文件 |
| `INTEGRITY_HASH_MISMATCH` / `INTEGRITY_SIZE_MISMATCH` | `main_window` | 文件校验未通过，损坏数据已自动丢弃 | 提供“重新发送”或提醒发送方重传 |
| `TIMEOUT_OFFER_EXPIRED` | `incoming_prompt` / `main_window` | 对方未在有效时间内确认，本次请求已过期 | 提供“重新发送” |
| `STALE_OPERATION_REJECTED` / `INVALID_STATE_TRANSITION` | 对应操作表面 | 该传输或配对状态已变更，当前操作已失效 | 自动刷新界面状态，不弹出错误阻断框 |
| `RUNTIME_INTERRUPTED` | `main_window` / 历史详情 | 本地服务曾重启，本次未完成传输已中止 | 引导查看历史并一键重新发送 |
| `RUNTIME_LOCK_BUSY` | `main_window` 状态栏 / 启动提示 | 本地传输服务正在切换或被另一进程占用 | 短暂自动重试附着或接管；持续失败时提供手动“重试连接” |
| `RUNTIME_IPC_UNAVAILABLE` | `main_window` 状态栏 / `tray` | 无法连接到正在运行的本地传输服务 | 提示检查本地服务状态并提供“重新连接”或“以本地服务启动” |
| `RUNTIME_DETACH_UNSUPPORTED` | `main_window` 状态栏（如诊断透传） | 当前临时运行模式不支持将传输转入后台继续运行 | 保持前台等待，或引导先开启桌面常驻/后台服务 |
| `RUNTIME_OWNER_SHUTTING_DOWN` | `main_window` 状态栏 / `tray` | 当前托管的本地传输服务正在关闭 | 自动收起瞬态确认弹窗；若由临时命令行宿主退出触发则无缝接管托管，否则提示服务已停止 |

---

## 5. 设计取舍（Why Not）

- **为什么常驻菜单栏 / 系统托盘而不强制保持主窗口打开？**  
  即时传输的高频场景是随时接收他人发来的文件或顺手拖出当前工作区的文件，强制占住桌面主窗口会打断日常工作流。常驻 `tray` 既保障接收可达性与一步发送剪贴板，又把详细管理留在按需唤起的 `main_window`。
- **为什么悬浮投放架采用 `draft` 暂存批次而非首次拖入即立刻发送？**  
  桌面用户常需从多个不同文件夹、浏览器或编辑器中分次收集文件、链接与说明文本后再一并发往同一台设备。通过 `draft` 暂存批次允许自由增删、预览总大小并在发送前完成目标协议能力预检，避免误拖触发多次碎片化传输要约。
- **为什么第三方协议入站弹窗隐藏“始终信任 / 屏蔽此设备”而仅提供停用协议入口？**  
  长期公钥钉扎与 `TrustRecord` 严格限定于 OmniDrop 协议（`omnidrop`），第三方协议缺乏跨会话可钉扎的身份承诺。隐藏持久化信任按钮可防止用户误以为第三方设备可开启自动接收，同时通过强制人工确认与“停用该协议”直达入口清晰收口骚扰风险。
- **为什么遇到不支持目录或纯文本的第三方协议时在发送前明确拦截，而不是静默切换协议或自动打包？**  
  静默切换协议会悄然改变加密与信任边界，静默将目录压缩成归档则会改变载荷形态并增加临时磁盘占用。通过发送前能力预检直接提示原因并让用户显式切换兼容协议或调整条目，保持传输语义透明可控。
- **为什么仅支持显式单次剪贴板快照而不提供后台自动同步？**  
  后台静默镜像剪贴板会在用户复制密码、令牌或私密文本时无感知外泄，并在多机并发时造成覆盖冲突。限定为 `tray` 或快捷键主动触发的单次快照（`is_clipboard_snapshot = true`），兼顾便捷性与明确授权边界。
- **为什么收到的 `link` 与可执行文件绝不在完成时自动打开？**  
  自动拉起浏览器或打开接收文件会放大恶意链接与伪装文档的攻击面，尤其在 `trusted_only` 自动接收或临时网页访客场景下风险极高。统一采用“完成提示 + 用户主动点击打开/定位”可确保每次执行都有显式意图。
- **为什么 `trust.key_mismatch` 必须以强阻断模态告警而非非阻塞横幅呈现？**  
  可被忽略的横幅容易被用户错过，导致后续误以为设备仍然安全或反复触发连接失败。强阻断模态直观并排展示新旧指纹，把“保持拦截”设为默认安全路径，守住公钥钉扎的防中间人底线。

---

## 6. 未决问题（Open Questions）

- **悬浮投放架的默认全局快捷键与屏幕边缘拖拽唤起灵敏度**：在多显示器拼接桌面环境下，边缘拖拽触发热区是否默认开启、以及与系统自带窗口贴边手势冲突时的避让规则，待桌面端交互原型验证后收敛。
- **剪贴板快照历史记录的快捷脱敏能力**：延续 [core.md](../core.md) 中的待决项，桌面端历史列表是否对 `is_clipboard_snapshot == true` 的文本条目默认折叠明文内容（点击后展开/复制）或提供独立清理过滤项，待与移动端历史视图对齐后统一确定。
