# 协议适配器与多协议互通规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](./README.md) · [core.md](./core.md) · [transport.md](./transport.md) · [protocol.md](./protocol.md)

## 1. 概述与架构定位

DazzDrop 通过**可插拔协议适配器（Protocol Adapter）**架构，在保持 DazzDrop 协议（DazzDrop Protocol，`dazzdrop`）完整能力的前提下，与局域网及近场无线生态中的主流开放/互通传输协议协同工作。系统支持四类协议（由规范枚举 `ProtocolKind` 定义）：

- `dazzdrop`：**DazzDrop 协议（DazzDrop Protocol）**（核心内建协议，不可禁用）——提供完整能力集，包括局域网直连（`lan_direct`）、零知识实时加密中继（`encrypted_relay`）、密钥钉扎配对与信任管理（`TrustRecord`）、桌面悬浮投放架与免安装网页访客会话（`WebSession`）。
- `localsend`：**LocalSend v2 互通协议**——面向局域网内通过组播/HTTP+TLS 通信的设备互通，支持可选发送 PIN 核验。
- `quick_share`：**Quick Share 互通协议**——面向支持蓝牙低功耗（BLE）发现与近场点对点无线直连（Wi-Fi Direct / 局域网直连）及短核验码比对的设备互通。
- `airdrop`：**AirDrop 互通协议**——面向支持 BLE 唤醒发现与近场点对点无线直连链路的设备互通，受宿主机硬件与系统能力动态门禁约束。

所有协议适配器遵循三条核心架构原则：

1. **统一内核语义**：无论底层采用何种协议，发现结果均聚合为统一的 `Device` 与 `DeviceEndpoint`，收发任务均映射到统一的 `Transfer` / `TransferItem` 生命周期与事件流，客户端无需为每个协议维护独立状态机。
2. **宿主机能力自适应**：适配器根据当前宿主操作系统权限与无线硬件条件动态上报 `AdapterStatus`、`AdapterDirectionSupport` 与 `ProtocolAdapterCapabilities`，以数据驱动方式控制客户端可用界面，绝不假定所有宿主机具备相同硬件能力。
3. **安全底线绝不降级**：第三方互通协议始终运行在比 DazzDrop 协议（`dazzdrop`）更严格的信任收口之下——强制人工确认、永不自动接收、永不写入长期 `TrustRecord`，同时无差别执行路径沙箱、符号链接隔离、原子临时文件提交与 `ConflictPolicy`。

---

## 2. 协议适配器抽象与宿主机自适应生命周期

### 2.1 核心数据结构

协议适配器在运行时通过以下规范对象暴露静态能力、实时状态与持久化用户配置（与 [core.md](./core.md) 及 [protocol.md](./protocol.md) 保持逐字一致）：

#### `ProtocolAdapterCapabilities`（只读能力声明）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `supports_files` | Boolean | 是 | 是否支持单文件与多文件（`ItemKind = file`）传输。 |
| `supports_directories` | Boolean | 是 | 是否原生支持目录树结构（`ItemKind = directory`）传输。 |
| `supports_text` | Boolean | 是 | 是否支持纯文本与单次剪贴板快照（`ItemKind = text`）传输。 |
| `supports_links` | Boolean | 是 | 是否支持安全链接条目（`ItemKind = link`）传输。 |
| `supports_relay` | Boolean | 是 | 是否支持跨网零知识加密中继（`encrypted_relay`）；仅 `dazzdrop` 为 `true`。 |
| `supports_web_session` | Boolean | 是 | 是否支持免安装浏览器访客会话（`WebSession`）；仅 `dazzdrop` 为 `true`。 |
| `supports_trust_pinning` | Boolean | 是 | 是否支持长期公钥钉扎与持久化 `TrustRecord`；仅 `dazzdrop` 为 `true`。 |
| `supports_auto_accept` | Boolean | 是 | 是否支持 `AutoAcceptPolicy = trusted_only` 自动接收；仅 `dazzdrop` 为 `true`。 |
| `supports_pin_verification` | Boolean | 是 | 是否支持接收端预设 PIN 保护（如 `localsend`）；为 `true` 时 `ProtocolAdapterConfig.require_pin` 生效。 |
| `supports_cancel` | Boolean | 是 | 是否支持在传输完成前主动发送取消信令并清理未提交数据。 |
| `max_single_item_bytes` | Integer | 否 | 协议层单条目最大字节上限；为空表示协议本身无硬性单条目上限（仍受磁盘空间与通道策略约束）。 |

