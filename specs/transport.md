# 传输层、设备发现与信任配对规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](./README.md) · [core.md](./core.md) · [adapters.md](./adapters.md) · [protocol.md](./protocol.md)

## 1. 概述

本规范定义 OmniDrop（`omnidrop.dazzlabs.io`）的传输通道抽象（`ChannelKind`）、通道能力矩阵、多协议设备发现聚合与存活性机制、零知识实时转发中继契约、通道与协议路由回退规则，以及 OmniDrop 协议（`omnidrop`）的设备身份、配对与信任握手语义。

OmniDrop 通过可插拔协议适配器架构支持 `omnidrop`、`quick_share`、`airdrop` 与 `localsend` 四种互操作协议（`ProtocolKind`）。各协议适配器的能力矩阵（`ProtocolAdapterCapabilities`）、宿主机可用性状态（`AdapterStatus` / `AdapterDirectionSupport`）与第三方线协议适配细节由 [adapters.md](./adapters.md) 规范定义。

所有传输通道与协议路由均遵循以下核心不变量：

- **本地/近场直连优先**：同局域网或近场直连可达时优先建立点对点直连，不经公网中转。
- **双端在线实时流转**：不支持服务端离线暂存，发送方与接收方必须同时在线（`offline_tolerant = false`）。
- **加密传输与安全边界隔离**：OmniDrop 协议（`omnidrop`）全通道强制端到端认证加密（E2E），元数据与载荷仅在收发两端明文可见；第三方协议遵循各自协议的传输加密约束（见 [adapters.md](./adapters.md)），但绝不继承持久化信任或自动接收权限。
- **无用户账号体系**：OmniDrop 协议（`omnidrop`）设备以本地非对称密钥身份互相识别，通过显式配对建立持久化 `TrustRecord`；第三方协议端点不写入或升级为持久化信任。

---

## 2. 传输通道抽象与能力矩阵

OmniDrop 使用统一的传输通道枚举 `ChannelKind` 抽象五类异构通道：

- `lan_direct`：设备之间在局域网或可达私网内建立的点对点直连通道（服务于 `omnidrop`、`localsend` 及同网段可用的 `quick_share`）。
- `proximity_direct`：基于近场无线直连机制（如低功耗蓝牙发现配合 Wi-Fi Direct 或点对点无线直连）建立的本地无线直连通道，无需双端接入同一局域网路由器，服务于支持近场直连的兼容协议适配器（`quick_share`、`airdrop`）。
- `encrypted_relay`：客户端之间通过零知识实时转发中继（默认 `omnidrop.dazzlabs.io`）建立的跨网络加密通道（仅限 `omnidrop`）。
- `web_local`：由宿主设备在局域网内开启临时本地 Web 端点，供无客户端浏览器直连的通道（仅限 `omnidrop`）。
- `web_relay`：由宿主设备通过 `omnidrop.dazzlabs.io` 建立临时中继 Web 会话，供跨网络无客户端浏览器接入的通道（仅限 `omnidrop`）。

### 2.1 通道能力描述模型（`ChannelCapabilities`）

每种 `ChannelKind` 暴露显式的只读能力声明，客户端据此渲染连接状态、安全提示与可用操作，而不是假设所有通道行为一致（协议级能力由 `ProtocolAdapterCapabilities` 补充声明，见 [adapters.md](./adapters.md)）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `channel` | `ChannelKind` | 通道标识 |
| `discovery_mechanism` | 枚举/描述 | 对端发现或会合方式 |
| `nat_traversal` | 布尔值 | 是否支持跨 NAT / 跨网络连通 |
| `payload_guidance` | 描述 | 载荷体量与适用场景建议 |
| `e2e_encrypted` | 布尔值 | 是否具备端到端认证加密（`omnidrop` 全通道恒为 `true`；承载第三方协议时依各自协议的传输加密语义） |
| `offline_tolerant` | 布尔值 | 是否支持接收方离线暂存（恒为 `false`） |
| `zero_knowledge_relay` | 布尔值 / N/A | 中继节点是否满足零知识与零落盘保证 |
| `clientless_browser` | 布尔值 | 对端是否支持无客户端标准浏览器接入 |
| `supports_persistent_trust` | 布尔值 | 对端是否可写入持久化 `TrustRecord`（仅 `omnidrop` 的 `lan_direct` 与 `encrypted_relay` 支持） |

### 2.2 能力矩阵（Capability Matrix）

