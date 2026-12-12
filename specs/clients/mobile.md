# OmniDrop 移动端客户端规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](../README.md) · [core.md](../core.md) · [adapters.md](../adapters.md) · [transport.md](../transport.md) · [protocol.md](../protocol.md) · [web.md](./web.md)

## 1. 概述与定位

本文档定义 OmniDrop 移动端原生客户端（`DeviceKind = mobile`）的表面模型、功能落位、多协议适配器管理与设备卡片交互、系统分享交接语义、前后台生命周期约束、配对与网页宿主交互、接收内容落盘与文案规范。

移动端客户端本身不维护独立的业务状态机，而是作为本地运行时引擎的交互表现层，通过 [protocol.md](../protocol.md) 定义的本地控制 API 发起操作，并通过订阅有序事件流（`events.subscribe`）驱动界面更新。本地运行时在统一内核语义下承载 OmniDrop 协议（`omnidrop`）与可插拔第三方互通协议适配器（`quick_share`、`airdrop`、`localsend`，详见 [adapters.md](../adapters.md)）。移动端主应用与系统分享表面共享同一本地设备身份（`LocalIdentity`）、持久化信任表（`TrustRecord`，严格仅限 `omnidrop`）、接收与协议策略（`ReceiveSettings`）及实时适配器状态（`ProtocolAdapterState`）。

### 明确非目标（Non-Goals）

- **不承诺长期静默后台传输或常驻后台发现**：遵循移动操作系统电源与进程回收机制，不试图通过隐蔽保活手段绕过系统挂起限制。
- **不后台自动监听或镜像系统剪贴板**：剪贴板发送仅限用户主动点击触发的单次快照（`TransferItem.is_clipboard_snapshot = true`）。
- **不做相册全量云同步或媒体有损转码**：按用户显式选择传输原始文件与媒体载荷，执行完整性与精确字节长度校验（`omnidrop` 强制校验 `sha256`）保障原样一致。
- **不替第三方互通协议扩展持久化信任或静默协议回退**：第三方协议（`quick_share`、`airdrop`、`localsend`）严禁写入 `TrustRecord` 或自动接收，且 `omnidrop` 失败时严禁静默切换至第三方协议。

---

## 2. 表面模型与声明式功能落位

移动端将持久导航界面、系统级分享入口与高优先级模态交互严格分离，避免设置项或低频管理功能污染即时传输主路径，也避免系统分享扩展承载过重逻辑。

### 2.1 表面角色定义

| 表面标识 | 表面形态 | 职责与生命周期 |
| --- | --- | --- |
| **主应用：附近与发送（`main_nearby`）** | 主应用持久导航页 | 展示经多协议去重聚合的附近在线 `Device`（含协议徽章与单次协议选择）、快速发起文件/媒体/文件夹/文本/链接/剪贴板快照发送、进入 `omnidrop` 扫码配对、托管免安装网页会话与手动地址探测。 |
| **主应用：传输与历史（`main_activity`）** | 主应用持久导航页 | 展示进行中的 `Transfer`（含 `Transfer.protocol`、`ChannelKind` 与出站等待确认期间的短核验码 `Transfer.verification_code`）实时进度与取消控制，以及历史终态记录回溯、快捷打开/复制、重发与历史清理。 |
| **主应用：设备与信任（`main_trust`）** | 主应用持久导航页 | 管理持久化 `TrustRecord`（严格仅限 `omnidrop` 身份的 `trusted` / `untrusted` / `blocked`）、核验设备指纹、发起本机 `omnidrop` 配对邀请。 |
| **主应用：设置（`main_settings`）** | 主应用持久导航页 | 编辑本机 `display_name`、查看本机 `key_fingerprint`、维护 `ReceiveSettings` 策略项、管理协议适配器启停与安全配置（`adapter.list` / `adapter.set_enabled` / `settings.update(protocol_configs)`），并动态展示各协议的 `AdapterStatus`、`AdapterDirectionSupport` 与通道可用能力。 |
| **系统分享表面（`share_extension`）** | 操作系统分享面板扩展 | 从任意外部应用一键接收分享内容，按所选目标协议的 `ProtocolAdapterCapabilities` 执行发送前能力预检，支持手动切换目标协议、输入可选 `verification_pin` 与短传输直发期间展示出站短核验码（`Transfer.verification_code`），短传输直发或暂存交接给主应用继续执行；完成或取消后即刻退出。 |
| **扫码与配对浮层（`qr_sheet`）** | 模态浮层 | 专用于 `omnidrop` 的摄像头扫码接入配对邀请或短码手动输入、展示本机配对二维码、执行双端短验证码（`sas_code`）与指纹核验。 |
| **入站传输确认弹窗（`incoming_offer_prompt`）** | 高优先级模态弹层 | 响应需人工确认的入站 `transfer.offer_received`（所有 `protocol != omnidrop` 入站一律在此强制确认），展示发送方名称、`Transfer.protocol` 徽章、`omnidrop` 信任状态、通道、条目摘要、总字节数、可选短核验码（`verification_code`）与过期倒计时（`expires_at`），执行接受或拒绝。 |
| **密钥变更阻断告警（`key_mismatch_alert`）** | 最高优先级不可轻触关闭阻断弹层 | 响应 `omnidrop` 的 `trust.key_mismatch` 或 `TRUST_KEY_MISMATCH`，强制中断当前连接并对比新旧指纹，防范中间人伪冒。 |

### 2.2 声明式功能落位矩阵