#### `ProtocolAdapterState`（运行时自适应状态，内存易失）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `protocol` | `ProtocolKind` | 是 | 适配器对应的协议标识。 |
| `enabled` | Boolean | 是 | 当前是否处于用户启用状态（映射自 `ProtocolAdapterConfig.enabled`；`dazzdrop` 恒为 `true`）。 |
| `status` | `AdapterStatus` | 是 | 实时可用状态：`available \| degraded \| unsupported \| disabled`。 |
| `direction_support` | `AdapterDirectionSupport` | 是 | 当前宿主机与环境下实际支持的传输方向：`send_and_receive \| send_only \| receive_only \| none`。 |
| `status_reason_code` | String | 否 | 当 `status != available` 时的规范原因码（取自 [protocol.md](./protocol.md) 的 `ADAPTER_*` 或 `DISCOVERY_*` 错误码，如 `ADAPTER_UNSUPPORTED_ON_HOST`、`ADAPTER_DISABLED_BY_USER`、`ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`）。 |
| `capabilities` | `ProtocolAdapterCapabilities` | 是 | 该适配器在当前宿主机上生效的能力声明。 |

#### `ProtocolAdapterConfig`（持久化配置，隶属 `ReceiveSettings.protocol_configs`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `protocol` | `ProtocolKind` | 是 | 协议标识（在 `ReceiveSettings.protocol_configs` 中唯一）。 |
| `enabled` | Boolean | 是 | 是否启用该协议适配器；`dazzdrop` 不可禁用（尝试禁用返回 `INVALID_ARGUMENT`）。 |
| `require_pin` | Boolean | 是 | 默认 `false`；仅当 `capabilities.supports_pin_verification == true` 时生效，开启后入站要约必须携带正确 PIN 方可进入 `waiting_acceptance`。启用 `require_pin = true` 时，必须满足 `pin_configured == true` 或在同次 `settings.update` 中同时传入非空只写参数 `pin`（否则返回 `INVALID_ARGUMENT`）。对不支持 PIN 的协议恒为 `false`。 |
| `pin_configured` | Boolean | 是 | 只读派生字段，默认 `false`；指示本机安全凭据库中是否已配置该协议的本地接收 PIN。原始 PIN 或其哈希严禁通过控制接口或事件返回；对 `supports_pin_verification == false` 的协议恒为 `false`。 |

### 2.2 宿主机自适应生命周期状态机

每个协议适配器在运行时启动时探测宿主机操作系统权限与无线硬件能力，并在蓝牙开关、Wi-Fi 接口切换、网络权限变更或用户启停配置变更时实时迁移状态并推送 `adapter.state_changed` 事件：

```mermaid
stateDiagram-v2
    [*] --> unsupported : 启动探测发现宿主机不支持所需硬件或链路能力
    [*] --> disabled : 宿主机支持，但用户配置 enabled == false
    [*] --> degraded : 已启用，但部分依赖受限（如蓝牙关闭、仅单向支持、缺少直连链路）
    [*] --> available : 已启用且硬件、权限与双向链路全部就绪

    disabled --> available : 用户开启适配器且环境就绪
    disabled --> degraded : 用户开启适配器但依赖受限

    available --> disabled : 用户关闭第三方适配器
    degraded --> disabled : 用户关闭第三方适配器

    available --> degraded : 蓝牙关闭 / Wi-Fi Direct 不可用 / 权限撤回 / 降为单向
    degraded --> available : 硬件开启 / 权限恢复 / 双向链路就绪
```

各状态的严格行为语义如下：

| `AdapterStatus` | `direction_support` 合法值 | 运行时行为与错误码 |
| --- | --- | --- |
| `available` | `send_and_receive` | 正常执行发现扫描与（在 `ReceiveSettings.discoverable == true` 时）在线广播，允许双向收发；`status_reason_code` 为空。 |
| `degraded` | `send_only \| receive_only \| none`（或 `send_and_receive` 伴随非致命链路退化） | 根据实际具备的能力提供受限服务并填写 `status_reason_code`（如 `ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`、`DISCOVERY_PERMISSION_DENIED`）。例如：仅支持发送时拒绝开启入站监听；缺少必需无线电时阻止对应方向操作并明确提示原因。 |
| `unsupported` | `none` | 宿主机平台或硬件不具备运行该协议的基础条件（`status_reason_code = ADAPTER_UNSUPPORTED_ON_HOST`）。适配器不占用网络/无线资源，拒绝任何启用与传输请求；客户端应置灰或隐藏该协议的传输入口并展示原因说明。 |
| `disabled` | `none` | 宿主机支持该协议，但用户主动关闭（`enabled = false`，`status_reason_code = ADAPTER_DISABLED_BY_USER`）。立即停止该协议的发现扫描、广播与端口/无线监听；关闭时若存在该协议在途传输，按本地取消收敛（`TRANSFER_CANCELLED_LOCAL`）。 |