| 能力维度 | `lan_direct` | `proximity_direct` | `encrypted_relay` | `web_local` | `web_relay` |
| --- | --- | --- | --- | --- | --- |
| **适用协议（`ProtocolKind`）** | `omnidrop`、`localsend`、`quick_share`（同网段可用时） | `quick_share`、`airdrop` | 仅 `omnidrop` | 仅 `omnidrop` | 仅 `omnidrop` |
| **对端形态** | `desktop` / `mobile` | `desktop` / `mobile`（含原生 Quick Share / AirDrop 设备） | `desktop` / `mobile` | `web_guest`（浏览器） | `web_guest`（浏览器） |
| **发现与会合机制** | mDNS / DNS-SD 或协议专属局域网发现广播；`omnidrop` 支持手动地址或二维码直连提示 | 近场无线发现（低功耗蓝牙发现 + Wi-Fi Direct / 点对点无线直连协商）；依赖宿主机无线硬件与系统权限 | 临时中继会合令牌（二维码 / 短码 / 分享链接） | 宿主开启本地临时 Web 端点，通过二维码或局域网 URL 进入 | 宿主向中继申请临时会合房间，通过 `omnidrop.dazzlabs.io` 链接 / 二维码 / 短码进入 |
| **NAT 穿透 / 跨网连通** | 否（需同二层或路由可达私网） | 否（仅限物理近距离点对点无线直连，不依赖公网或同一路由器） | 是（双端主动出站建立双向流） | 否（需同局域网可达） | 是（双端主动出站至中继） |
| **载荷体量建议** | 无协议硬上限，受本地磁盘与链路速率限制；推荐大文件与整目录 | 受近场无线带宽、对端各自协议限制与链路稳定性约束；适合近距离中大文件传输 | 受中继公平带宽配额与空闲超时限制；适合中小体量及受控流式传输 | 受局域网链路与浏览器流式读写能力限制；适合临时中大文件交互 | 受中继配额与浏览器流式能力双重约束；适合跨网应急小中体量传输 |
| **端到端加密（E2E）** | `omnidrop`：是（会话级临时 ECDH + AEAD，可叠加 TLS）；第三方协议：依各自协议的传输加密（见 [adapters.md](./adapters.md)） | 依各自协议的加密协商（如 TLS / 会话加密与短验证码或系统确认）；见 [adapters.md](./adapters.md) | 是（双端临时 ECDH + AEAD，中继仅透传密文帧） | 是（TLS 或会话级 AEAD，一次性会话密钥防局域网旁听） | 是（宿主与浏览器端到端协商 AEAD；会话密钥经 URL Fragment 传递，不发往服务端） |
| **离线容忍（`offline_tolerant`）** | `false` | `false` | `false` | `false` | `false` |
| **零知识中继保障** | N/A（无中继，纯直连） | N/A（无中继，纯近场直连） | `true`（无明文密钥、无磁盘落盘、仅内存转发） | N/A（无中继，局域网直连） | `true`（无明文密钥、无磁盘落盘、静态页不回传密钥） |
| **无客户端浏览器支持** | 否 | 否 | 否 | 是 | 是 |
| **持久化信任（`TrustRecord`）** | 是（仅限 `omnidrop` 身份；第三方协议端点恒为否） | 否（第三方协议端点永不写入或升级为 `trusted`） | 是 | 否（仅本次 `WebSession` 有效） | 否（仅本次 `WebSession` 有效） |

---

## 3. 设备发现、多协议聚合与存活性规则

### 3.1 多协议发现聚合与设备去重（Multi-Adapter Discovery Aggregation）

本地运行时并行驱动所有已启用且处于 `AdapterStatus` 为 `available` 或 `degraded` 的协议适配器执行设备发现，并将异构发现结果归一化聚合为统一的 `Device` 视图（完整去重算法与协议发现细节见 [core.md](./core.md) 与 [adapters.md](./adapters.md)）：

1. **端点归集（`Device.endpoints`）**：每个适配器发现的对端实例记录为一条 `DeviceEndpoint`（`{ protocol, protocol_peer_id, available_channels, address_hint?, verification_hint?, last_seen_at }`），写入对应 `Device.endpoints`。
2. **协议与通道聚合**：运行时由活跃 `Device.endpoints` 派生 `Device.supported_protocols`（按偏好排序的 `ProtocolKind` 列表）与 `Device.available_channels`（去重后的可达 `ChannelKind` 列表）。
3. **默认去重优先级与单次覆写**：当同一物理对端同时通过多个协议被发现并归并至同一个 `Device` 时，只要存在可用的 `omnidrop` 端点，`Device.preferred_protocol` 必须默认优先选择 `omnidrop`；无 `omnidrop` 端点时按 [adapters.md](./adapters.md) 定义的默认优先级选取。用户发起传输时仍可显式覆写本次传输使用的协议。
4. **统一可见性控制**：
   - 当 `ReceiveSettings.discoverable == false` 时，运行时必须同步撤销 `omnidrop` 与全部已启用第三方协议适配器的对外在线广播/可发现宣告，不再出现于周边设备列表；
   - 关闭可见性不影响本机主动扫描附近设备，也不影响用户通过二维码、短码或主动选定对端发起出站传输。