| 功能模块 | `main_nearby` | `main_activity` | `main_trust` | `main_settings` | `share_extension` | `qr_sheet` | `incoming_offer_prompt` | `key_mismatch_alert` |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| 多协议在线设备发现、协议徽章与通道状态 | 允许 | — | — | — | 允许（精简列表） | — | — | — |
| 单次传输协议切换与能力预检（`target_protocol` / `protocol`） | 允许 | — | — | — | 允许 | — | — | — |
| 发送文件/媒体/目录/文本/链接 | 允许 | — | — | — | 允许（来自外部应用） | — | — | — |
| 显式单次剪贴板快照发送 | 允许 | — | — | — | — | — | — | — |
| 发送端 PIN 输入（`ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID`） | 允许 | — | — | — | 允许 | — | — | — |
| 手动地址探测（`discovery.probe_endpoint`，仅 `omnidrop`） | 允许 | — | — | — | — | 允许（辅入口） | — | — |
| 活动传输进度、协议标识、出站短核验码（`verification_code`）与取消 | 顶部紧凑条 | 允许（完整） | — | — | 仅短传输内联 | — | — | — |
| 传输历史查看、打开与清理 | — | 允许 | — | — | — | — | — | — |
| 扫码配对与 `sas_code` 确认（仅 `omnidrop`） | 入口触发 | — | 入口触发 | — | — | 允许 | — | — |
| 发起配对邀请二维码（仅 `omnidrop`） | — | — | 允许 | — | — | 允许 | — | — |
| 托管免安装网页会话（`WebSession`，锁定 `omnidrop`） | 允许 | — | — | — | — | 允许（扫码/展示） | — | — |
| 入站要约接受/拒绝、`verification_code` 核验与单次目录/冲突覆写 | — | — | — | — | — | — | 允许 | — |
| `TrustRecord` 升降级与拉黑移除（仅 `omnidrop`） | — | — | 允许 | — | — | — | 仅 `omnidrop` 快捷拉黑 | 允许（显式重置） |
| 密钥冲突指纹对比与显式重绑（仅 `omnidrop`） | — | — | 状态标记 | — | — | — | — | 允许 |
| 协议适配器启停、PIN 配置与宿主机状态（`adapter.list` / `adapter.set_enabled`） | 仅精简降级提示 | — | — | 允许 | — | — | 仅跳转设置（第三方） | — |
| 本机身份名称与 `ReceiveSettings` 配置 | 仅可见性快捷状态 | — | — | 允许 | — | — | — | — |

---

## 3. 多协议设备视图、协议选择与适配器设置

### 3.1 动态协议适配器状态与设置（`main_settings`）

移动端在 `main_settings` 挂载独立的“互通协议”分区，通过 `adapter.list`、`settings.get` 与 `transport.get_capabilities` 初始化，并实时响应 `adapter.state_changed` 事件，以数据驱动方式反映当前移动宿主机的真实硬件与权限条件：

1. **核心协议不可禁用**：
   - `omnidrop` 固定置顶展示为“核心协议（始终启用）”，界面**不渲染**关闭开关（严禁调用 `adapter.set_enabled(omnidrop, false)` 或在 `settings.update(protocol_configs)` 中将其设为 `enabled = false`，以免触发 `INVALID_ARGUMENT`）。
   - 若局域网权限受限，`omnidrop` 如实呈现 `degraded` 提示，同时标明跨网加密中继与手动配对仍可按策略工作。
2. **第三方适配器启停与配置**：
   - 对 `quick_share`、`airdrop` 与 `localsend`，开关变更调用 `adapter.set_enabled(protocol, enabled)`（或通过 `settings.update(protocol_configs)` 批量提交），即时生效并同步刷新 `ProtocolAdapterState`。当关闭正在运行的适配器且该协议存在在途传输（`offering | waiting_acceptance | transferring | verifying`）时，界面须弹出确认提示（或清晰告知）：停用将立即取消该协议的全部在途传输（`TRANSFER_CANCELLED_LOCAL`）并清理未提交暂存文件，同时保留已原子提交的条目、已完成历史记录及现有 `draft` 草稿。
   - **可选接收 PIN 配置**：仅当对应适配器声明 `capabilities.supports_pin_verification == true`（如 `localsend`）时，才在展开项中渲染“接收时需要 PIN 校验”（对应 `ProtocolAdapterConfig.require_pin`）及本地 PIN 设置入口；对 `supports_pin_verification == false` 的协议绝不展示该控件（避免触发 `ADAPTER_CAPABILITY_UNSUPPORTED`）。界面依据只读状态字段 `ProtocolAdapterConfig.pin_configured` 显示“已设置 / 未设置”，修改或首次设定时通过 `settings.update({ protocol_configs })` 传入只写字段 `pin`：当 `pin_configured == false` 且用户开启 `require_pin = true` 时，界面必须要求同时输入非空 `pin` 才允许提交（避免触发 `INVALID_ARGUMENT`）；输入框默认掩码显示，且客户端严禁缓存明文或写入任何诊断日志。
   - 顶部或同页的 `ReceiveSettings.discoverable` 总开关同时控制 `omnidrop` 与全部已启用第三方协议的被动可见性广播。
3. **动态 `AdapterStatus` 与 `AdapterDirectionSupport` 展示规则**：
   - 客户端不得对不同移动平台硬编码能力假设，必须严格按运行时返回的 `status`、`direction_support` 与 `status_reason_code` 呈现：
     - `status == available` 且 `direction_support == send_and_receive`：展示“可用（双向收发）”。
     - `status == unsupported`（`direction_support == none`，`status_reason_code == ADAPTER_UNSUPPORTED_ON_HOST`）：例如当前移动宿主机硬件或系统能力不支持 `airdrop` 或 `quick_share` 时，启停开关保持禁用态，并在该项下方以简明通俗文案说明“当前设备系统不支持此互通协议”，不提供无效开启入口。
     - `status == degraded`：如实标注当前生效方向——`send_only`（“仅支持发送”）、`receive_only`（“仅支持接收”）、`none`（“当前不可用”），或在非致命链路退化时保留 `send_and_receive`（“受限（双向收发）”），并按 `status_reason_code` 给出明确恢复指引（例如因蓝牙未开或无权限导致的 `ADAPTER_BLUETOOTH_REQUIRED`、因无线直连不可用导致的 `ADAPTER_WIFI_DIRECT_UNAVAILABLE`，或缺少局域网发现权限导致的 `DISCOVERY_PERMISSION_DENIED`）。
     - `status == disabled`（`status_reason_code == ADAPTER_DISABLED_BY_USER`）：展示“已关闭”，停用后该协议的发现端点立即从附近设备列表移除，已中断的在途传输收敛为已取消并清理未提交暂存文件，已完成的传输历史与既有草稿保持不变。

### 3.2 多协议去重设备卡片与单次协议切换（`main_nearby`）