> **核心不变量**：`dazzdrop` 适配器永远不可进入 `disabled` 或 `unsupported`；即便局域网权限受限或接口离线，也最多处于 `degraded`（提示相应 `DISCOVERY_*` 或 `NETWORK_*` 原因），确保中继与手动端点路径在策略允许时仍可工作。

---

## 3. 四协议能力矩阵（Capability Matrix）

所有客户端表面必须以运行时返回的 `ProtocolAdapterState.capabilities` 为准动态适配界面（例如在用户选择目录时禁用不支持 `supports_directories` 的协议选项），不得在界面层硬编码假设所有协议等价。

| 能力维度 | `dazzdrop`（DazzDrop 协议） | `localsend`（v2 互通） | `quick_share`（互通） | `airdrop`（互通） |
| --- | --- | --- | --- | --- |
| **定位与可关闭性** | 核心内建协议（不可禁用） | 可插拔第三方适配器（可启停） | 可插拔第三方适配器（可启停） | 可插拔第三方适配器（可启停） |
| **发现机制** | mDNS / DNS-SD（`_dazzdrop._tcp.local.`）、手动地址探测、二维码 / 短码会合 | 局域网 UDP 组播宣告与 HTTP 端点探测 | BLE 广播发现 + 近场/局域网端点协商 | BLE 唤醒广播 + 近场点对点无线服务发现 |
| **承载通道（`ChannelKind`）** | `lan_direct`、`encrypted_relay`、`web_local`、`web_relay` | `lan_direct` | `proximity_direct`、`lan_direct` | `proximity_direct`、`lan_direct` |
| **文件传输（`supports_files`）** | `true`（单/多文件） | `true`（单/多文件） | `true`（单/多文件） | `true`（媒体与通用文件） |
| **目录树（`supports_directories`）** | `true`（完整保留嵌套目录结构与空目录） | `true`（通过相对路径前缀映射还原，严守路径沙箱） | `false`（协议仅支持扁平文件集；发目录须预检拦截） | `true`（通过 CPIO 归档完整保留嵌套目录结构与空目录，严守路径沙箱） |
| **纯文本/剪贴板（`supports_text`）** | `true`（含 `is_clipboard_snapshot` 语义） | `true`（按纯文本载荷映射） | `true`（文本与剪贴板片段映射） | `true`（纯文本与剪贴板片段映射） |
| **链接传输（`supports_links`）** | `true` | `true`（文本/URL 条目映射） | `true`（URL 载荷映射） | `true`（安全 HTTP/HTTPS 链接映射） |
| **零知识中继（`supports_relay`）** | `true` | `false` | `false` | `false` |
| **网页访客会话（`supports_web_session`）** | `true` | `false` | `false` | `false` |
| **密钥钉扎与 `TrustRecord`（`supports_trust_pinning`）** | `true`（长期非对称公钥钉扎与变更阻断） | `false`（仅会话级 TLS 证书指纹展示，不持久化信任） | `false`（无长期密钥钉扎） | `false`（无长期密钥钉扎） |
| **自动接收（`supports_auto_accept`）** | `true`（仅 `trusted_only` 且满足全部安全前提） | `false`（强制 `waiting_acceptance`） | `false`（强制 `waiting_acceptance`） | `false`（强制 `waiting_acceptance`） |
| **接收端 PIN 保护（`supports_pin_verification`）** | `false`（配对用 QR / SAS，不设发送 PIN） | `true`（可选 `require_pin`，支持 `ADAPTER_PIN_*`） | `false`（采用会话短核验码人工比对） | `false`（采用人工名称与清单确认） |
| **中途取消（`supports_cancel`）** | `true`（双端 `CANCEL` 帧，幂等清理） | `true`（取消请求 + 断流清理） | `true`（会话取消帧 + 断流清理） | `true`（中止请求/链路关闭 + 清理） |
| **加密与对端认证** | 双向身份签名 + 临时 ECDH + 前向安全 AEAD | TLS 加密传输 + 对端证书指纹校验 | 近场临时密钥协商 + 加密数据链路 + 短核验码比对 | 近场点对点 TLS 加密传输 + 协议握手校验 |
| **完整性与原子落盘** | 逐项 `sha256` + 字节长度双校验后原子提交 | 传输字节长度与加密流完整性校验通过后原子提交 | 传输字节长度与加密流完整性校验通过后原子提交 | 传输字节长度与加密流完整性校验通过后原子提交 |
| **单条目上限（`max_single_item_bytes`）** | 无协议硬上限（`null`） | 无协议硬上限（`null`） | 无协议硬上限（`null`，受无线链路与存储限制） | 无协议硬上限（`null`，受无线链路与存储限制） |