### 3.2 OmniDrop 协议（`omnidrop`）在线广播（Presence Advertisement）

1. **广播协议**：基于开放标准 mDNS / DNS-SD 在本地链路发布服务记录（服务类型 `_omnidrop._tcp.local.`）。
2. **最小公开元数据**：广播记录仅包含发现与初筛所需的非敏感字段：
   - `protocol_version`：支持的线协议主次版本；
   - `device_id`：本机稳定设备标识；
   - `display_name`：本机展示名称；
   - `device_kind`：`desktop` 或 `mobile`；
   - `key_fingerprint`：本机长期公钥的截断指纹（仅作初筛，完整公钥必须在握手阶段验证）；
   - 服务端口及当前活跃局域网接口地址。
3. **禁止广播敏感信息**：广播记录不得包含待传文件名、历史记录、私钥材料、用户目录路径或中继令牌（第三方协议适配器的对外广播同样遵循最小化元数据原则，见 [adapters.md](./adapters.md)）。

### 3.3 存活性、心跳与过期（Liveness & Expiry）

- **刷新与保活**：在线设备周期性刷新服务宣告（`omnidrop` 默认周期 15 秒，记录建议 TTL 45 秒；第三方适配器按各自协议心跳过期窗口更新对应 `DeviceEndpoint.last_seen_at`）。
- **端点级与设备级下线**：
  - 单个协议端点收到显式下线通告（如 DNS-SD TTL = 0）、适配器被用户停用或超过该协议过期窗口探活失败时，运行时从 `Device.endpoints` 中移除该端点并重算 `supported_protocols`、`preferred_protocol` 与 `available_channels`；
  - 若该 `Device` 仍有其他活跃端点，向客户端派发 `device.updated`（若归并设备因 `omnidrop` 端点移除而变更 `Device.device_id`，则清空 `omnidrop` 信任字段并按 [adapters.md](./adapters.md) 派发 `device.lost` + `device.discovered`）；
  - 当该 `Device` 的最后一个活跃端点失效，或对端运行时退出/切入不可发现模式时，从在线列表移除该设备并触发 `device.lost`（原因 `goodbye` 或 `expired`）。
- **网络与无线拓扑变更恢复**：监测到网络接口增删、IP 变更、Wi-Fi 切换、蓝牙状态变化或系统休眠唤醒时，运行时必须立即：
  1. 重新评估各协议适配器的 `AdapterStatus` 与 `AdapterDirectionSupport`（变更时推送 `adapter.state_changed`）；
  2. 重新绑定可用接口并触发各活跃适配器的发现宣告与查询；
  3. 将原网络下不可达的缓存端点地址失效并通知客户端更新（`device.updated` / `device.lost`，原因 `network_change`）。

### 3.4 广播受限时的直连入口（Manual Target & QR Direct Hint）

在企业网络或公共 Wi-Fi 开启客户端隔离/屏蔽组播（mDNS 不可用）时，OmniDrop 协议（`omnidrop`）提供不依赖广播的直连路径：

- **手动目标探测与 `#<last-octet>` 速连**：用户输入对端局域网地址与端口（`host:port`），或同网段 IPv4 尾段简写（`#<last-octet>` / `#<last-octet>:<port>`，自动拼接本机当前活跃 IPv4 网段前缀与默认端口），通过 `discovery.probe_endpoint` 建立 `omnidrop` 加密握手并获取经签名验证的 `Device` 信息（若对端服务不兼容 `omnidrop` 协议则返回 `ADAPTER_PROTOCOL_INCOMPATIBLE`）。
- **已信任设备历史地址自动单播探活**：对已信任的 `omnidrop` 对端，`TrustRecord.last_lan_endpoints` 本地记忆最近可达的最多 3 条局域网 `ip:port` 地址；执行 `discovery.start` 或 `discovery.refresh` 时，对未出现在 mDNS 发现列表中的已信任设备自动发起短超时并发单播探活，校验钉扎公钥通过后恢复为局域网直连在线设备（公钥变更仍强制触发 `TRUST_KEY_MISMATCH` 阻断）。
- **二维码直连提示（`lan_hints`）**：配对二维码与临时会话载荷可携带本机候选局域网地址列表（IPv4/IPv6 + 端口），扫码端跳过广播等待，直接对候选地址发起直连探测。
- 无论通过广播、手动输入还是二维码提示发现的 `omnidrop` 对端，都必须走完整的身份公钥校验与信任检查流程，不存在“免验证白名单通道”。