1. **去重设备卡片与协议徽章**：
   - 附近设备列表依据 `runtime.snapshot` 的 `devices[]` 及 `device.discovered` / `device.updated` / `device.lost` 实时渲染。同一物理设备经运行时确定性关联信号聚合后的 `Device` 仅展示为一张卡片（严禁界面层按 `display_name` 自行合并，详见 [adapters.md](../adapters.md)）。
   - 卡片清晰展示：清洗后的 `display_name`、`device_kind` 图标、`supported_protocols` 协议徽章组（将默认 `preferred_protocol` 置首高亮；只要包含 `omnidrop` 端点则 `preferred_protocol` 恒为 `omnidrop`）、可达通道摘要（`available_channels`，如局域网直连、近场直连或加密中继），以及仅对 `omnidrop` 身份生效的 `trust_level` 徽标或 `key_mismatch` 阻断警示。
2. **显式单次协议选择器（Per-Transfer Override）**：
   - 当目标 `Device` 暴露多个具备发送能力的协议端点时，在发送确认条或目标选择面板中提供显式的单次协议选择器：
     - 默认选中 `Device.preferred_protocol`（`omnidrop` 优先）；
     - 用户可针对本次发送手动切换至其他可用协议（草稿阶段写入 `Transfer.target_protocol`，提交时通过 `transfer.submit_draft(..., protocol)` 或 `transfer.create_and_send(..., protocol)` 显式下发）；
     - 协议选项同时标注本机该适配器的实时可用性，对 `unsupported`、`disabled` 或 `direction_support` 不允许发送（`receive_only` / `none`）的协议置灰并标明简短原因。
   - 一旦传输进入 `offering`，`Transfer.protocol` 与 `Transfer.channel` 永久锁定；若 `omnidrop` 传输失败，客户端绝不静默改用第三方协议重试，也不提供后台自动降级选项。
3. **发送前能力预检与 PIN 核验**：
   - 在提交前，客户端对照目标协议适配器的 `ProtocolAdapterCapabilities` 校验待发条目的 `ItemKind` 与 `size_bytes`（例如向 `supports_directories == false` 的 `quick_share` / `airdrop` 发送文件夹，或向 `supports_text == false` 的 `airdrop` 发送纯文本时，即时置灰该协议并提示改用支持该类型的协议；若仍触发 `ADAPTER_CAPABILITY_UNSUPPORTED`，清晰告知不支持的条目类型与可选替代协议）。
   - 当对端接收方启用 PIN 保护（如 `localsend` 开启 `require_pin`），提交返回 `ADAPTER_PIN_REQUIRED` 时弹出简洁 PIN 输入框，用户输入后携带 `verification_pin` 重新调用 `transfer.submit_draft` 或 `transfer.create_and_send`；返回 `ADAPTER_PIN_INVALID` 时就地提示“验证码不正确，请向对方确认后重试”，触发 `RATE_LIMITED` 时提示稍后再试。
   - **出站短核验码展示（`Transfer.verification_code`）**：向需要核验码比对的协议（如 `quick_share`）发起出站传输并进入 `waiting_acceptance` 时，运行时通过 `transfer.state_changed`（及重连时的 `runtime.snapshot`）携带瞬态 `Transfer.verification_code`；客户端须在 `main_nearby` 顶部活跃传输紧凑条与 `main_activity` 对应活动传输卡片中显著展示该短核验码，便于发送方用户与接收端设备屏幕核对一致（传输离开 `waiting_acceptance` 后自动隐藏，不落盘）。
4. **`omnidrop` 专属操作收口**：
   - 仅当 `Device.supported_protocols` 包含 `omnidrop` 时，设备卡片及详情操作菜单才显示“配对信任”（`pairing.join`）与“管理信任 / 屏蔽”（`trust.set_level` / `trust.remove`）；对仅通过 `quick_share`、`airdrop` 或 `localsend` 发现的纯第三方设备，一律隐藏上述配对与信任入口。

---

## 4. 系统分享表面交接（System Share Surface Handoff）

系统分享表面（`share_extension`）允许用户在相册、文件管理器、浏览器、笔记或通讯等外部应用中，直接通过操作系统分享菜单将内容发送至附近支持 `omnidrop` 或第三方互通协议的设备，无需先切换回主应用再重新挑选素材。

### 4.1 支持的外部载荷类型

- **文件（`ItemKind = file`）**：文档、压缩包、音频、任意通用文件，以及单张或多张照片与视频（优先保留原始文件字节与原始文件名）。
- **文件夹（`ItemKind = directory`）**：当操作系统分享面板提供目录引用时，按相对路径展开为 `directory` 与子 `file` 条目集合。
- **纯文本（`ItemKind = text`）**：选中的文字片段，作为 UTF-8 内联文本（`inline_text`）封装。
- **链接（`ItemKind = link`）**：网页或应用分享的标准安全 URI，作为规范化链接条目封装。

### 4.2 内存受限扩展的多协议预检与交接语义

移动操作系统对分享扩展施加严格的内存上限与运行时间限制。`share_extension` 必须遵循**引用优先、能力预检、流式暂存、大传输交接主应用**的分层策略：

```mermaid
flowchart TD
    ExtApp["外部应用触发系统分享"] --> ShareExt["启动 share_extension"]
    ShareExt --> Inspect["解析分享载荷元信息（ItemKind 与大小，不整块加载大文件到内存）"]
    Inspect --> Stage["将必要临时引用/流式副本写入共享应用容器，调用 transfer.create_draft"]
    Stage --> PickTarget["用户选择目标在线 Device（含协议徽章与可选协议切换）或活动 WebSession"]
    PickTarget --> CapCheck{"校验所选载荷 ItemKind 与大小是否满足目标 ProtocolAdapterCapabilities ?"}
    CapCheck -- "不满足" --> CapBlocked["阻止提交并提示不兼容原因（ADAPTER_CAPABILITY_UNSUPPORTED），引导改选协议或返回调整"]
    CapCheck -- "满足" --> SizeCheck{"是否适合扩展内短时直发？（如 text/link 或小体量直连文件）"}
    SizeCheck -- "是" --> DirectSend["调用 transfer.submit_draft(transfer_id, target, protocol?, verification_pin?)"]
    DirectSend --> PinCheck{"是否返回 ADAPTER_PIN_REQUIRED / ADAPTER_PIN_INVALID ?"}
    PinCheck -- "是" --> PromptPin["弹出 PIN 输入框重新提交 verification_pin"]
    PromptPin --> DirectSend
    PinCheck -- "否" --> DirectRes{"传输结果"}
    DirectRes -- "成功" --> CleanDone["清理扩展临时副本并收起分享面板"]
    DirectRes -- "超时/切大流量/用户点转入主应用" --> Handoff["携带 transfer_id（含已选 target_protocol）唤起主应用承接"]
    SizeCheck -- "否（大文件/多文件/目录/跨网中继/耗时近场握手）" --> Handoff
    Handoff --> MainApp["主应用通过 runtime.snapshot 接管 draft 或活动 Transfer，前台继续传输"]
    ShareExt -. "用户取消或系统强杀扩展" .-> Cleanup["取消未提交 draft（或由运行时重启恢复收敛）并清理共享容器临时文件"]
```