---

## 4. 多协议设备聚合、去重与路由选择

### 4.1 端点聚合模型

单个物理对端可能同时广播多个协议（例如一台设备同时运行 DazzDrop 与 LocalSend，或同时开启 Quick Share）。本地运行时在发现层汇总所有已启用适配器的结果，将属于同一物理对端的发现记录挂载为同一张 `Device` 卡片下的 `endpoints: List<DeviceEndpoint>`，并派生两个只读路由摘要字段：

- `supported_protocols: List<ProtocolKind>`：从活跃 `endpoints` 中提取去重后的协议列表，按路由优先级排序，供客户端渲染协议徽章与切换选择器。
- `preferred_protocol: ProtocolKind`：`supported_protocols` 的首项，作为默认发送协议。

### 4.2 确定性去重规则与反欺骗禁令

运行时将不同适配器发现的端点合并到同一 `Device` 卡片时，**必须且仅能依据确定性关联信号（Deterministic Correlation Signals）**：

1. **经验证的显式跨协议声明**：对端在已签名的 `dazzdrop` 握手或受信任扩展发现记录中明确声明了其同一设备上的其他 `protocol_peer_id` 映射；
2. **同二层链路确定性网络端点关联**：多个局域网协议端点指向同一本地链路直达的唯一单播 IP 地址（排除已知代理、共享 NAT 网关或链路本地多宿主冲突场景），且经同一本地网络接口验证可达；
3. **同一物理射频/近场会话关联**：由底层近场发现栈明确归属于同一物理硬件地址或同一活跃近场广播主体的多协议端点。

> **反欺骗硬性禁令（Anti-Spoofing Rule）**：
> - **严禁仅凭 `display_name`（或 `display_name + device_kind`）执行模糊合并**。同一局域网或近场环境中的攻击者可轻易伪造与用户常用设备完全相同的展示名称；若按名称合并，将导致恶意第三方端点混入已信任 `dazzdrop` 设备卡片，误导用户错发敏感文件。
> - 凡无法通过上述确定性信号唯一归因的端点，**必须独立保留为各自的 `Device` 卡片**（宁可多展示，绝不误合并）。
> - 当合并卡片中的某条 `DeviceEndpoint` 下线或心跳超时时，仅移除该端点并重新计算 `supported_protocols`、`preferred_protocol` 与 `available_channels`（触发 `device.updated`）；仅当该 `Device` 的最后一个活跃端点失效时，才从在线列表移除并触发 `device.lost`。
> - **身份与信任卫生隔离（Endpoint Join / Drop Hygiene）**：当合并卡片中的 `dazzdrop` 端点下线、仅余第三方协议端点时，运行时必须立即清空 `public_key`、`key_fingerprint`（置为 `null`），重置 `key_mismatch = false` 与 `trust_level = untrusted`，确保 `dazzdrop` 信任状态绝不残留到纯第三方设备卡片上；反之，当一个 `dazzdrop` 端点经确定性关联信号并入既有纯第三方 `Device` 卡片时，同步依据 `dazzdrop` 身份与 `TrustRecord` 更新上述字段。凡合并或拆分导致聚合 `Device.device_id` 发生变更的，运行时必须先对旧 `device_id` 派发 `device.lost`、再对新 `device_id` 派发 `device.discovered`，保证客户端视图与引用锚点严格一致。

### 4.3 协议路由优先级与单次覆写