---

## 4. 零知识实时转发中继契约

零知识实时转发中继通道（`encrypted_relay` 与 `web_relay`）**仅适用于 OmniDrop 协议（`omnidrop`）**（`ProtocolAdapterCapabilities.supports_relay == true`）。当 `omnidrop` 双端不在同一局域网、或局域网直连被防火墙阻断时，系统可使用零知识实时转发中继（默认 `omnidrop.dazzlabs.io`，允许在 `ReceiveSettings.relay_endpoint` 中指定兼容的自托管中继地址；由 `ReceiveSettings.allow_encrypted_relay` 统一控制是否启用）。第三方协议适配器（`quick_share`、`airdrop`、`localsend`）绝不经由 OmniDrop 中继转发。

### 4.1 角色与会合模型（Rendezvous）

1. **房间创建**：发起方通过 TLS 连接到中继控制接口，请求分配一个临时会合房间，获得随机高熵的 `rendezvous_token`（至少 128 位随机熵）及房间过期时间 `expires_at`。
2. **令牌与密钥分离**：`rendezvous_token` 仅用于中继侧路由匹配，**严禁**作为端到端加密密钥或从中派生端到端密钥。端到端会话密钥由双方在流建立后通过临时 ECDH 协商，或在无客户端 Web 场景下由发起方生成独立 `session_secret` 放入 URL Fragment（`#...`）带外传递。
3. **严格 1-to-1 配对流**：
   - 发起方与接收方各自建立一条出站全双工二进制帧流（如基于 TLS 的 WebSocket 风格双向流）并绑定到同一 `rendezvous_token`；
   - 房间仅允许两个端点完成配对（`initiator` + `responder`）；一旦配对完成或房间已满，任何第三个连接请求必须被中继立即拒绝（`RELAY_ROOM_FULL`）。
4. **透明密文转发**：配对成功后，中继将一端收到的不透明二进制密文帧按序转发给另一端，不解析也不改写帧内端到端加密负载。

### 4.2 零知识与零存储硬不变量

| 不变量 | 强制约束 |
| --- | --- |
| **零磁盘落盘（No Storage）** | 中继服务端严禁将任何传输分块、清单、文件名、文本内容或加密负载写入磁盘、对象存储或数据库。所有数据仅在内存中短暂停留并即时转发。 |
| **零明文访问（No Plaintext）** | 中继服务端不持有端到端会话密钥，无法获知传输内容、文件数量、文件名或 MIME 类型。 |
| **Web 密钥隔离** | `web_relay` 的会话加密材料仅存在于链接的 URL Fragment（`#k=...`）或二维码本地解析结果中；浏览器按标准不向服务端发送 Fragment，静态 Web 端也不得将其回传给中继。 |
| **无账号与最小日志** | 中继不要求注册或登录；禁止记录可跨会话关联用户行为的持久设备画像，仅允许在内存中保留防滥用速率计数与必要运维聚合指标。 |
| **即断即毁** | 任一端断开连接或会话结束时，中继立即通知对端关闭流并销毁房间路由条目，不保留可延迟拉取的缓冲区。 |

### 4.3 超时、背压与公平性控制

- **未配对会合超时**：房间创建后若在 TTL 内（默认 300 秒）未完成双端配对，中继自动过期并回收（后续接入返回 `RELAY_ROOM_EXPIRED`）。
- **活跃流空闲超时**：双端配对后，若超过空闲窗口（默认 60 秒）无任何密文帧或应用层保活心跳，中继主动终止房间并向双端下发关闭原因（`TIMEOUT_TRANSFER_IDLE`）。
- **有界内存缓冲与背压传导**：中继为每个配对房间分配严格有界的内存转发窗口（防止慢接收端导致中继内存膨胀）；当接收端读取变慢时，中继必须停止从发送端继续读取以将背压传导至发送端，而非在服务端缓存积压。
- **速率与并发公平性**：中继按来源 IP 与单房间实施滑动窗口速率限制及单次会话并发数限制，超限时返回 `RELAY_RATE_LIMITED`；对于超出中继策略单次传输上限的流，返回 `RELAY_PAYLOAD_LIMIT_EXCEEDED`。

---

## 5. 协议路由、通道选择与回退规则

### 5.1 默认首选顺序