核心契约与边界规则如下：

1. **禁止整文件读入内存**：处理图片、视频或文档时，必须以文件句柄流式读取或直接传递系统可访问的文件引用，严禁将整个载荷读入扩展进程内存缓冲区。
2. **共享容器暂存与草稿创建**：对于外部应用仅授予扩展临时访问权限的载荷，扩展以流式拷贝写入本机主应用与扩展共享的专用应用容器临时区，随后通过 `transfer.create_draft(items, target_protocol?)` 创建 `Transfer`（`state = draft`），记录 `item_count` 与 `total_bytes`。
3. **多协议选择与发送前能力预检**：
   - `share_extension` 的精简设备列表同样展示去重后的 `Device`、`supported_protocols` 徽章与默认高亮的 `preferred_protocol`（`omnidrop` 优先），支持用户单次切换本次发送协议（更新 `target_protocol` 或在 `transfer.submit_draft` 中传入 `protocol`）。
   - **载荷能力前置校验**：扩展在展示目标设备及提交前，必须将当前分享载荷的全部 `ItemKind` 与单条目大小对照目标协议的 `ProtocolAdapterCapabilities`（`supports_files`、`supports_directories`、`supports_text`、`supports_links`、`max_single_item_bytes`）与 `direction_support`：
     - 若用户向 `airdrop` 分享纯文本（`supports_text == false`），或向 `quick_share` / `airdrop` 分享文件夹（`supports_directories == false`），扩展须在点击发送前即刻拦截并给出清晰可读提示（如“该设备当前的互通协议不支持发送文件夹，请改选其他协议”），不静默打包归档，也不静默切换协议；
     - 若目标 `Device` 同时支持 `omnidrop` 或 `localsend` 等兼容协议，在提示内直接提供一键切换至兼容协议的选项；若运行时返回 `ADAPTER_CAPABILITY_UNSUPPORTED`，同样呈现清晰反馈而非笼统报错。
   - **PIN 核验交互**：在扩展内调用 `transfer.submit_draft` 遇到 `ADAPTER_PIN_REQUIRED` 或 `ADAPTER_PIN_INVALID` 时，就地展示轻量 PIN 输入面板，供用户输入接收端 PIN 并携带 `verification_pin` 重新提交（不丢失已暂存 `draft`）；若触发 `RATE_LIMITED` 则提示稍后重试。
4. **短传输直发与大传输交接**：
   - 当载荷为 `text`、`link` 或总字节数较小的同局域网直连文件时，用户点选目标设备且通过能力预检后，扩展可直接调用 `transfer.submit_draft` 发起 `offering` 并在扩展内完成发送；若直发进入 `waiting_acceptance` 且运行时通过 `transfer.state_changed` 或 `runtime.snapshot` 下发了 `Transfer.verification_code`，扩展须在内联状态区域显著展示该短核验码供用户与接收方屏幕比对；
   - 当载荷为大文件、视频批次、目录树，或目标需要经由 `encrypted_relay` 连通或耗时较长的近场直连握手时，扩展在锁定目标与 `target_protocol` 后应直接提示并唤起主应用（携带 `transfer_id`），由主应用在前台执行 `transfer.submit_draft` 或接管进行中的传输，避免扩展被操作系统强行终止；
   - 若用户尚未在扩展内选定目标或希望补充/调整条目，也支持一键“在主应用中继续”，保留当前 `draft` 供主应用通过 `transfer.update_draft` 继续编辑。
5. **中断、取消与临时副本清理**：
   - 用户在 `share_extension` 点击取消或关闭面板时，调用 `transfer.cancel` 将 `draft` 迁移至 `cancelled` 并立即删除共享容器内该草稿关联的临时副本；
   - 若扩展在暂存或直发中途因内存超限或时间配额耗尽被操作系统强杀，运行时在下次主应用启动恢复时（或共享运行时检测到会话断连后）自动将该未终结 `Transfer` 收敛为 `failed`（`RUNTIME_INTERRUPTED` 或 `CONNECTION_RESET`），并执行暂存区垃圾回收，避免共享容器残留孤立大文件耗尽设备空间。

---

## 5. 移动端生命周期、后台约束与权限降级

### 5.1 前后台运行与中断收敛语义