- **默认优先级**：
  1. 若 `Device.endpoints` 包含 `dazzdrop` 且本机 `dazzdrop` 适配器可用，**恒优先选择 `dazzdrop`**（以获得端到端公钥钉扎、完整目录树、跨网中继回落与最高安全保障）。
  2. 若对端仅支持第三方协议（不含 `dazzdrop`），运行时从对端 `endpoints` 与本机具备发送能力（`direction_support` 为 `send_and_receive` 或 `send_only` 且 `status` 为 `available` 或未阻塞发送的 `degraded`）的适配器交集中按默认稳定顺序选取：`localsend`（局域网直连）> `quick_share` > `airdrop`。
- **单次手动覆写（Per-Transfer Override）**：
  - 用户可在发送前显式覆盖目标协议：`draft` 阶段写入 `Transfer.target_protocol`，或调用 `transfer.submit_draft` / `transfer.create_and_send` 时传入 `protocol` 参数。
  - 若请求中未显式指定协议，则自动回落使用目标 `Device.preferred_protocol`（关联 `WebSession` 的传输恒定使用 `dazzdrop`，不可覆写）。
  - 一旦 `Transfer` 进入 `offering` 或 `waiting_acceptance`，实际采用的 `Transfer.protocol` 即**永久锁定**，单次传输生命周期内不可更改。

### 4.4 提交前预检与路由决策流

在创建出站要约（`offering`）前，运行时必须同步执行完整的适配器状态与能力预检，任一环节不通过则立即快速失败并返回精确的 `ADAPTER_*` 错误码：

```mermaid
flowchart TD
    Start["准备提交出站传输（确定 target_protocol 或默认 Device.preferred_protocol）"] --> CheckPeer{"目标 Device.endpoints 是否包含选定 protocol ?"}
    CheckPeer -- "否" --> ErrIncompat["拒绝：ADAPTER_PROTOCOL_INCOMPATIBLE"]
    CheckPeer -- "是" --> CheckStatus{"检查本机 ProtocolAdapterState.status"}
    CheckStatus -- "unsupported" --> ErrUnsup["拒绝：ADAPTER_UNSUPPORTED_ON_HOST"]
    CheckStatus -- "disabled" --> ErrDis["拒绝：ADAPTER_DISABLED_BY_USER"]
    CheckStatus -- "degraded（发送依赖不可用）" --> ErrDeg["拒绝：status_reason_code（如 ADAPTER_BLUETOOTH_REQUIRED / ADAPTER_WIFI_DIRECT_UNAVAILABLE）"]
    CheckStatus -- "available / 发送可用" --> CheckDir{"direction_support 允许发送（send_and_receive | send_only）?"}
    CheckDir -- "否" --> ErrCap["拒绝：ADAPTER_CAPABILITY_UNSUPPORTED"]
    CheckDir -- "是" --> CheckItems{"全部 TransferItem.kind 与 size_bytes 是否满足 capabilities ?"}
    CheckItems -- "否（如不支持目录、不支持纯文本、超上限或请求非 dazzdrop 中继）" --> ErrCap
    CheckItems -- "是" --> CheckPin{"选定协议需要 PIN 校验 ?"}
    CheckPin -- "是且未提供 PIN" --> ErrPinReq["拒绝：ADAPTER_PIN_REQUIRED"]
    CheckPin -- "否或已提供 PIN" --> LockOffer["锁定 Transfer.protocol 与匹配 ChannelKind，进入 offering"]
```

---

## 5. 第三方协议互通语义与安全边界

### 5.1 LocalSend（`localsend`，v2 互通）

- **发现与网络链路**：
  - 仅在局域网直连通道（`ChannelKind = lan_direct`）上运行；通过局域网 UDP 组播宣告与 HTTP 端点发现周边 v2 节点，支持在组播受限局域网内按已知局域网地址探测。
  - 遵循 `ReceiveSettings.discoverable` 开关：关闭时停止发送宣告并撤回可见性。
- **传输加密与对端核验**：
  - 强制使用 HTTP over TLS 建立传输会话；对端自签名证书指纹提取并记录于 `DeviceEndpoint.verification_hint`，供用户在确认界面按需核验。
  - 拒绝非加密明文回退或非法协议报文（返回 `ADAPTER_PROTOCOL_INCOMPATIBLE` 或 `AUTH_HANDSHAKE_FAILED`）。
  - 证书指纹仅用于单次会话展示与去重提示，**绝不写入 `TrustRecord`**。