- **OmniDrop 协议（`omnidrop`）客户端对客户端传输**：`lan_direct` -> `encrypted_relay`
- **OmniDrop 协议（`omnidrop`）无客户端 Web 会话**：`web_local` -> `web_relay`
- **第三方协议适配器传输**：仅在选定协议的适配通道集合内建链（`localsend`：`lan_direct`；`quick_share`：`lan_direct` / `proximity_direct`；`airdrop`：`proximity_direct`，具体能力与探测顺序见 [adapters.md](./adapters.md)），不回退至中继。

### 5.2 选择与回退决策流程

```mermaid
flowchart TD
    Start["发起传输或创建 Web 会话"] --> Mode{"对端类型与目标协议"}
    Mode -- "web_guest（锁定 omnidrop）" --> CheckWebPolicy{"ReceiveSettings.allow_web_sessions == true ?"}
    CheckWebPolicy -- "否" --> FailWebPolicy["失败：TRANSFER_REJECTED_BY_POLICY"]
    CheckWebPolicy -- "是" --> CheckDualPath{"allow_encrypted_relay == true 且未锁定 web_local ?"}
    CheckDualPath -- "否（纯局域网模式）" --> LanOnlyWeb["生成纯局域网 access_url（仅 web_local）"]
    LanOnlyWeb --> UseWebLocal["锁定 web_local"]
    CheckDualPath -- "是（双路径入口模式）" --> DualPathWeb["生成双路径 access_url（Fragment 携带 k / pk / lan_hints）"]
    DualPathWeb --> TryWebLocal["1. 浏览器优先直连探测 web_local"]
    TryWebLocal --> WebLocalRes{"浏览器能否直连本地端点"}
    WebLocalRes -- "是" --> UseWebLocal
    WebLocalRes -- "否（跨网或局域网隔离）" --> UseWebRelay["2. 自动回退至 web_relay 并锁定 WebSession.channel"]

    Mode -- "desktop / mobile 且 protocol == omnidrop" --> TryLan["1. 尝试 lan_direct（mDNS 地址或 lan_hints 短超时探测）"]
    TryLan --> LanResult{"探测与握手结果"}
    LanResult -- "成功" --> UseLan["锁定 omnidrop + lan_direct 并进入要约与传输"]
    LanResult -- "安全校验失败（密钥不匹配或已拉黑）" --> AbortSec["立即中止，禁止回退（TRUST_KEY_MISMATCH / TRUST_PEER_BLOCKED）"]
    LanResult -- "网络不可达或超时" --> CheckRelayPolicy{"ReceiveSettings.allow_encrypted_relay == true ?"}
    CheckRelayPolicy -- "否" --> FailPolicy["失败：RELAY_DISABLED_BY_POLICY"]
    CheckRelayPolicy -- "是" --> TryRelay["2. 仅在 omnidrop 内回退至 encrypted_relay"]
    TryRelay --> RelayResult{"中继握手结果"}
    RelayResult -- "成功" --> UseRelay["锁定 omnidrop + encrypted_relay 并通知客户端"]
    RelayResult -- "安全校验失败" --> AbortSec
    RelayResult -- "中继不可达或限流" --> FailRelay["失败：RELAY_* 错误码（严禁降级至第三方协议）"]

    Mode -- "desktop / mobile 且 protocol != omnidrop" --> CheckAdapter{"适配器状态、方向与能力预检"}
    CheckAdapter -- "不可用 / 已停用 / 能力不匹配" --> FailAdapter["快速失败：ADAPTER_* 错误码（严禁静默切换协议）"]
    CheckAdapter -- "通过" --> TryThirdParty["使用该适配器支持的 lan_direct / proximity_direct 建链"]
    TryThirdParty --> ThirdPartyRes{"建链与要约结果"}
    ThirdPartyRes -- "成功" --> UseThirdParty["锁定选定 ProtocolKind + ChannelKind（无中继回退）"]
    ThirdPartyRes -- "失败" --> FailThirdParty["失败并上报对应错误码（不回退中继、不切换协议）"]
```

无客户端 Web 会话的双入口模式约定（保障跨网络浏览器实际可达回退链路，仅限 `omnidrop`）：

- **纯局域网模式（LAN-only）**：当 `allow_encrypted_relay == false`、公共/自托管中继不可达、或创建会话时显式指定 `preferred_channel == web_local` 时，仅开放本地端点并生成局域网入口 URL，在无公网环境下照常可用。
- **中继协同双路径模式（Relay-assisted Dual-Path）**：当 `allow_encrypted_relay == true` 且未锁定 `web_local` 时，宿主同时启动本地端点并申请中继会合房间，对外提供中继域名入口并在客户端独占的 URL Fragment 中附带 `lan_hints`。浏览器打开后优先尝试直连 `web_local`，探测超时或跨网不可达时无缝回退至 `web_relay`；双方握手完成后立即锁定 `WebSession.channel` 并向宿主客户端派发 `web_session.updated`。