| 应用状态 | 发现、适配器与广播行为 | 传输与网页会话行为 | 异常与恢复契约 |
| --- | --- | --- | --- |
| **前台活跃** | `discovery.start` 驱动 `omnidrop` 及全部已启用且状态为 `available \| degraded` 的第三方适配器；`discoverable == true` 时同步刷新各已启用协议的在线宣告 | 全速执行 `lan_direct`、`proximity_direct`、`encrypted_relay` 传输与 `omnidrop` `web_local` / `web_relay` 托管 | 网络接口切换、蓝牙开关变更或休眠唤醒时，立即重评各协议 `ProtocolAdapterState` 并派发 `adapter.state_changed`、`device.updated` / `device.lost`（`network_change`） |
| **切入后台（短期受限窗口）** | 停止主动扫描，按操作系统策略暂停局域网与近场广播 | 若存在活动 `Transfer`，向系统申请短暂后台执行窗口或前台状态通知，尽力完成收尾；不接受新的大传输挂在后台长期空转 | 后台窗口即将耗尽时发出本地通知提醒用户返回前台继续 |
| **系统挂起 / 进程被回收** | 发送或隐式进入下线状态 | 操作系统切断网络套接字、近场无线链路或终止进程；对端收到断连，本机未终结 `Transfer` 在恢复时收敛为 `failed`（`CONNECTION_RESET` / `TIMEOUT_TRANSFER_IDLE` / `RUNTIME_INTERRUPTED`）；活动 `WebSession` 立即失效进入 `expired` | 清理全部未提交暂存文件，保留已原子提交的单条 `TransferItem`（`final_path`） |
| **重返前台** | 重新调用 `discovery.start` 与 `discovery.refresh` | 客户端检测事件流 `epoch`（`LocalIdentity.runtime_epoch`）是否变化；若变化或游标越界，先接收 `runtime.snapshot`（包含 `identity`、`settings`、`adapters[]`、`devices[]`、`active_transfers[]`、`active_web_sessions[]`）原子重建状态，随后继续消费 `adapter.state_changed` 等增量事件 | 对因后台挂起中断的传输清晰提示原因，提供“重新发送”动作（创建新 `transfer_id`） |

### 5.2 大传输与网页宿主期间的防休眠引导

- 只要存在处于 `transferring` / `verifying` 的活动 `Transfer`（涵盖所有协议），或本机正托管处于 `active` / `paired` 的 `WebSession`，客户端必须向操作系统申请保持屏幕常亮（禁止自动息屏锁屏触发网络或无线链路休眠），并在活动传输条或会话页内给出简短提示：“传输期间请保持应用在前台”。
- 当所有活动传输进入终态且所有活动 `WebSession` 进入 `closed` / `expired` 后，客户端必须立即释放屏幕常亮锁定，避免额外耗电。

### 5.3 操作系统权限提示与硬件能力降级体验

所有敏感权限均遵循**按需触发、明确说明、拒绝后优雅降级**原则，禁止首次冷启动连续弹窗轰炸：

| 权限或硬件能力类别 | 触发时机 | 缺失/拒绝时的规范错误或信号 | 降级体验与恢复引导 |
| --- | --- | --- | --- |
| **局域网访问权限** | 首次进入 `main_nearby` 启动 `discovery.start` 时 | `DISCOVERY_PERMISSION_DENIED` 或 `runtime.warning` | 附近设备区域显示内联说明卡片与“前往系统设置开启”按钮；不阻塞跨网 `omnidrop` 配对与中继传输（当 `allow_encrypted_relay == true` 时仍可通过 `qr_sheet` 扫码/短码或 `web_relay` 收发）。 |
| **蓝牙与近场发现权限** | 用户在 `main_settings` 启用或使用依赖蓝牙发现的互通协议（如 `quick_share`、`airdrop`）时 | `ADAPTER_BLUETOOTH_REQUIRED`（`adapter.state_changed` 迁移至 `degraded`） | 仅影响对应近场互通适配器，绝不阻塞 `omnidrop` 与 `localsend` 局域网传输；在 `main_settings` 对应协议项与 `main_nearby` 顶部提供紧凑提示（“需要开启蓝牙并授予权限以发现附近互通设备”）及快捷前往系统设置入口。 |
| **近场点对点无线直连（Wi-Fi Direct / 近场无线）** | 发起或等待 `proximity_direct` 近场直连传输时 Wi-Fi 关闭、资源被占用或当前不可用 | `ADAPTER_WIFI_DIRECT_UNAVAILABLE`（`adapter.state_changed` 迁移至 `degraded`） | 不静默切换协议；清晰提示“当前无法建立近场无线直连，请开启无线网络或稍后重试”；若目标设备同时支持其他可用协议，引导用户手动切换后重新发送。 |
| **相机权限** | 用户主动打开 `qr_sheet` 扫描二维码时 | 系统权限拒绝状态 | `qr_sheet` 自动切至“手动输入配对码 / 地址”视图，并在顶部提供前往系统设置开启相机的入口，不影响任何配对或网页会话功能。 |
| **存储与接收目录权限** | 修改 `ReceiveSettings.receive_directory` 或接受入站文件落盘时 | `STORAGE_PATH_NOT_WRITABLE` / `STORAGE_INSUFFICIENT_SPACE` | 严禁静默写入其他未授权目录；`transfer.accept` 拒绝落盘并弹出清晰引导，允许用户重新选择可写目录或清理存储空间。发送照片/视频时优先调用系统一次性选择器，无需申请全盘相册读写权限。 |
| **系统通知权限** | 首次有活动传输切入后台或用户开启入站提醒时 | 系统通知被关闭 | 不影响前台入站确认弹窗（`incoming_offer_prompt`）与全部收发功能，仅降级为应用内横幅提示。 |

---

## 6. 配对、信任管理与免安装网页宿主

> **协议作用域边界**：本节全部配对（`pairing.*`）、持久化信任管理（`trust.*`、`TrustRecord`）、`trusted_only` 自动接收、密钥变更告警（`trust.key_mismatch`）与免安装网页会话（`WebSession`）均严格限定于 OmniDrop 协议（`omnidrop`）身份（`ProtocolAdapterCapabilities.supports_trust_pinning == true` / `supports_web_session == true`）。纯第三方互通设备不具备上述入口。

### 6.1 设备配对与信任管理（仅 `omnidrop`）

1. **扫码、短码与同局域网直连配对（`qr_sheet`）**：
   - 用户可在 `qr_sheet` 扫描桌面端或其他移动端展示的二维码或手动输入 `pairing_code`，也可在 `main_nearby` 对已发现的 `omnidrop` 设备直接发起配对，客户端统一调用 `pairing.join`（传入 `qr_payload`、`pairing_code` 或 `peer_device_id`）；
   - 握手成功后，界面并排展示对端 `display_name`、`device_kind`、本端与对端核对指纹（`key_fingerprint`）及 6 位短验证码（`sas_code`）；
   - 用户核对一致并点击确认后，调用 `pairing.confirm(pairing_id, expected_key_fingerprint)` 完成公钥钉扎并写入 `TrustRecord`（`TrustLevel = trusted`）；点击取消或核对不符则调用 `pairing.reject`。
   - 本机作为被扫方时，调用 `pairing.create_invitation` 展示一次性二维码与 `pairing_code`（含 `expires_at` 倒计时）；收到 `pairing.requested` 事件时弹出核验确认。
   - 若遭遇 `PAIRING_INVALID_PAYLOAD`、`PAIRING_CODE_EXPIRED`、`PAIRING_VERIFICATION_FAILED`、`PAIRING_REJECTED_BY_USER` 或 `STALE_OPERATION_REJECTED`，给出对应简明提示并允许一键重扫或重新生成邀请。