- **可选 PIN 保护**：
  - 本机作为接收端时，用户可在 `ReceiveSettings.protocol_configs` 中为 `localsend` 开启 `require_pin = true` 并通过 `settings.update` 的只写参数 `pin` 设定本地接收 PIN（若 `pin_configured == false` 且未传入非空 `pin`，返回 `INVALID_ARGUMENT`）；PIN 密钥/哈希隔离存放于系统安全凭据库，接口与事件仅返回只读 `pin_configured`，严禁将原始 PIN 或哈希写入配置表、事件或日志。
  - 发送端向开启 PIN 保护的接收端发起要约时，未提供 PIN 返回 `ADAPTER_PIN_REQUIRED`，PIN 校验不通过返回 `ADAPTER_PIN_INVALID`；连续错误触发滑动窗口限流（`RATE_LIMITED`），防止局域网暴力穷举。
- **载荷映射与安全落盘**：
  - 单文件/多文件直接映射为 `ItemKind = file`；携带相对路径的嵌套目录条目映射为 `directory` + 规范化 `relative_path` 的 `file`，并强制经由第 6.4 节路径沙箱校验（拒绝 `..`、绝对路径、反斜杠与符号链接）；纯文本与链接按文本载荷分别映射为 `text` / `link`。
  - 接收端在核验每个文件的字节长度与加密流完整性后，按 `ConflictPolicy` 执行同卷原子提交；发送或接收端取消时发出协议取消请求并清理全部未提交暂存文件。

### 5.2 Quick Share（`quick_share` 互通）

- **发现与网络链路**：
  - 通过 BLE 广播进行近场设备发现与初始元数据交换，随后协商升级至高带宽数据通道：优先近场点对点无线直连（Wi-Fi Direct，`ChannelKind = proximity_direct`），在同局域网可达且对端支持时亦可使用局域网直连（`ChannelKind = lan_direct`）。
  - 依赖宿主蓝牙与近场无线硬件：蓝牙关闭或缺少蓝牙权限时适配器降级并报告 `ADAPTER_BLUETOOTH_REQUIRED`；无法建立 Wi-Fi Direct 且无可用局域网直连路径时报告 `ADAPTER_WIFI_DIRECT_UNAVAILABLE`。
- **可见性与短核验码**：
  - 仅以本地匿名可发现模式参与近场互通，不绑定或同步任何云端账号通讯录；可见性统一由 `ReceiveSettings.discoverable` 控制。
  - 握手建立临时加密会话后，协议派生双方一致的短核验码（如 4 位数字），在 `waiting_acceptance` 期间驻留于内存字段 `Transfer.verification_code`（离开 `waiting_acceptance` 后清空、不落盘），并同步通过 `transfer.offer_received`（接收端）与 `transfer.state_changed`（发送端进入 `waiting_acceptance` 时）以及 `runtime.snapshot` / `transfer.get` 推送给客户端；双方核对核验码一致后，由接收方用户在 `waiting_acceptance` 界面显式确认（`transfer.accept(..., verification_code_confirmed = true)`）。
- **载荷映射与能力边界**：
  - 支持文件（`file`）、纯文本/单次剪贴板快照（`text`）与链接（`link`）映射。
  - 不支持原生目录树传输（`supports_directories = false`）；发送端若对 `quick_share` 目标提交包含 `directory` 的草稿，在提交前预检阶段直接返回 `ADAPTER_CAPABILITY_UNSUPPORTED`。
- **取消与信任边界**：
  - 支持在等待确认及传输阶段通过会话取消指令中止并释放无线直连链路与暂存文件。
  - 所有入站传输一律强制 `waiting_acceptance` 人工确认，绝不自动接收，也不写入 `TrustRecord`。

### 5.3 AirDrop（`airdrop` 互通）

- **发现与网络链路**：
  - 通过 BLE 近场唤醒广播或局域网 mDNS / DNS-SD（`_airdrop._tcp.local.`）发现周边设备，并在近场点对点无线直连链路（`ChannelKind = proximity_direct`）或同局域网直连（`ChannelKind = lan_direct`）上建立 TLS 加密连接完成邀约与数据流传输。