### 5.3 显式约束与防降级铁律

1. **严禁跨协议静默降级或切换（Strict Protocol Routing Invariant）**：
   - 通道回退（`lan_direct` -> `encrypted_relay`、`web_local` -> `web_relay`）**仅适用于 `omnidrop` 协议内部**；
   - 当 `omnidrop` 不可达或失败时，运行时**严禁**静默降级或切换至任何第三方协议（`quick_share`、`airdrop`、`localsend`）；反之，用户显式指定某一第三方协议（或对端仅通过某第三方协议选中）失败时，运行时同样**严禁**在未经用户明确选择的情况下静默切换至 `omnidrop` 或其他第三方协议。
2. **禁止静默安全降级**：
   - 任何通道回退都不得关闭端到端加密、不得跳过身份公钥认证、不得绕过 `AutoAcceptPolicy` 或用户审批；
   - 若 `omnidrop` `lan_direct` 阶段触发 `TRUST_KEY_MISMATCH`、`TRUST_PEER_BLOCKED` 或 `AUTH_HANDSHAKE_FAILED`，运行时**严禁**将其视作普通网络故障并尝试回退至 `encrypted_relay`，必须立刻中止并向用户告警。
3. **显式可见性**：运行时必须在 `Transfer.protocol`、`Transfer.channel` / `WebSession.channel` 及事件流（`runtime.warning` / `transfer.state_changed`）中如实标明实际使用的协议与通道（包括自动回退至 `encrypted_relay` 或 `web_relay`），客户端据此向用户展示真实路径与安全级别。
4. **单次传输协议与通道双重不可变**：一次 `Transfer` 一旦进入 `offering` 及后续状态，即锁定当前选定的 `ProtocolKind` 与 `ChannelKind`（写入 `Transfer.protocol` 与 `Transfer.channel`）。传输中途若局域网或近场直连断开，本次传输直接迁移至 `failed`，不会在后台悄悄切换为 `encrypted_relay` 或其他协议续传；用户可显式重新发起传输以重新选择协议或通道。
5. **策略与适配器门禁不可绕过**：
   - 当 `ReceiveSettings.allow_encrypted_relay == false` 时，既不会自动回退至中继，也拒绝显式指定 `encrypted_relay` 或 `web_relay` 的请求，返回 `RELAY_DISABLED_BY_POLICY`；
   - 当 `ReceiveSettings.allow_web_sessions == false` 时拒绝创建无客户端 Web 会话，返回 `TRANSFER_REJECTED_BY_POLICY`；
   - 当目标协议适配器被停用或宿主机不支持时，直接快速失败并返回 `ADAPTER_DISABLED_BY_USER` / `ADAPTER_UNSUPPORTED_ON_HOST` 等对应错误码。

---

## 6. 设备身份、配对与信任握手

本节定义的长期非对称设备身份、二维码/短验证码配对、公钥钉扎（`TrustRecord`）与 `trusted_only` 自动接收机制**严格仅适用于 OmniDrop 协议（`omnidrop`）身份**（`ProtocolAdapterCapabilities.supports_trust_pinning == true`）。第三方协议端点的临时校验与安全边界见 6.5 节与 [adapters.md](./adapters.md)。

### 6.1 本地设备身份与前向安全密钥协商

- **长期设备身份（`LocalIdentity`）**：
  - 设备首次初始化时在本地生成长期非对称签名密钥对（如 Ed25519）；
  - `device_id` 由长期公钥稳定派生（或与公钥强绑定），`key_fingerprint` 为长期公钥的 SHA-256 摘要的人类可读编码；
  - 长期私钥必须存放于操作系统安全密钥存储中，禁止导出或明文写入普通配置/日志，亦严禁向任何第三方协议适配器暴露。
- **会话密钥与前向安全（Forward Secrecy）**：
  - 每次 `omnidrop` 连接均生成全新的临时非对称密钥交换对（如 X25519 ECDH）；
  - 双方以长期身份私钥对握手转录（含协议版本、双方 `device_id`、双方临时公钥与随机数）进行数字签名，完成双向身份认证；
  - 共享密钥经标准密钥派生函数（HKDF-SHA256）派生出发送与接收方向的独立 AEAD 会话密钥（如 ChaCha20-Poly1305 或 AES-256-GCM），保证单次会话密钥泄露不危及历史或未来传输。

### 6.2 配对方式（仅 `omnidrop`）

#### A. 二维码配对（QR Pairing）

二维码承载结构化 URI 载荷，同时支持局域网与跨网会合：