2. **信任列表与 `AutoAcceptPolicy` 管理**：
   - 在 `main_trust` 中通过 `trust.list` 展示所有持久化 `omnidrop` `TrustRecord`（含 `display_name_snapshot`、`device_kind`、`key_fingerprint`、`trust_level`、`paired_via`、`last_verified_at`）；
   - 支持调用 `trust.set_level` 调整为 `trusted`、`untrusted` 或 `blocked`，以及调用 `trust.remove` 清除信任与钉扎记录；切换为 `blocked` 前明确提示“将立即中断与该设备进行中的传输并静默拒收其后续请求”；
   - 在 `main_settings` 中管理 `ReceiveSettings.auto_accept_policy`（`always_ask` / `trusted_only` / `never_receive`）与可选的 `max_auto_accept_bytes`：
     - 选择 `trusted_only` 时，明确说明**仅对已信任且无安全冲突的 OmniDrop 客户端设备自动接收**；超出单次大小上限、来自网页访客、以及**全部第三方互通协议（Quick Share / AirDrop / LocalSend）**发来的传输一律仍需手动确认（即使同一台物理设备已信任其 OmniDrop 协议身份）。
     - 选择 `never_receive` 时，明确说明将暂停接收所有未主动邀请的入站请求（含全部第三方互通协议），仅主动开启并批准的网页会话上传可进入人工确认。

3. **密钥变更安全阻断（`TRUST_KEY_MISMATCH`）**：
   - 收到 `trust.key_mismatch` 事件，或在 `discovery.probe_endpoint` / 发起 `omnidrop` 传输时返回 `TRUST_KEY_MISMATCH`，立即弹出不可轻触背景关闭的 `key_mismatch_alert`；
   - 弹窗并排展示该设备名称、此前已钉扎的指纹（`pinned_fingerprint`）与本次观测到的新指纹（`observed_fingerprint`），并强调已自动中止本次连接且不会回退至其他通道或第三方协议；
   - 默认主按钮为“保持阻断并关闭”；仅当用户确认对端确实重装应用或更换密钥后，通过显式次级操作并经二次确认，使用 `trust.key_mismatch` 事件或 `TRUST_KEY_MISMATCH` 错误 `details` 中返回的 `observed_public_key` 调用 `trust.set_level(device_id, trust_level, reset_key_pinning=true, expected_public_key=observed_public_key)` 或重新完成扫码配对以更新钉扎记录，严禁提供“静默忽略”选项。

### 6.2 托管免安装网页会话（Clientless Web Host，锁定 `omnidrop`）

移动端可随时作为宿主开启面向附近或跨网浏览器的临时会话（完整浏览器端交互契约见 [web.md](./web.md)）：

1. **创建会话**：
   - 用户在 `main_nearby` 选择流向模式（`WebSessionMode`：`receive_from_web`、`send_to_web` 或 `bidirectional`）；选择 `send_to_web` 或 `bidirectional` 时可预先绑定待发草稿（`preset_transfer_id`，其 `target_protocol` 若已设置必须为 `omnidrop`）或文件/文本项，随后调用 `web_session.create`（强制锁定 `protocol = omnidrop`；若会话在配对前处于 `active` 时关闭或过期，预绑定的 `draft` 将解除关联并保持完好不丢失）；
   - 若本机关闭了 `ReceiveSettings.allow_web_sessions`，捕获 `TRANSFER_REJECTED_BY_POLICY` 并引导前往设置开启；若本地局域网不可用且 `allow_encrypted_relay == false`，捕获 `RELAY_DISABLED_BY_POLICY` 并提示需开启加密中继或切入同一局域网。
2. **展示接入入口与通道透明度**：
   - 界面展示高对比度二维码（`qr_payload`）、可读短配对码（`pairing_code`）、访问链接（`access_url`）、会话过期倒计时（`expires_at`）及一键复制/系统分享链接按钮；
   - 显著标注当前服务通道状态：“局域网直连”（`web_local`）或“端到端加密中继”（`web_relay`）。
3. **审批浏览器访客与会话收尾**：
   - 监听 `web_session.updated`，当载荷包含 `pending_peer`（`pending_peer_id`、`paired_guest_label`、`remote_hint`）时，在当前会话卡片内弹出显式批准操作，由用户决定调用 `web_session.approve_peer(session_id, pending_peer_id)` 或 `web_session.reject_peer(session_id, pending_peer_id)`；若锚点已失效，按 `STALE_OPERATION_REJECTED` 刷新状态；
   - 进入 `paired` 后展示已连接临时访客标签与实时传输条目；用户可随时点击“结束会话”调用 `web_session.close` 立即作废二维码与令牌并中止未完成传输；
   - `web_guest` 仅限当前会话有效，界面**严禁**提供将其加入长期信任设备的入口。

---

## 7. 接收内容保存、入站确认与错误文案规范

### 7.1 接收落盘与按类型后置交互

所有协议适配器（`omnidrop`、`quick_share`、`airdrop`、`localsend`）的入站载荷均经过统一的路径遍历拦截、符号链接隔离、空间预检、同卷隐藏暂存与原子提交管线：