- **宿主机硬件与系统能力门禁**：
  - 由于该协议依赖特定近场点对点无线直连能力，运行时必须在启动与网络/无线电状态变更时严格检测宿主能力：
    - 不支持该近场直连能力的宿主机：适配器恒定报告 `status = unsupported`、`direction_support = none`、`status_reason_code = ADAPTER_UNSUPPORTED_ON_HOST`；
    - 仅具备单向互通条件的宿主机：如实报告 `status = degraded` 及 `direction_support = send_only` 或 `receive_only`，禁止对不支持的方向发起操作；
    - 蓝牙关闭或无权限时：降级报告 `ADAPTER_BLUETOOTH_REQUIRED`。
- **可见性与人工确认边界**：
  - 遵循 `ReceiveSettings.discoverable` 控制近场与局域网广播可见性，不访问或上传云端联系人身份；
  - 收到入站邀约时解析对端宣称名称与文件/目录/文本/链接摘要，一律进入 `waiting_acceptance` 等待用户显式接受或拒绝。
- **载荷映射与能力边界**：
  - 媒体文件与通用文件映射为 `file`，嵌套目录与空子目录通过 CPIO 归档流映射为 `directory` + 规范化 `relative_path` 的 `file`，纯文本与安全链接（如 `http://` / `https://`）分别映射为 `text` 与 `link`；
  - 接收端同样执行文件名清洗、路径沙箱约束、符号链接拒收、磁盘空间预检与同卷原子提交；取消或断连时立即销毁未提交临时文件。

---

## 6. 跨协议安全防降级与隔离不变量

以下安全铁律在运行时内核强制执行，覆盖所有协议适配器，客户端与单协议实现均不可绕过：

### 6.1 禁止静默跨协议降级（No Silent Cross-Protocol Downgrade）

- 当一个物理对端同时支持 `dazzdrop` 与其他第三方协议时，若 `dazzdrop` 传输因任何原因失败——包括 `TRUST_KEY_MISMATCH`、`TRUST_PEER_BLOCKED`、`AUTH_HANDSHAKE_FAILED`、`RELAY_DISABLED_BY_POLICY`、网络不可达或超时——运行时**严禁**自动回退到 `localsend`、`quick_share` 或 `airdrop` 重试！
- 通道级自动回落（`lan_direct -> encrypted_relay`、`web_local -> web_relay`）仅在 `dazzdrop` 协议内部生效（见 [transport.md](./transport.md)）。
- 如用户希望改用第三方协议向该设备发送，必须在客户端显式选择目标协议并发起一次新的 `Transfer`，确保用户清楚知晓加密与信任模型的变化。

### 6.2 第三方协议强制人工确认与零自动接收

- **永不自动接收**：无论 `ReceiveSettings.auto_accept_policy` 配置为 `always_ask` 还是 `trusted_only`，所有 `protocol != dazzdrop` 的入站传输邀约一律进入 `waiting_acceptance` 状态，必须经由用户显式调用 `transfer.accept` 后方可进入 `transferring`。
- **聚合卡片信任不跨协议继承**：即便某张合并 `Device` 卡片上的 `dazzdrop` 端点已在本地 `TrustRecord` 中标记为 `trusted`，通过同一物理设备的 `localsend`、`quick_share` 或 `airdrop` 端点发来的入站邀约**绝不继承** `trusted` 身份，仍必须强制人工确认（因为第三方协议帧未由 `dazzdrop` 钉扎公钥签名认证）。
- **全局拒收优先**：当 `ReceiveSettings.auto_accept_policy == never_receive` 时，运行时在适配器入站层直接拒绝所有第三方协议入站邀约（返回 `TRANSFER_REJECTED_BY_POLICY`），不向客户端弹出待确认通知。

### 6.3 `TrustRecord` 严格限定于 `dazzdrop`

- `TrustRecord` 仅建模与持久化 `protocol == dazzdrop` 的长期公钥钉扎与信任状态（`untrusted | trusted | blocked`）。
- 任何第三方协议端点均不可通过配对或确认过程写入 `TrustRecord` 或提升至 `trusted`；对仅支持第三方协议的 `Device` 调用 `pairing.*` 或 `trust.*` 接口一律拒绝并返回 `ADAPTER_CAPABILITY_UNSUPPORTED`。
- 第三方协议入站骚扰防护依赖三层独立防线：① 强制 `waiting_acceptance` 人工确认；② 单协议启停开关（`ProtocolAdapterConfig.enabled`）；③ 按来源端点与地址实施的入站并发与频率限流（`RATE_LIMITED`）。

### 6.4 无差别文件系统、路径与存储安全管线