- 客户端间配对 URI 示例语义：`omnidrop://pair?v=1&id=<device_id>&pk=<public_key_or_hash>&sec=<ephemeral_secret>&hints=<lan_hints>&rt=<rendezvous_token>&exp=<unix_ts>`
- 无客户端 Web 会话 URL 示例语义：
  - 纯局域网模式（`allow_encrypted_relay == false`、中继不可达或显式指定 `preferred_channel == web_local`）：`https://<lan_host>:<port>/s/<session_token>#k=<session_secret>`（局域网离线可用）；
  - 中继协同双路径模式（`allow_encrypted_relay == true` 且未锁定 `web_local`）：`https://omnidrop.dazzlabs.io/s/<rendezvous_token>#k=<session_secret>&pk=<host_key_fingerprint>&lan=<lan_hints>`（`session_secret`、宿主公钥指纹与局域网直连提示 `lan_hints` 全部严格置于仅浏览器本地解析、永不发往中继服务端的 URL Fragment 中；浏览器优先探测 `web_local`，不可达时回退 `web_relay`）。
- `ephemeral_secret` / `session_secret` 是一次性高熵随机值，参与握手密钥派生或认证绑定，确保扫码双方直接建立抗中间人攻击（MITM）的信任锚点；二维码过期后立即失效。

#### B. 短验证码配对（Pairing Code / SAS）

- 适用于不便于扫码的桌面间或跨网场景；
- **同网段直连配对**：双方建立临时 ECDH 加密通道后，由完整握手转录确定性派生 6 位数字短认证串（SAS），两端同时展示；用户核对一致并均调用 `pairing.confirm` 后完成密钥钉扎；
- **跨网短码会合**：发起方生成短时有效的组合会合码（定位中继房间 + 防离线字典爆破的口令认证交换 PAKE / 限次尝试校验），建立会话后再比对 SAS 并确认，单房间校验失败超过阈值（默认 3 次）立即销毁房间。

### 6.3 信任级别、密钥钉扎与变更告警（仅 `omnidrop`）

| `TrustLevel` | 含义 | 传输行为 |
| --- | --- | --- |
| `untrusted` | 未配对的新设备或已撤销信任的设备 | 可接收要约，但受 `AutoAcceptPolicy` 限制（`always_ask` 与 `trusted_only` 下均需人工确认，永不自动接收） |
| `trusted` | 已完成扫码或 SAS 配对并钉扎 `(device_id, pinned_public_key)` 的 `omnidrop` 设备 | 仅当本次传输协议为 `omnidrop`、`AutoAcceptPolicy == trusted_only`、`key_mismatch == false` 且未超 `max_auto_accept_bytes` 时允许自动接收；展示“已信任”标记 |
| `blocked` | 用户显式拉黑的 `omnidrop` 设备 | 运行时在握手层直接拒绝其所有配对与传输要约（`TRUST_PEER_BLOCKED`），不打扰用户 |

**信任升级与撤销**：
- `untrusted -> trusted`：必须经由成功的 `omnidrop` 二维码配对或双端 SAS 确认，写入或更新 `TrustRecord`（记录 `pinned_public_key`、`paired_via`、`paired_at`、`last_verified_at`）。
- `trusted -> untrusted` / `blocked`：用户随时可在本地执行 `trust.set_level` 或 `trust.remove` 立即生效；若切换为 `blocked`，运行时立即中止该设备所有待确认与活动 `omnidrop` 传输（`waiting_acceptance` 迁移至 `rejected`，`offering / transferring / verifying` 迁移至 `failed`，统一记录 `TRUST_PEER_BLOCKED` 并清理未提交暂存文件）。

**密钥变更不匹配告警（Key-Change Mismatch Alarm）**：
- 每当已存在钉扎公钥的 `device_id`（特别是 `trusted` 设备）在握手阶段出示了与本地 `TrustRecord` 不同的 `public_key`：
  1. 运行时**立即中止握手**，绝不触发自动接收，也不进入要约阶段；
  2. 向客户端派发高优先级事件 `trust.key_mismatch`（携带 `device_id`、`pinned_fingerprint`、`observed_fingerprint`、`observed_public_key` 与 `channel`），并在失败响应的 `TRUST_KEY_MISMATCH` 错误 `details` 中附带同等结构化字段；
  3. 禁止任何形式的静默公钥覆盖（No silent TOFU overwrite）；
  4. 仅当用户确认对端确实重装或更换密钥后，由客户端携带事件/错误中返回的 `observed_public_key` 调用 `trust.set_level(..., reset_key_pinning = true, expected_public_key = observed_public_key)` 或重新完成配对，方可替换本地钉扎记录。

### 6.4 无客户端 `web_guest` 的临时信任边界