| `ItemKind` | 运行时落盘与校验行为 | 移动端用户可访问位置与快捷动作 |
| --- | --- | --- |
| `file` | 经路径沙箱与完整性/字节长度校验（`omnidrop` 强制校验 `sha256`）后，按 `conflict_policy_applied` 原子提交至 `receive_directory_applied`，写入 `final_path` 与 `conflict_resolution`。 | 提供“打开”与“在文件应用中查看”；若为照片或视频且未自动归档，额外提供一键“保存到系统相册”；若 `conflict_resolution == skipped`（`STORAGE_CONFLICT_SKIPPED`），清晰标注“已跳过同名文件”。 |
| `directory` | 沙箱内安全创建目录树并逐项原子提交子文件。 | 在传输详情内以目录结构摘要呈现，支持“在文件应用中打开目录”。 |
| `text` | 完整性校验通过后写入 `TransferItem.inline_text`，默认不强制落盘。 | 展示纯文本预览与一键“复制”、“分享”按钮；**严禁**接收后静默覆盖系统剪贴板。 |
| `link` | 核验为合法安全 URI 并写入 `TransferItem.inline_text`。 | 完整展示协议与域名防止地址伪装，提供一键“复制链接”与用户主动触发的“在浏览器中打开”；**严禁**收到后自动拉起浏览器或外部应用。 |

### 7.2 入站传输确认弹窗（`incoming_offer_prompt`）与第三方信任边界

当运行时推送 `transfer.offer_received` 事件（含 `transfer`、`protocol`、`peer_device`、`channel`、`auto_accepted`、可选 `verification_code` 与 `expires_at`）时：

1. **第三方协议强制人工确认铁律**：
   - 全部 `protocol != omnidrop`（`quick_share`、`airdrop`、`localsend`）的入站传输**一律进入 `waiting_acceptance`**（`auto_accepted` 恒为 `false`）并弹出 `incoming_offer_prompt`，即使用户开启了 `AutoAcceptPolicy = trusted_only`，或者该物理设备经去重后在同一张卡片上存在已信任的 `omnidrop` 端点，也**绝不自动接收**。
   - 在 `AutoAcceptPolicy = never_receive` 下，运行时直接静默拒绝全部非主动邀请的对端入站（含第三方协议，返回 `TRANSFER_REJECTED_BY_POLICY`），不弹出确认窗。
2. **弹窗核心信息与协议徽章**：
   - 清晰展示：发送方 `display_name`、`device_kind`、醒目的 **`Transfer.protocol` 协议徽章**（如 OmniDrop / Quick Share / AirDrop / LocalSend）、承载通道（局域网直连 / 近场直连 / 加密中继）、条目总数（`item_count`）、总大小（`total_bytes`）、文件/文本摘要及 `expires_at` 倒计时。
   - 仅当 `protocol == omnidrop` 时展示 `trust_level` 信任状态徽标；当 `protocol != omnidrop` 时附一句简洁提示“通过外部互通协议发来，需手动确认”。
3. **短核验码核对（`verification_code`）**：
   - 若事件载荷包含 `verification_code`（如 `quick_share` 派生短核验码），弹窗显著展示该核验码并提示用户与发送方设备屏幕比对一致；用户明确勾选或点击“核验码一致并接收”后，客户端调用 `transfer.accept(transfer_id, receive_directory?, conflict_policy?, verification_code_confirmed = true)`；未确认核验码前不得发起接受请求（避免触发 `INVALID_ARGUMENT`）。
4. **单次策略覆写与拉黑入口收口**：
   - 允许用户在点击“接收”前单次覆写 `conflict_policy` 或目标保存位置（透传至 `transfer.accept`），未修改则沿用 `ReceiveSettings` 默认值。
   - **快捷拉黑严格限定于 `omnidrop`**：仅当入站传输的 `protocol == omnidrop` 且对端为原生设备（`desktop` / `mobile`，非 `web_guest`）时，次级操作区才提供快捷拉黑入口——经简短确认后调用 `trust.set_level(device_id, trust_level = blocked)`，立即以 `TRUST_PEER_BLOCKED` 拒绝当前要约并中止该设备其他活动 `omnidrop` 传输。
   - 对所有第三方协议入站（`protocol != omnidrop`），**隐藏**“设为信任”与“拉黑此设备”等 `TrustRecord` 操作，改为仅提供“接收”、“拒绝”及可选的“前往设置关闭此协议”快捷入口（跳转至 `main_settings` 对应协议开关）。
5. **过期与撤回自动收起**：
   - 倒计时到达 `expires_at` 或对端撤回（`transfer.state_changed` 迁移至 `expired` / `cancelled`）时自动收起弹窗；若用户迟到点击收到 `STALE_OPERATION_REJECTED` 或 `INVALID_STATE_TRANSITION`，静默收起并轻提示“该传输请求已结束”。

### 7.3 用户可见文案规范与错误码映射

1. **零内部术语泄露**：界面文案严禁暴露规范实体名、枚举值、协议帧名、API 名称、错误码原串或底层存储路径（如不向用户直接展示 `TransferState`、`lan_direct`、`proximity_direct`、`web_relay`、`TRUST_KEY_MISMATCH`、`ADAPTER_*`、`RUNTIME_INTERRUPTED`、`sha256`、`TrustRecord` 等）。统一映射为自然简体中文表达：
   - `lan_direct` / `web_local` -> “局域网直连”
   - `proximity_direct` -> “近场直连”
   - `encrypted_relay` / `web_relay` -> “加密中继”
   - `available` / `degraded` / `unsupported` / `disabled` -> “可用” / “受限” / “不支持” / “已关闭”
   - 原始错误码仅收纳于可折叠的“技术详情”区域供用户反馈或排障复制。
2. **克制的信息密度**：控件标签和分区标题已自解释时，不堆砌重复的副标题或功能说明；将辅助文案集中用于关键决策与风险提示（如密钥变更告警、自动接收策略范围、第三方协议强制确认、中继流量提示、大传输保持前台提示）。

#### 错误码到用户提示与恢复动作映射表