所有适配器（包括 `dazzdrop`、`localsend`、`quick_share`、`airdrop`）的入站文件载荷必须通过同一套内核落盘管线，严禁第三方适配器自建旁路直接写入目标目录：

1. **路径规范化与目录遍历拦截**：拒绝绝对路径、盘符前缀、UNC 前缀、`..` / `.` / 空段、反斜杠伪装及控制字符（`PATH_TRAVERSAL_REJECTED`、`PATH_INVALID_NAME`）。
2. **符号链接隔离**：拒绝接收符号链接条目；逐级校验目标父目录规范路径严格位于 `receive_directory_applied` 沙箱内部（`PATH_SYMLINK_REJECTED`）。
3. **资源与反滥用预检**：进入 `waiting_acceptance` 前校验清单元数据与条目数上限（`MANIFEST_LIMIT_EXCEEDED`）及磁盘剩余空间（`STORAGE_INSUFFICIENT_SPACE`）。
4. **同卷隐藏暂存与原子提交**：接收数据先写入与 `receive_directory_applied` 同卷的专用隐藏暂存目录，确认完整性与字节长度无误后，严格按生效的 `ConflictPolicy`（`auto_rename | overwrite | skip`）原子重命名提交至最终路径；取消、校验失败、断连或运行时重启时自动清理全部未提交临时文件。

### 6.5 统一可见性门禁与最小信息暴露

- `ReceiveSettings.discoverable == false` 为全局可见性总开关：关闭时，运行时同步撤销 `dazzdrop` 与全部已启用第三方协议的被动广播与近场宣告，停止被周边设备发现；仍允许本机主动扫描并发起出站传输。
- 任何适配器的发现广播载荷均禁止包含待传文件名、历史记录、本地目录路径、接收 PIN 或本机私钥材料。

---

## 7. 关键设计取舍（Why Not）

- **为什么严禁仅凭 `display_name` 合并多协议设备？（Why No Display-Name-Only Merge）**  
  局域网和近场广播中的设备名称可被任意对端无成本伪造。若按名称将未知第三方端点合并进已信任的 `dazzdrop` 设备卡片，会制造“名称欺骗投毒”攻击面；坚持确定性网络/硬件/签名关联并在无法确证时拆分卡片，以轻微的界面去重保守性换取明确的安全边界。
- **为什么不允许第三方协议写入 `TrustRecord` 或触发 `trusted_only` 自动接收？（Why No Third-Party Trust Pinning or Auto-Accept）**  
  不同第三方协议在证书生命周期、近场身份轮换与匿名发现模型上差异显著，缺乏统一的长期非对称身份钉扎契约。将自动接收与密钥钉扎严格收口在 `dazzdrop` 内，既避免脆弱的“伪信任”误导用户，也保证自动落盘仅发生在强密码学验证的已知设备之间。
- **为什么不从失败的 `dazzdrop` 传输静默回退到第三方协议？（Why No Silent Cross-Protocol Fallback）**  
  `dazzdrop` 失败可能是因为公钥变更告警、目录树传输需求或中继策略限制；若后台静默切换至第三方协议，会导致安全级别下降、目录结构丢失或绕过用户预期。保持跨协议切换显式可见，确保传输语义始终透明可控。
- **为什么不对不支持目录树的第三方协议静默打包成压缩文件发送？（Why No Silent Archive Wrapping）**  
  静默将目录压缩为归档文件发送会改变载荷形态、占用额外临时磁盘空间并增加发送前延迟，且接收方得到的不再是原样目录树。通过 `supports_directories = false` 显式声明并在预检层拦截，由客户端按需告知用户或引导改用支持目录的协议，保持“原样传输”的简洁契约。

---

## 8. 待决问题（Open Questions）

- **纯第三方设备的临时静默屏蔽**：当前 `TrustRecord` 严格限定于 `dazzdrop` 身份，第三方骚扰通过强制人工确认、单协议开关与频率限流治理；是否需要额外提供不写入长期 `TrustRecord` 的“本次运行期临时忽略该近场/局域网端点”快捷操作，待客户端设备列表交互定稿后评估。
- **`localsend` 目录还原与空目录行为差异**：部分 LocalSend 客户端在发送嵌套目录时仅携带文件相对路径而不单独宣告空目录节点，接收端在映射 `TransferItem` 清单时是否自动补全隐式中间 `directory` 摘要项供界面展示，待联调测试后进一步收敛。