- 浏览器接入端归类为 `DeviceKind = web_guest`，仅通过 `omnidrop` 的 `WebSession` 接入，不具备长期可信本地密钥存储；
- 每次 `WebSession` 仅绑定一个临时的浏览器会话身份；浏览器完成加密握手后，统一要求宿主显式调用 `web_session.approve_peer` 批准接入，会话方可由 `active` 推进至 `paired`；
- `WebSession` 结束或过期后，所有会话密钥与临时身份立即销毁，严禁将 `web_guest` 写入持久化 `TrustRecord` 或赋予 `trusted` 自动接收权限。

### 6.5 第三方协议端点的信任与确认边界

- 通过 `quick_share`、`airdrop` 或 `localsend` 发现的端点不具备 OmniDrop 长期公钥身份钉扎能力（`supports_trust_pinning = false`、`supports_auto_accept = false`），严禁写入持久化 `TrustRecord` 或提升至 `trusted`；对仅包含第三方协议端点的设备发起 `pairing.*` 或 `trust.*` 操作必须返回 `ADAPTER_CAPABILITY_UNSUPPORTED`。
- **强人工确认铁律**：所有来自第三方协议（`protocol != omnidrop`）的入站传输要约，即便对应物理设备经去重后已关联某条 `trusted` 的 `omnidrop` `TrustRecord`，也**绝不**触发 `AutoAcceptPolicy == trusted_only` 自动接收，必须统一进入 `waiting_acceptance` 由用户人工确认（在 `AutoAcceptPolicy == never_receive` 下则统一返回 `TRANSFER_REJECTED_BY_POLICY` 拒绝）。
- 第三方协议各自支持的临时单次校验机制（例如 `quick_share` 的短验证码比对或 `localsend` 的单次 PIN 验证）仅在当前传输会话内生效，校验通过后仍须完成人工确认流程，不产生跨会话持久化信任。

---

## 7. 设计取舍（Why Not）

- **为什么采用零知识实时转发而非中继磁盘暂存？**  
  服务端磁盘暂存会引入高昂存储带宽成本、用户数据留存合规风险、垃圾回收复杂度以及账号与配额系统。OmniDrop 专注双端在线即时投递，纯内存零知识实时转发在最小化隐私暴露的同时保持中继极简与低延迟。
- **为什么严禁在 `omnidrop` 与第三方协议之间自动回退或降级？**  
  `omnidrop` 与第三方协议在密钥钉扎、目录/链接能力支持与跨网中继上存在本质差异。若在 `omnidrop` 不可达时静默降级至第三方协议（或反之），会悄然改变加密认证边界与功能契约，违背用户预期。
- **为什么第三方协议入站传输一律禁止自动接收且不写入 `TrustRecord`？**  
  第三方互操作协议普遍缺乏 OmniDrop 长期公钥钉扎机制，或依赖共享网络中可伪造的临时标识。将持久化信任与 `trusted_only` 自动接收严格收敛在 `omnidrop` 身份内，可避免第三方协议成为自动落盘攻击面。
- **为什么密钥变更时强制阻断而非静默 TOFU 覆盖？**  
  静默覆盖允许同局域网攻击者通过伪造 `device_id` 接管已信任身份并绕过 `trusted_only` 自动接收。显式阻断并展示新旧指纹对比虽在设备重装时多出一次人工确认，但守住了自动接收的安全底线。
- **为什么传输中途禁止自动在 `lan_direct` 与 `encrypted_relay` 间切换？**  
  大文件传输若因局域网瞬断在后台静默切到公网中继，会导致意外的公网/蜂窝流量消耗并改变数据路径。直接失败并交由用户显式重连，既透明又避免隐蔽回退风险。
- **为什么不允许将 `web_guest` 持久化为 `trusted` 设备？**  
  浏览器本地存储易受清理、扩展访问或公用设备多人共享影响，缺乏操作系统级密钥隔离。将 `web_guest` 严格限定为单次 `WebSession` 生命周期可显著收窄凭证泄露半径。

---

## 8. 待决问题（Open Questions）

- `web_local` 局域网零证书告警方案已收敛：纯局域网直连入口采用本地 HTTP 端点配合严格位于浏览器 URL Fragment 中的高熵会话密钥证明（`#k=<session_secret>`，加载后立即从地址栏剥离，不随请求发送）并支持 Private Network Access 预检响应头，确保 iOS Safari、Android Chrome 与桌面浏览器均零证书告警即扫即用。
- 公共中继 `omnidrop.dazzlabs.io` 的默认单房间速率上限、并发连接配额与单次会话最大持续时长具体数值，需结合上线前基准容量评估确定。