| 规范错误码 | 呈现表面 | 用户可读提示意图 | 建议用户动作 |
| --- | --- | --- | --- |
| `ADAPTER_UNSUPPORTED_ON_HOST` | `main_settings` / `main_nearby` / `share_extension` | 当前设备系统或硬件不支持此互通协议 | 保持禁用说明，引导使用已开启的其他可用协议或免安装网页分享 |
| `ADAPTER_DISABLED_BY_USER` | `main_nearby` / `share_extension` / `main_settings` | 该互通协议已在设置中关闭，无法通过它收发 | 提供“前往设置开启”直达按钮，或改选其他已启用协议 |
| `ADAPTER_CAPABILITY_UNSUPPORTED` | `main_nearby` / `share_extension` | 当前所选协议不支持发送此类内容（例如文件夹或纯文本）或当前仅支持单向传输 | 明确指出不兼容项，引导切换至支持该内容的协议（如 OmniDrop 协议）或调整所选内容 |
| `ADAPTER_BLUETOOTH_REQUIRED` | `main_settings` / `main_nearby` / `share_extension` | 此互通协议需要开启蓝牙并授予附近设备权限 | 提供“前往系统设置开启蓝牙与权限”入口，不阻塞其他局域网协议 |
| `ADAPTER_WIFI_DIRECT_UNAVAILABLE` | `main_settings` / `main_nearby` / `share_extension` | 当前无法建立近场无线直连，请确认无线网络已开启且未被占用 | 提示开启无线网络后重试，或手动改选同局域网可用协议 |
| `ADAPTER_PROTOCOL_INCOMPATIBLE` | `main_nearby` / `share_extension` / `qr_sheet` | 对方设备不兼容当前所选协议，或该连接入口已变更 | 提示刷新附近设备列表或核对手动输入的设备地址后重试 |
| `ADAPTER_PIN_REQUIRED` | `main_nearby` / `share_extension` | 对方已开启接收验证码保护，请输入对方设备上的验证码 | 弹出简洁验证码输入框，输入后直接继续发送 |
| `ADAPTER_PIN_INVALID` | `main_nearby` / `share_extension` | 输入的接收验证码不正确，对方已拒绝此次请求 | 清空输入并提示向对方确认后重新输入 |
| `TRUST_KEY_MISMATCH` | **阻塞 `key_mismatch_alert`** | 安全警告：该设备的身份密钥已变更，已自动阻止连接 | 核对新旧指纹，默认“保持阻断并关闭”，仅确认重装后显式重绑 |
| `TRUST_PEER_BLOCKED` | `main_nearby` / `main_activity` | 该设备已被屏蔽，无法发起传输 | 引导在 `main_trust` 中解除屏蔽后再试 |
| `DISCOVERY_PERMISSION_DENIED` | `main_nearby` / `main_settings` | 缺少局域网访问权限，无法自动发现附近设备 | 提供“前往系统设置开启”入口，同时保留扫码配对与加密中继 |
| `RELAY_DISABLED_BY_POLICY` | `main_nearby` / `share_extension` | 当前无法局域网直连，且设置中已关闭加密中继 | 提供“前往设置开启加密中继”或切至同一局域网提示 |
| `TRANSFER_REJECTED_BY_POLICY` | `main_nearby` / `main_activity` | 对方当前暂停接收，或本机设置已停用网页会话功能 | 提示检查接收策略或网页会话总开关 |
| `RATE_LIMITED` | `main_nearby` / `share_extension` | 请求过于频繁或验证码错误次数过多，请稍后再试 | 提示等待片刻后重试 |
| `STORAGE_PATH_NOT_WRITABLE` | `main_settings` / `incoming_offer_prompt` | 所选保存目录不可写或已失效 | 引导重新选择可写文件夹（严禁静默写入其他位置） |
| `STORAGE_INSUFFICIENT_SPACE` | `incoming_offer_prompt` / `main_activity` | 设备剩余空间不足，无法接收这批文件 | 提示清理存储空间或更换接收目录后重试 |
| `INTEGRITY_HASH_MISMATCH` / `INTEGRITY_SIZE_MISMATCH` | `main_activity` | 文件校验未通过，已自动清除未完成文件 | 提示重新发起传输 |
| `RUNTIME_INTERRUPTED` | `main_activity` | 应用曾退出或被系统中断，未完成传输已中止 | 提供“重新发送”动作（创建新传输） |
| `STALE_OPERATION_REJECTED` / `INVALID_STATE_TRANSITION` | 对应操作表面 | 该传输或配对请求已结束 | 自动收起旧弹窗并刷新最新状态，不弹出阻断报错 |

---

## 8. 设计取舍（Why Not）

- **为什么移动端不提供“后台无限常驻传输”模式？**  
  移动操作系统会主动冻结或回收后台长连接与高 I/O 进程，强行伪装后台保活既不可靠又严重消耗电量。坦诚采用“前台稳定传输 + 短期后台收尾 + 中断清晰收敛与一键重传”，用户预期更明确且不留脏文件。
- **为什么系统分享扩展不直接承载大文件与目录树的完整传输？**  
  操作系统给分享扩展分配的内存和执行时限远低于主应用，大文件或慢速中继传输极易触发系统无提示强杀导致失败。将小载荷就地秒发、大载荷流式暂存后交接主应用，兼顾了“外部一键分享”的便捷与大传输的稳定性。
- **为什么收到纯文本或链接时不自动写入系统剪贴板或自动打开？**  
  自动写入会静默覆盖用户剪贴板中尚未粘贴的重要内容，自动打开外部链接更会引入未经确认的钓鱼跳转与隐私泄露风险。保留“一键复制 / 一键打开”显式触发，既快捷又守住操作主权。
- **为什么在系统分享扩展中前置拦截不兼容协议，而不静默压缩目录或切换协议？**  
  静默将文件夹打包为归档会在内存受限的分享扩展中消耗额外临时空间并改变对端收到的内容形态，静默切换协议则会绕过用户对加密与信任边界的预期。前置依据 `ProtocolAdapterCapabilities` 拦截并引导显式改选，既快速反馈又保证传输语义透明。

---

## 9. 待决问题（Open Questions）

- **接收图片/视频归档至系统相册的默认行为**：收到媒体文件完成落盘至 `receive_directory` 后，是默认仅保留在应用可访问文件目录并提供手动“保存到相册”按钮，还是在 `ReceiveSettings` 中增加一个移动端可选开关控制是否自动导入系统相册，待交互可用性验证后定稿。
- **移动端 `trusted_only` 模式的 `max_auto_accept_bytes` 推荐默认值**：衔接 [core.md](../core.md) 未决问题，在移动设备存储空间与蜂窝网络更受限的前提下，是否为移动端提供更保守的默认自动接收上限，待全端默认值评审时统一收敛。
