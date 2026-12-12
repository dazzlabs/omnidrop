# 运行时控制协议、事件流与端到端传输协议规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](./README.md) · [core.md](./core.md) · [transport.md](./transport.md) · [adapters.md](./adapters.md)

## 1. 概述与协议边界

本规范定义 OmniDrop 的四层交互契约与统一安全基线：

1. **本地运行时控制 API**：客户端（桌面、移动、命令行等）向本地运行时发起的命令与查询接口，统一覆盖 OmniDrop 协议（`omnidrop`）与所有可插拔协议适配器（`quick_share`、`airdrop`、`localsend`）；
2. **结构化事件流**：本地运行时向订阅客户端实时推送的状态变化、适配器可用性、进度的单调有序事件流；
3. **端到端对等传输线协议**：OmniDrop 协议（`omnidrop`）发送端与接收端（含无客户端浏览器端）在认证加密通道上交换的握手、要约、分块流转、校验、取消与终结协议（第三方协议线层交互由各协议适配器封装并归一化接入同一生命周期与接收门禁，详见 [adapters.md](./adapters.md)）；
4. **统一错误码目录与安全隔离基线**：跨 API、事件、线协议与协议适配器复用的标准错误码，以及对全部协议一致强制执行的路径、文件系统、加密与抗滥用约束。

本规范仅约束接口语义、字段契约、状态前置条件与安全不变量，不绑定任何特定编程语言、序列化编码或进程间通信机制。

---

## 2. 本地运行时控制 API

控制 API 采用请求-响应语义，所有操作按领域命名为 `<domain>.<action>`。调用失败时返回统一结构 `{ error_code, message, retryable, details }`，其中 `error_code` 必须取自第 5 节错误码目录。

高影响状态变更操作（如接受要约、确认配对、重置钉扎密钥）必须携带唯一目标标识或预期状态锚点，防止多窗口并发或迟到点击触发过期操作（冲突时返回 `STALE_OPERATION_REJECTED`）。

### 2.1 身份、配置与通道能力（Identity, Settings & Capabilities）

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `identity.get` | 无 | `LocalIdentity`（含 `device_id`, `display_name`, `device_kind`, `key_fingerprint`, `public_key`, `runtime_epoch`） | 返回本机公开身份摘要；**严禁**返回私钥材料（`private_key_ref` 仅运行时内部使用） |
| `identity.update_display_name` | `display_name` | 更新后的 `LocalIdentity` | 校验非空与长度限制，持久化并触发所有已启用协议适配器的在线广播名称刷新 |
| `settings.get` | 无 | `ReceiveSettings` | 返回当前接收策略、默认接收目录、冲突策略、可见性、中继与 Web 会话开关、超时、历史保留及 `protocol_configs`（`ProtocolAdapterConfig[]`，仅暴露只读 `pin_configured: Boolean`，**严禁**返回明文 PIN 或哈希）配置 |
| `settings.update` | 部分或全部 `ReceiveSettings` 字段（含可选 `protocol_configs`: `ProtocolAdapterConfig[]`，每项可附带只写字段 `pin`: `string?`） | 更新后的 `ReceiveSettings`（`protocol_configs` 仅返回只读 `pin_configured: Boolean`，不回显 `pin`） | 变更 `receive_directory` 时校验目录存在且可写（否则 `STORAGE_PATH_NOT_WRITABLE`）；变更 `discoverable`、`allow_encrypted_relay`、`allow_web_sessions` 或 `protocol_configs`（`{ protocol, enabled, require_pin, pin? }`）立即生效。对 `protocol_configs` 校验：(1) `protocol == omnidrop` 时禁止 `enabled = false`（返回 `INVALID_ARGUMENT`）；(2) 对 `status == unsupported` 的协议设置 `enabled = true` 返回 `ADAPTER_UNSUPPORTED_ON_HOST`；(3) 对 `supports_pin_verification == false` 的协议设置 `require_pin = true` 或传入 `pin` 返回 `ADAPTER_CAPABILITY_UNSUPPORTED`；(4) 设置 `require_pin = true` 时必须满足已有 `pin_configured == true` 或本次请求同时提供非空只写 `pin`，否则返回 `INVALID_ARGUMENT`；(5) 将已运行适配器置为 `enabled = false` 时执行与 `adapter.set_enabled(..., false)` 相同的清理语义（中止在途传输为 `cancelled` / `TRANSFER_CANCELLED_LOCAL`、清理未提交暂存文件并保留已原子提交条目、移除发现端点并派发 `device.updated` / `device.lost`，保留既有 `draft` 不变）；适配器启停变更同步触发 `adapter.state_changed` |
| `transport.get_capabilities` | 无 | `ChannelCapabilities[]` | 返回五类 `ChannelKind`（`lan_direct`、`proximity_direct`、`encrypted_relay`、`web_local`、`web_relay`）的能力声明及当前策略下的实时可用状态，供客户端适配界面与安全提示 |

### 2.2 协议适配器（Protocol Adapters）

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `adapter.list` | 无 | `ProtocolAdapterState[]` | 返回全部已注册协议适配器（`omnidrop`、`quick_share`、`airdrop`、`localsend`）的实时状态快照，每项包含 `{ protocol, enabled, status, direction_support, status_reason_code?, capabilities }` |
| `adapter.set_enabled` | `protocol`（`ProtocolKind`）, `enabled`（布尔值） | 更新后的 `ProtocolAdapterState` | 快捷启用或停用指定第三方协议适配器，同步持久化至 `ReceiveSettings.protocol_configs` 中对应项的 `enabled` 并立即生效（启停该适配器的发现与入站监听，同时派发 `adapter.state_changed`）。前置条件与副作用：(1) 核心协议 `omnidrop` 不可停用，传入 `enabled = false` 返回 `INVALID_ARGUMENT`；(2) 若目标适配器在当前宿主机不可用（`status == unsupported`），传入 `enabled = true` 返回 `ADAPTER_UNSUPPORTED_ON_HOST`；(3) 停用已运行适配器会立即将该协议所有在途传输（`offering \| waiting_acceptance \| transferring \| verifying`）中止并迁移至 `cancelled`（`TRANSFER_CANCELLED_LOCAL`），清理全部未提交暂存文件（保留已原子提交的条目），撤销对外广播并移除该协议发现端点（派发 `device.updated` / `device.lost`），对新入站要约返回 `ADAPTER_DISABLED_BY_USER`；同时保留既有 `draft` 完好不变，且不删除已完成历史记录 |

### 2.3 设备发现（Discovery）

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `discovery.start` | 无 | `{ active: true }` | 启动 `omnidrop` 及全部已启用且可用适配器（`status` 为 `available \| degraded`）的设备发现监听；若 `discoverable == true` 同步启动对外在线广播 |
| `discovery.stop` | 无 | `{ active: false }` | 停止全部协议发现并发送下线通告，保留已配对的持久化 `TrustRecord` |
| `discovery.refresh` | 无 | `{ refreshed_at }` | 立即触发一次跨已启用协议适配器的主动探活与广播刷新 |
| `discovery.list_devices` | 可选 `include_offline_trusted` | `Device[]` | 返回当前在线设备聚合快照（含 `supported_protocols`、`preferred_protocol`、`endpoints`（`DeviceEndpoint[]`）、`available_channels`、`trust_level`、`key_mismatch`） |
| `discovery.probe_endpoint` | `host`, `port`, 可选 `expected_device_id` | `Device` | 主动探测指定地址的 `omnidrop` 端点并完成身份签名校验；若对端协议不兼容返回 `ADAPTER_PROTOCOL_INCOMPATIBLE`，若遇密钥冲突立刻返回 `TRUST_KEY_MISMATCH` |

### 2.4 配对与信任管理（Trust & Pairing）

> **协议作用域限制**：本节全部 `pairing.*` 与 `trust.*` 操作严格限定于 OmniDrop 协议（`omnidrop`）身份（`ProtocolAdapterCapabilities.supports_trust_pinning == true`）。对仅通过第三方协议（`quick_share`、`airdrop`、`localsend`）发现且无 `omnidrop` 身份/端点的设备调用本节操作，一律返回 `ADAPTER_CAPABILITY_UNSUPPORTED`。

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `pairing.create_invitation` | 可选 `allow_relay`, 可选 `ttl_seconds` | `{ pairing_id, qr_payload, pairing_code, expires_at }` | 生成一次性 `omnidrop` 配对邀请；过期自动失效 |
| `pairing.join` | `qr_payload`、`pairing_code` 或已发现设备的 `peer_device_id` | `{ pairing_id, peer_device, key_fingerprint, sas_code, expires_at }` | 解析二维码/短码或直接向局域网已发现的 `omnidrop` 设备发起临时 ECDH 加密握手，返回待双方核对的 `sas_code` 与对端指纹；若 `peer_device_id` 仅包含第三方协议端点则返回 `ADAPTER_CAPABILITY_UNSUPPORTED` |
| `pairing.confirm` | `pairing_id`, `expected_key_fingerprint` | `TrustRecord` | 校验 `pairing_id` 有效且指纹与当前会话一致后完成 `omnidrop` 配对并钉扎公钥（`TrustLevel = trusted`） |
| `pairing.reject` | `pairing_id`, 可选 `reason` | `{ pairing_id, status }` | 拒绝或取消进行中的配对请求（幂等） |
| `trust.list` | 可选 `trust_level` | `TrustRecord[]` | 列出本地已持久化的 `omnidrop` 设备信任记录 |
| `trust.set_level` | `device_id`, `trust_level`, 可选 `reset_key_pinning`, 可选 `expected_public_key` | `TrustRecord` | 更新 `omnidrop` 设备的 `TrustLevel`（`untrusted \| trusted \| blocked`）：(1) 严禁对 `DeviceKind == web_guest` 调用（返回 `INVALID_ARGUMENT`）；(2) 严禁对仅含第三方协议端点且无 `omnidrop` 身份的设备调用（返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）；(3) 设为 `trusted` 时必须已有已钉扎 `TrustRecord` 且 `key_mismatch == false`（禁止绕过配对直接信任），若处于密钥冲突状态则必须显式传入 `reset_key_pinning = true` 且 `expected_public_key` 匹配当前观测公钥；(4) 允许对尚未握手的 `omnidrop` mDNS 发现设备设为 `blocked`（此时 `pinned_public_key` 允许为空）；(5) 设为 `blocked` 时立即中止该设备所有 `omnidrop` 交互：`waiting_acceptance -> rejected`，`offering / transferring / verifying -> failed`（统一记录 `TRUST_PEER_BLOCKED` 并清理暂存文件） |
| `trust.remove` | `device_id` | `{ device_id, removed: true }` | 删除 `omnidrop` 设备的 `TrustRecord` 并清除已钉扎公钥；若目标为仅含第三方协议端点的非 `omnidrop` 设备返回 `ADAPTER_CAPABILITY_UNSUPPORTED` |

### 2.5 传输与历史（Transfers）

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `transfer.create_draft` | 可选 `items`（本地文件/目录源路径或内联 `text`/`link` 载荷，可标记 `is_clipboard_snapshot`）, 可选 `target_protocol`（`ProtocolKind?`） | `Transfer`（`state = draft`） | 创建暂存批次（用于桌面投放架或系统分享扩展逐步装配），尚未选定目标对端；可选记录预选的 `target_protocol` 以便界面预览能力约束 |
| `transfer.update_draft` | `transfer_id`, 可选 `add_items[]`, 可选 `remove_item_ids[]`, 可选 `target_protocol`（`ProtocolKind?`） | 更新后的 `Transfer` | 仅对处于 `draft` 状态的传输有效；增删条目、重算 `item_count` 与 `total_bytes`，并支持更新或清除 `target_protocol` |
| `transfer.submit_draft` | `transfer_id`, `target`（`{ peer_device_id }` 或 `{ web_session_id }`）, 可选 `protocol`（`ProtocolKind?`）, 可选 `preferred_channel`（`ChannelKind?`）, 可选 `verification_pin`（`string?`） | `Transfer`（`state = offering`） | 校验 `draft` 至少包含 1 个有效条目且源文件可读。**协议解析与预检**：(1) 当 `target` 为 `web_session_id` 时强制锁定 `protocol = omnidrop`（传入其他协议返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）；当 `target` 为 `peer_device_id` 时按 `显式 protocol -> 草稿 target_protocol -> Device.preferred_protocol` 解析；(2) 校验目标适配器处于启用且具备出站能力（`send_and_receive \| send_only`）、对端存在该协议端点、所选 `preferred_channel` 与协议兼容，且全部条目满足 `ProtocolAdapterCapabilities`（如目录/文本/链接支持与 `max_single_item_bytes`），不满足时快速失败（`ADAPTER_UNSUPPORTED_ON_HOST`、`ADAPTER_DISABLED_BY_USER`、`ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`、`ADAPTER_CAPABILITY_UNSUPPORTED`、`ADAPTER_PROTOCOL_INCOMPATIBLE`）；(3) 若目标接收端启用 PIN 保护（如 `localsend`），未传或错误校验 `verification_pin` 返回 `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID`；(4) 上述可恢复预检拒绝（`ADAPTER_*`、`STORAGE_ITEM_NOT_FOUND`）仅拒绝本次提交命令，**保持原传输处于 `draft` 状态不变**，便于客户端调整条目、切换协议或补填 `verification_pin` 后使用同一 `transfer_id` 重试；(5) 全部预检通过后锁定 `Transfer.protocol` 与 `Transfer.channel` 并发起要约，严禁静默切换协议 |
| `transfer.create_and_send` | `target`（`{ peer_device_id }` 或 `{ web_session_id }`）, `items`（本地文件/目录源路径或内联 `text`/`link` 载荷，可标记 `is_clipboard_snapshot`）, 可选 `protocol`（`ProtocolKind?`）, 可选 `preferred_channel`（`ChannelKind?`）, 可选 `verification_pin`（`string?`） | `Transfer` | 一步创建 `outgoing` 传输并直接进入 `offering`；默认 `protocol` 取 `Device.preferred_protocol`（`web_session_id` 目标强制锁定 `omnidrop`）；校验源文件可读（否则 `STORAGE_ITEM_NOT_FOUND`）、目标未被拉黑，并执行与 `transfer.submit_draft` 完全一致的适配器状态、`ProtocolAdapterCapabilities` 与 PIN 预检（快速失败返回对应 `ADAPTER_*` 错误码，严禁静默切换协议） |
| `transfer.accept` | `transfer_id`, 可选 `receive_directory`, 可选 `conflict_policy`, 可选 `verification_code_confirmed`（`bool?`） | `Transfer` | 仅对处于 `waiting_acceptance` 的 `incoming` 传输有效；若本次入站传输携带需人工核对的短验证码（如 `quick_share` 的 `verification_code`），必须显式传入 `verification_code_confirmed = true` 方可接受（否则返回 `INVALID_ARGUMENT`）；校验空间、路径沙箱与目录写权限，固定 `receive_directory_applied` 与 `conflict_policy_applied`，通知对应协议适配器接受要约并迁移至 `transferring` |
| `transfer.reject` | `transfer_id`, 可选 `reason` | `Transfer` | 仅对处于 `waiting_acceptance` 的 `incoming` 传输有效；通知对应协议适配器拒绝要约并迁移至 `rejected` |
| `transfer.cancel` | `transfer_id` | `Transfer` | 发送方或接收方中止未终结传输（`draft \| offering \| waiting_acceptance \| transferring \| verifying`），触发清理并迁移至 `cancelled`（对已 `cancelled` 幂等；若已完成原子提交并进入 `completed` 等其他终态则返回 `INVALID_STATE_TRANSITION`；若对端协议 `supports_cancel == false`，本地仍立即断开链路、清理未提交暂存并收敛为 `cancelled`） |
| `transfer.get` | `transfer_id` | `Transfer`（含 `protocol`、处于 `waiting_acceptance` 时的内存瞬态 `verification_code?` 与完整 `TransferItem[]`） | 查询单次传输详情与各条目进度、`final_path`、`conflict_resolution`（`verification_code` 仅在活动 `waiting_acceptance` 期间返回，不落盘） |
| `transfer.list` | 可选 `direction`, 可选 `states[]`, 可选 `limit`, 可选 `cursor` | `{ transfers: Transfer[], next_cursor }` | 分页列出活动及历史传输 |
| `transfer.delete_history` | `transfer_id` | `{ transfer_id, deleted: true }` | 仅允许删除已终结传输记录（活动传输返回 `INVALID_STATE_TRANSITION`）；**不删除**用户已接收文件 |
| `transfer.clear_history` | 可选 `before_timestamp` | `{ deleted_count }` | 清空符合条件的已终结历史记录，不影响活动传输与磁盘文件 |

### 2.6 无客户端 Web 会话（Web Sessions）

> **协议作用域限制**：无客户端 Web 会话严格锁定为 `protocol == omnidrop`（`ProtocolAdapterCapabilities.supports_web_session == true`），不经由任何第三方协议适配器运行。

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `web_session.create` | `mode`（`WebSessionMode`）, 可选 `preset_transfer_id` 或 `items`（仅 `send_to_web` / `bidirectional` 允许预置待发项）, 可选 `preferred_channel`（`web_local \| web_relay`）, 可选 `max_transfers`, 可选 `ttl_seconds` | `WebSession`（含 `session_id`, `channel`, `access_url`, `qr_payload`, `pairing_code`, `expires_at`） | 强制锁定 `protocol == omnidrop`；当 `allow_web_sessions == false` 时拒绝（`TRANSFER_REJECTED_BY_POLICY`）。**入口模式**：(1) 当 `allow_encrypted_relay == false`、中继不可达或显式指定 `preferred_channel == web_local` 时，采用纯局域网模式（`access_url = https://<lan_host>:<port>/s/<session_token>#k=<session_secret>`）；(2) 当 `allow_encrypted_relay == true` 且未锁定 `web_local` 时，采用双路径入口（`access_url = https://omnidrop.dazzlabs.io/s/<rendezvous_token>#k=<session_secret>&pk=<host_key_fingerprint>&lan=<lan_hints>`，密钥与局域网提示均置于客户端独占 Fragment 中），浏览器优先探测 `web_local` 并在不可达时自动回退 `web_relay`，握手完成后锁定 `WebSession.channel` 并派发 `web_session.updated`；若显式指定 `preferred_channel == web_relay` 但 `allow_encrypted_relay == false` 返回 `RELAY_DISABLED_BY_POLICY`。**预置草稿生命周期**：指定 `preset_transfer_id`（须为 `item_count >= 1` 的 `draft`，且若设置了 `target_protocol` 必须为 `omnidrop`，否则返回 `ADAPTER_CAPABILITY_UNSUPPORTED`）时写入其 `web_session_id`，会话经 `web_session.approve_peer` 进入 `paired` 后自动以 `paired_guest_id`、`protocol = omnidrop` 与 `web_session.channel` 迁移至 `offering`；若会话在 `active` 阶段关闭或过期，解除 `web_session_id` 并保留原 `draft` 完好不丢弃。`session_secret_ref` 仅运行时内部持有 |
| `web_session.approve_peer` | `session_id`, `pending_peer_id` | `WebSession` | 批准待接入的浏览器端点，绑定 `paired_guest_id` 并将状态从 `active` 推进至 `paired`；防过期锚点校验 `pending_peer_id` |
| `web_session.reject_peer` | `session_id`, `pending_peer_id` | `WebSession` | 拒绝待接入浏览器端点并断开该连接 |
| `web_session.close` | `session_id` | `WebSession` | 立即关闭会话（进入 `closed`），吊销一次性令牌并中止该会话上未完成的传输（幂等） |
| `web_session.list` | 可选 `include_closed` | `WebSession[]` | 列出当前活动或近期结束的 Web 会话 |

### 2.7 事件订阅（Events）

| 操作名 | 输入参数 | 返回内容 | 语义与前置条件 |
| --- | --- | --- | --- |
| `events.subscribe` | 可选 `epoch`, 可选 `last_seq` | `{ subscription_id, epoch, baseline_seq }` | 建立实时事件流订阅（`epoch` 等于当前 `LocalIdentity.runtime_epoch`）；若未提供 `epoch`、`epoch` 与当前运行时不匹配或 `last_seq` 已超出回放窗口，首条事件必为 `runtime.snapshot` |
| `events.unsubscribe` | `subscription_id` | `{ unsubscribed: true }` | 取消订阅并释放服务端事件队列 |

---

## 3. 结构化事件流

本地运行时通过单向有序事件流向所有订阅客户端推送状态更新。

### 3.1 事件信封与重连安全

每条事件封装在统一信封中：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `epoch` | 字符串 | 运行时启动纪元唯一标识（等于当前 `LocalIdentity.runtime_epoch`，每次重启刷新，防止重启后序号回绕引发错位） |
| `seq` | 64 位无符号整数 | 当前 `epoch` 内从 `1` 开始严格单调递增、无间隙的序列号 |
| `timestamp` | 整数 | UTC 毫秒时间戳 |
| `event` | 字符串 | 规范事件名（见 3.2 节） |
| `payload` | 对象 | 事件结构化载荷，须携带客户端采取后续动作所需的全部 ID 与上下文 |

### 3.2 规范事件目录

| 事件名 | 触发时机 | 关键载荷字段 |
| --- | --- | --- |
| `runtime.snapshot` | 首次订阅、重启 `epoch` 变化、或慢客户端队列溢出重同步 | `identity`, `settings`（`protocol_configs` 仅含只读 `pin_configured`，不含明文 PIN）, `adapters[]`（`ProtocolAdapterState[]`）, `devices[]`, `active_transfers[]`（处于 `waiting_acceptance` 的活动传输携带内存瞬态 `verification_code?`）, `active_web_sessions[]`, `snapshot_seq` |
| `adapter.state_changed` | 协议适配器启用/停用、宿主机硬件或权限状态变化导致可用性/方向支持变更 | `protocol`, `enabled`, `status`, `direction_support`, `status_reason_code?`, `capabilities`（完整 `ProtocolAdapterState`） |
| `device.discovered` | 任一活跃协议发现新在线设备或手动探测成功 | `device`（完整 `Device` 对象，含 `supported_protocols`, `preferred_protocol`, `endpoints[]`） |
| `device.updated` | 设备名称、`supported_protocols`、`preferred_protocol`、`endpoints`、`available_channels`、`trust_level` 或 `key_mismatch` 变更 | `device` |
| `device.lost` | 设备全部协议端点均下线、心跳超时或网络切换后失联 | `device_id`, `reason`（`goodbye \| expired \| network_change`） |
| `pairing.requested` | 收到来自 `omnidrop` 对端的配对请求 | `pairing_id`, `peer_device`, `key_fingerprint`, `sas_code`, `channel`, `expires_at` |
| `pairing.completed` | 配对双方均确认完成并写入钉扎信任 | `pairing_id`, `device_id`, `trust_record` |
| `pairing.failed` | 配对被拒、取消、超时或校验失败 | `pairing_id`, `device_id`, `error_code` |
| `trust.key_mismatch` | 已钉扎 `omnidrop` `device_id` 出示了不同的长期公钥 | `device_id`, `display_name`, `pinned_fingerprint`, `observed_fingerprint`, `observed_public_key`, `channel` |
| `transfer.offer_received` | 收到入站传输要约（无论需确认或已自动接受，覆盖全部协议适配器） | `transfer`（含 `protocol`, `items[]` 与 `total_bytes`）, `protocol`（`ProtocolKind`）, `peer_device`, `channel`, `auto_accepted`, 可选 `verification_code`（`string?`）, `expires_at` |
| `transfer.state_changed` | 任意方向、任意协议传输发生 `TransferState` 迁移 | `transfer_id`, `direction`, `protocol?`（`ProtocolKind?`，`draft` 阶段可为空，进入 `offering` / `waiting_acceptance` 及后续状态必填）, `previous_state`, `state`, `channel?`（`ChannelKind?`，`draft` 阶段可为空，进入 `offering` / `waiting_acceptance` 及后续状态必填）, 可选 `verification_code`（`string?`，如 `quick_share` 发送端/接收端进入 `waiting_acceptance` 时下发）, `error_code` |
| `transfer.progress` | 传输进行中的聚合进度更新 | `transfer_id`, `current_item_id`, `transferred_bytes`, `total_bytes`, `completed_items`, `total_items`, `bytes_per_second` |
| `transfer.completed` | 全部条目校验通过并原子落盘提交 | `transfer_id`, `direction`, `protocol`（`ProtocolKind`）, `items[]`（含 `final_path`, `conflict_resolution`, `inline_text`） |
| `web_session.updated` | `WebSession` 状态变更、浏览器握手锁定实际通道（含 `web_local -> web_relay` 回退）或有新浏览器待批准接入 | `web_session`（含已锁定的 `channel`）, 可选 `pending_peer`（`pending_peer_id`, `paired_guest_label`, `remote_hint`） |
| `runtime.warning` | 非致命运行告警（如广播受限、自动回退中继、无线能力降级、空间偏低） | `code`, `message`, `details` |
| `runtime.error` | 运行时级异常（如端口监听失败、中继不可达） | `error_code`, `recoverable`, `message`, `details` |

### 3.3 排序、进度合并与背压规则

1. **单调保序**：同一订阅通道内所有事件严格按 `seq` 递增交付；同一 `transfer_id` 的 `transfer.offer_received` 必早于 `transfer.state_changed`，且任何 `transfer.progress` 不得晚于终态事件（`transfer.completed` 或终态 `transfer.state_changed`）到达。
2. **高频进度合并（Coalescing）**：
   - `transfer.progress` 是可合并的瞬态进度快照，按 `transfer_id` 节流：默认每 150ms 至多派发一次，或在单个条目完成、进度增量达到 1% 时提前刷出；
   - 队列中若已存在同一 `transfer_id` 尚未被客户端消费的旧 `transfer.progress`，新进度直接原地替换旧进度，避免高频分块淹没客户端渲染线程。
3. **关键事件零静默丢失与快照重同步**：
   - 除 `transfer.progress` 外，所有状态迁移、适配器状态、配对与安全事件均为不可随意丢弃的关键事件；
   - 每个订阅连接配备有界事件队列；若客户端长期挂起导致关键事件队列溢满，运行时**禁止**静默丢弃中间状态增量后继续投递残缺事件，而必须清空积压并推送一条原子 `runtime.snapshot`（携带当前最新完整状态与 `snapshot_seq`），随后从 `snapshot_seq + 1` 继续推送，确保客户端状态绝不漂移。

---

## 4. 端到端对等传输线协议与统一入站决策

本节第 4.1 节与第 4.2 节定义 OmniDrop 协议（`omnidrop`）端到端传输线协议，运行在已建立的可靠双向流（`lan_direct`、`encrypted_relay`、`web_local` 或 `web_relay`）之上；握手完成后，所有后续协议帧均经会话级 AEAD 加密并携带严格递增帧序号（作为防重放与 Nonce 派生输入）。第三方协议适配器（`quick_share`、`airdrop`、`localsend`）的线层协议映射见 [adapters.md](./adapters.md)，但所有协议的入站要约必须统一执行第 4.2 节第 3 项的入站决策规则与第 6 节的统一文件系统安全基线。

### 4.1 OmniDrop 协议（`omnidrop`）交互时序

```mermaid
sequenceDiagram
    participant S as 发送端 (Sender)
    participant R as 接收端 (Receiver)

    Note over S,R: 阶段 1：握手与双向身份认证
    S->>R: HELLO (version, ephemeral_pk, identity_pk, nonce, sig)
    R-->>S: HELLO_ACK (version, ephemeral_pk, identity_pk, nonce, sig)
    Note over S,R: 校验 TrustRecord（冲突则立即中止）并经 HKDF 派生 AEAD 会话密钥

    Note over S,R: 阶段 2：加密清单要约
    S->>R: OFFER (transfer_id, total_bytes, items[], expires_at)
    Note over R: 校验路径沙箱、条目上限、剩余空间与 AutoAcceptPolicy

    alt 拒绝（用户拒绝 / 策略拒绝 / 校验不通过）
        R-->>S: OFFER_REJECT (transfer_id, error_code)
        Note over S,R: 状态迁移至 rejected 或 failed，关闭会话
    else 接受（自动接受或用户确认）
        R-->>S: OFFER_ACCEPT (transfer_id, max_chunk_bytes, max_in_flight_chunks)
        Note over S,R: 阶段 3：分块流式传输与逐项完整性校验
        loop 对每个 TransferItem
            S->>R: ITEM_START (transfer_id, item_id, size_bytes)
            loop 按序分块（受流控窗口约束）
                S->>R: DATA_CHUNK (item_id, chunk_index, offset, bytes)
            end
            S->>R: ITEM_COMPLETE (item_id, sha256, total_sent_bytes)
            Note over R: 核对字节数与 SHA-256（sha256），校验通过后按 ConflictPolicy 原子提交
            R-->>S: ITEM_ACK (item_id, status, error_code?)
        end

        Note over S,R: 阶段 4：幂等终结
        S->>R: TRANSFER_FINISH (transfer_id, manifest_digest)
        R-->>S: TRANSFER_FINISH_ACK (transfer_id)
        Note over S,R: 双方迁移至 completed
    end

    opt 传输途中任一方取消
        S-->>R: CANCEL (transfer_id, reason)
        Note over R: 立即中止读取并清理所有未提交临时文件，双方迁移至 cancelled
    end
```

### 4.2 各阶段帧定义与统一入站决策规则

1. **握手帧（`HELLO` / `HELLO_ACK`）**：
   - 协商共同支持的最高 `protocol_version`，不兼容时回复 `PROTOCOL_VERSION_UNSUPPORTED` 并关闭；
   - 交换临时 ECDH 公钥、身份公钥与随机数，用身份私钥对转录签名；
   - 任一方验证签名失败返回 `AUTH_HANDSHAKE_FAILED`；若对端 `device_id` 对应已钉扎公钥发生变更，立刻中止并触发 `TRUST_KEY_MISMATCH`；若对端已拉黑，直接关闭（`TRUST_PEER_BLOCKED`）。
2. **要约帧（`OFFER`）**：
   - 携带 `transfer_id`、`total_bytes`、`expires_at` 与完整 `items[]`；
   - 每个 `TransferItem` 声明：`item_id`、`kind`（`file | directory | text | link`）、`name`、`size_bytes`、`mime_type`、`is_clipboard_snapshot`，以及可选的预期 `sha256`；其中 `file` 与 `directory` 条目必须提供规范化 `relative_path`，`text` 与 `link` 条目不涉及文件系统路径（`relative_path` 置空）；发送端本机 `source_path` **严禁**写入线协议帧；
   - 无论入站要约来自 `omnidrop` 还是任意第三方协议适配器，接收端在触发用户确认或自动接收前，必须完成路径安全检查（见 6.2 节）、条目数/清单大小检查与磁盘空间检查，任一不通过立即拒绝要约。
3. **决策帧与跨协议统一入站授权门禁（`OFFER_ACCEPT` / `OFFER_REJECT`）**：
   - 若对应第三方协议适配器已停用（`enabled == false`），直接以 `ADAPTER_DISABLED_BY_USER` 拒绝；若对应适配器启用了 `require_pin == true`（且 `supports_pin_verification == true`），须先通过 PIN 校验（缺失或错误时分别返回 `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID`），通过后方进入下列 `AutoAcceptPolicy` 决策：
   - 接收端依 `AutoAcceptPolicy` 与 `protocol` 决策：
     - `never_receive`：全局拒绝所有非显式会话的对端入站要约（含 `omnidrop` 及全部第三方协议 `quick_share`、`airdrop`、`localsend`），立即拒绝并返回 `TRANSFER_REJECTED_BY_POLICY`；**例外优先级**：当要约来自宿主主动创建且已经 `web_session.approve_peer` 批准的 `omnidrop` `WebSession`（`mode` 为 `receive_from_web` 或 `bidirectional`）时，优先进入 `waiting_acceptance` 等待宿主显式调用 `transfer.accept`（绝不自动接收）；
     - `trusted_only`：
       - **仅当 `protocol == omnidrop`**、对端 `TrustLevel == trusted`、`key_mismatch == false`（且非 `web_guest`），同时未超出 `ReceiveSettings.max_auto_accept_bytes`（若已配置）时直接回复 `OFFER_ACCEPT` 并自动接收；
       - **所有第三方协议（`protocol != omnidrop`，即 `quick_share`、`airdrop`、`localsend`）入站要约严禁自动接收**：即使对端设备经去重后关联到已钉扎的 `trusted` `omnidrop` 设备，也必须一律路由至 `waiting_acceptance` 等待用户显式调用 `transfer.accept` 确认；
     - `always_ask`：全部协议入站要约一律进入 `waiting_acceptance` 等待用户调用 `transfer.accept` 或 `transfer.reject`；
   - 若超过 `expires_at` 仍未决策，双方迁移至 `expired`（`TIMEOUT_OFFER_EXPIRED`）；
   - `omnidrop` `OFFER_ACCEPT` 声明接收端流控参数：`max_chunk_bytes`（推荐默认 256 KiB，上限 4 MiB）与 `max_in_flight_chunks`，发送端必须遵守该背压上限。
4. **分块与逐项校验帧（`ITEM_START` / `DATA_CHUNK` / `ITEM_COMPLETE` / `ITEM_ACK`）**：
   - `directory` 项：在 `ITEM_START` 与 `ITEM_COMPLETE` 之间无 `DATA_CHUNK`，接收端校验规范化路径后在沙箱内安全创建目录并返回 `ITEM_ACK(ok)`；
   - `text` / `link` 项：载荷作为 UTF-8 字节流传输并计算 `sha256`，校验通过后写入 `TransferItem.inline_text` 并交付至事件流与传输记录（不强制写文件，由客户端决定展示或写入剪贴板）；
   - `file` 项：发送端按严格递增 `chunk_index` 与连续 `offset` 发送 `DATA_CHUNK`；接收端拒绝乱序或越界 `offset`（`PROTOCOL_MALFORMED_FRAME`），边写暂存文件边增量计算 SHA-256；
   - 收到 `ITEM_COMPLETE` 后，接收端核对累计写入字节数等于 `size_bytes` 且计算摘要等于 `sha256`（最后一个条目进入终验阶段时整体传输状态由 `transferring` 迁移至 `verifying`）：
     - 不一致：立即删除临时文件，回复 `ITEM_ACK(error=INTEGRITY_HASH_MISMATCH | INTEGRITY_SIZE_MISMATCH)`，整体传输进入 `failed`；
     - 一致：依据 `ConflictPolicy` 执行原子提交（`auto_rename` / `overwrite` / `skip`），写入 `final_path` 与 `conflict_resolution`，回复 `ITEM_ACK(ok | skipped)`。
5. **中途取消帧（`CANCEL`）**：
   - 任一方可在完成前任意时刻发送 `CANCEL`；
   - 接收端收到后立即停止写入并删除全部尚未提交的临时文件；此前已校验并原子提交完成的条目保持完整并在 `TransferItem` 中标记为已完成，不会静默删毁已交付给用户的文件；
   - 双方统一迁移至 `cancelled`。
6. **幂等终结帧（`TRANSFER_FINISH` / `TRANSFER_FINISH_ACK`）**：
   - 所有条目均收到成功/跳过 `ITEM_ACK` 后，发送端发出 `TRANSFER_FINISH(transfer_id, manifest_digest)`；
   - 接收端核对全部预期 `item_id` 均已收敛，回复 `TRANSFER_FINISH_ACK(transfer_id)` 并迁移至 `completed`；
   - **幂等性**：若因链路抖动导致对端重发已处理的 `ITEM_COMPLETE` 或 `TRANSFER_FINISH`，接收端必须按已记录的最终状态幂等回传相同的 `ACK`，不得重复执行冲突重命名或覆盖。

---

## 5. 统一错误码目录

所有控制 API、事件流、线协议与协议适配器共享以下规范错误码（`UPPER_SNAKE_CASE`）：

### 5.1 网络与连接（Network）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `NETWORK_UNREACHABLE` | 是 | 本地无可用网络接口或路由不可达 |
| `CONNECTION_REFUSED` | 是 | 目标端点拒绝连接或端口未监听 |
| `CONNECTION_RESET` | 是 | 传输过程中底层连接意外重置 |
| `PEER_OFFLINE` | 是 | 目标设备当前离线或不再在线（`offline_tolerant = false`） |
| `CHANNEL_UNAVAILABLE` | 否 | 请求指定的 `ChannelKind` 在当前环境不可用 |

### 5.2 设备发现（Discovery）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `DISCOVERY_UNAVAILABLE` | 是 | 局域网广播/组播或近场发现服务不可用（如系统网络栈受限） |
| `DISCOVERY_PERMISSION_DENIED` | 否 | 缺少操作系统局域网或近场发现权限，需用户授权 |
| `PEER_NOT_FOUND` | 否 | 未找到指定的 `device_id` 或目标地址无有效服务 |

### 5.3 零知识中继（Relay）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `RELAY_DISABLED_BY_POLICY` | 否 | 本地配置关闭了中继（`allow_encrypted_relay == false`），拒绝走中继 |
| `RELAY_UNREACHABLE` | 是 | 无法连接到配置的中继服务端点 |
| `RELAY_ROOM_NOT_FOUND` | 否 | 指定的 `rendezvous_token` 不存在或已销毁 |
| `RELAY_ROOM_FULL` | 否 | 中继房间已完成 1-to-1 配对，拒绝第三端接入 |
| `RELAY_ROOM_EXPIRED` | 否 | 中继房间在配对完成前已过期回收 |
| `RELAY_RATE_LIMITED` | 是 | 触发中继服务速率或并发公平配额限制 |
| `RELAY_PAYLOAD_LIMIT_EXCEEDED` | 否 | 本次传输总字节数超出中继服务允许上限 |

### 5.4 信任、配对与认证（Trust & Auth）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `TRUST_KEY_MISMATCH` | 否 | 已钉扎 `device_id` 的公钥与本地记录不匹配，强制阻断；错误 `details` 必须包含 `{ device_id, pinned_fingerprint, observed_fingerprint, observed_public_key, channel }` 供客户端确认重置时传入 `expected_public_key` |
| `TRUST_PEER_BLOCKED` | 否 | 对端处于 `blocked` 状态，拒绝交互 |
| `PAIRING_INVALID_PAYLOAD` | 否 | 二维码载荷或短码格式无效、损坏或缺少必要字段 |
| `PAIRING_CODE_EXPIRED` | 否 | 配对邀请或二维码已超过有效期 |
| `PAIRING_VERIFICATION_FAILED` | 否 | 短验证码比对失败或加密口令验证超过最大尝试次数 |
| `AUTH_HANDSHAKE_FAILED` | 否 | 握手签名校验或会话密钥派生失败 |
| `WEB_SESSION_TOKEN_INVALID` | 否 | 无客户端 Web 会话令牌无效、已被使用或已吊销 |
| `WEB_SESSION_NOT_APPROVED` | 否 | 浏览器接入请求被宿主拒绝或尚未批准 |
| `RATE_LIMITED` | 是 | 触发对端或本地抗滥用频率限制（如并发要约超限或 PIN 校验超限） |

### 5.5 用户与策略拒绝（Rejection）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `TRANSFER_REJECTED_BY_USER` | 否 | 接收方用户显式拒绝了本次传输要约 |
| `TRANSFER_REJECTED_BY_POLICY` | 否 | 被接收方策略拒绝（如 `AutoAcceptPolicy = never_receive` 或 `allow_web_sessions == false`） |
| `PAIRING_REJECTED_BY_USER` | 否 | 对端用户拒绝了配对请求 |

### 5.6 取消（Cancellation）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `TRANSFER_CANCELLED_LOCAL` | 否 | 本端主动取消了传输 |
| `TRANSFER_CANCELLED_REMOTE` | 否 | 对端主动取消了传输 |

### 5.7 存储与文件系统（Storage）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `STORAGE_PATH_NOT_WRITABLE` | 否 | 接收目录不存在、无写权限或处于只读介质 |
| `STORAGE_INSUFFICIENT_SPACE` | 否 | 目标磁盘剩余空间不足以容纳传输清单总大小 |
| `STORAGE_IO_ERROR` | 是 | 读写文件或原子提交过程中发生底层存储 I/O 错误 |
| `STORAGE_ITEM_NOT_FOUND` | 否 | 发送端指定的源文件或目录在读取前已被移动或删除 |
| `STORAGE_CONFLICT_SKIPPED` | 否 | 条目级非致命状态：按 `ConflictPolicy = skip` 跳过已存在的目标文件 |

### 5.8 路径安全与线协议（Path & Protocol）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `PATH_TRAVERSAL_REJECTED` | 否 | 入站条目的相对路径包含越界段（`..`）、绝对路径或非法根前缀 |
| `PATH_SYMLINK_REJECTED` | 否 | 检测到入站符号链接或目标路径经由符号链接逃逸接收目录 |
| `PATH_INVALID_NAME` | 否 | 文件或目录名包含空字符、控制字符或不可表示的非法名称 |
| `PROTOCOL_VERSION_UNSUPPORTED` | 否 | 双方无共同支持的协议版本 |
| `PROTOCOL_MALFORMED_FRAME` | 否 | 收到非法帧结构、乱序分块或无法解密/验签的损坏帧 |
| `MANIFEST_LIMIT_EXCEEDED` | 否 | 清单条目数或元数据总大小超过安全防滥用上限 |

### 5.9 完整性校验（Integrity）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `INTEGRITY_HASH_MISMATCH` | 是 | 条目接收完成后的 SHA-256 摘要与发送端声明不符 |
| `INTEGRITY_SIZE_MISMATCH` | 是 | 条目实际接收字节数与清单声明或结束帧不一致 |

### 5.10 超时（Timeout）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `TIMEOUT_HANDSHAKE` | 是 | 加密握手阶段超时未完成 |
| `TIMEOUT_OFFER_EXPIRED` | 否 | 传输要约在有效期内未获接收方确认 |
| `TIMEOUT_TRANSFER_IDLE` | 是 | 传输过程中链路长时间无有效数据或心跳 |
| `TIMEOUT_WEB_SESSION_EXPIRED` | 否 | 无客户端 `WebSession` 到达生存期限自动失效 |

### 5.11 状态与参数（State & Validation）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `INVALID_ARGUMENT` | 否 | 控制 API 参数缺失、格式错误或越界（如尝试停用 `omnidrop` 或未确认必需的 `verification_code_confirmed`） |
| `INVALID_STATE_TRANSITION` | 否 | 当前实体状态不允许执行所请求操作 |
| `TRANSFER_NOT_FOUND` | 否 | 指定的 `transfer_id` 不存在 |
| `WEB_SESSION_NOT_FOUND` | 否 | 指定的 `session_id` 不存在 |
| `STALE_OPERATION_REJECTED` | 否 | 携带的状态锚点（如 `pairing_id`、`pending_peer_id` 或预期指纹）已过期或失配 |
| `RUNTIME_INTERRUPTED` | 是 | 本地运行时异常退出或重启导致未终结的在途传输被恢复流程收敛为 `failed` |
| `INTERNAL_ERROR` | 否 | 未分类的本地运行时内部错误 |

### 5.12 协议适配器（Protocol Adapters）

| 错误码 | 可重试 | 说明 |
| --- | --- | --- |
| `ADAPTER_UNSUPPORTED_ON_HOST` | 否 | 当前宿主机操作系统或硬件平台不支持目标协议适配器（`AdapterStatus = unsupported`） |
| `ADAPTER_DISABLED_BY_USER` | 否 | 用户已停用目标协议适配器（`enabled == false` / `AdapterStatus = disabled`），拒绝经该协议发送或接收 |
| `ADAPTER_CAPABILITY_UNSUPPORTED` | 否 | 目标协议适配器不支持所请求的载荷类型、方向、操作或特性（如对第三方协议设备调用 `pairing.*` / `trust.*` / `web_session.create`、发送不支持的目录/文本/链接、超出 `max_single_item_bytes`，或在不支持 PIN 的适配器上启用 `require_pin`） |
| `ADAPTER_BLUETOOTH_REQUIRED` | 是 | 所选协议适配器（如近场无线直连协议）依赖蓝牙开启及系统授权，当前蓝牙未开启或权限缺失 |
| `ADAPTER_WIFI_DIRECT_UNAVAILABLE` | 是 | 宿主机当前无法建立点对点无线直连（Wi-Fi 关闭、网卡不支持或资源被系统占用） |
| `ADAPTER_PROTOCOL_INCOMPATIBLE` | 否 | 对端端点协议版本不兼容、握手载荷不符合目标 `ProtocolKind` 或未暴露对应协议端点 |
| `ADAPTER_PIN_REQUIRED` | 否 | 目标接收端启用了 PIN 保护（如 `localsend`），但发起请求未提供 `verification_pin` |
| `ADAPTER_PIN_INVALID` | 否 | 提供的 `verification_pin` 校验未通过或已被接收端拒绝 |

---

## 6. 安全与隔离基线

> **跨协议统一基线声明**：无论入站传输来自 OmniDrop 协议（`omnidrop`）还是任何第三方协议适配器（`quick_share`、`airdrop`、`localsend`），所有入站清单与文件写入都必须无例外地通过本节 6.2、6.3 与 6.5 节的完整安全校验与原子暂存落盘管线，严禁第三方协议适配器绕过运行时沙箱直接写盘。

### 6.1 端到端加密与密钥主权

- **全量加密**：OmniDrop 协议（`omnidrop`）握手完成后的所有控制元数据（清单、文件名、目录树、纯文本/剪贴板内容）与文件内容全部使用前向安全的会话级 AEAD 加密；每个加密方向使用独立密钥及严格单调递增的 64 位帧序号派生 Nonce，严禁重复使用。第三方协议适配器必须启用各自协议所要求的传输层或会话层加密（详见 [adapters.md](./adapters.md)），并受限于第 4.2 节的强制人工确认边界。
- **私钥与本地凭据隔离**：本地长期签名私钥、活跃会话密钥以及第三方协议适配器（如 `localsend`）的本地接收 PIN 凭据/校验哈希仅驻留于操作系统安全存储及运行时受保护内存中；严禁将原始私钥、会话密钥、明文 PIN 或 PIN 哈希出现在控制 API 返回值（`settings.get` / `settings.update` 与 `runtime.snapshot` 仅暴露只读 `pin_configured: Boolean`）、事件流载荷、日志文件、崩溃报告、中继请求或第三方协议适配器的线层数据中。

### 6.2 相对路径规范化与沙箱隔离（适用于全部协议适配器）

所有协议入站的 `TransferItem.relative_path`（含第三方协议提交的扁平文件名或子路径）必须通过以下严格管线校验，任一步失败均整批拒绝要约（不静默修复）：

1. **统一分隔符与编码检查**：仅允许合法 UTF-8，统一按 `/` 分段；拒绝包含反斜杠 `\` 伪装遍历、空字节 `\0` 或不可见控制字符（`U+0000`–`U+001F`）的路径（`PATH_INVALID_NAME`）。
2. **严禁绝对路径与越界段**：拒绝以 `/` 开头、包含驱动器前缀（如 `C:`）、UNC 前缀（`//`）或任意段为 `.` / `..` / 空段的路径（`PATH_TRAVERSAL_REJECTED`）。
3. **符号链接沙箱封闭（Symlink Confinement）**：
   - 运行时不接受任何协议传入的符号链接、硬链接或设备特殊文件条目；
   - 在创建中间目录及打开最终目标前，运行时必须逐级解析真实规范路径并验证其严格以规范化后的 `receive_directory_applied` 为前缀；若目录链中任何已存在组件是指向沙箱外部的符号链接，必须拒绝写入并返回 `PATH_SYMLINK_REJECTED`。

### 6.3 原子临时文件与冲突消解（适用于全部协议适配器）

- **原子暂存与提交**：
  - 全部协议接收中的文件数据均写入位于 `receive_directory_applied` 同一文件系统内的专用隐藏暂存目录（保证跨平台同卷原子重命名，且不会将半成品暴露在用户可见目标文件夹中）；
  - 仅在字节长度与协议所提供的完整性校验（`omnidrop` 强制 `size_bytes` + `sha256`；第三方协议至少核对 `size_bytes` 及各自协议的完整性校验）通过后，才将暂存文件原子移动至目标路径；
  - 传输取消、校验失败或运行时崩溃重启时，运行时自动扫描并清理孤立暂存文件。
- **`ConflictPolicy` 执行语义**：
  - `auto_rename`：目标路径已存在时，自动生成不冲突名称（在主文件名与扩展名间追加 ` (1)`、` (2)` 等递增序号），以排他方式原子提交（`conflict_resolution = renamed`），防止并发写入竞态覆盖；
  - `overwrite`：先将完整新内容校验于暂存文件，再以原子替换覆盖旧目标（`conflict_resolution = overwritten`），确保失败时旧文件不被截断损毁；
  - `skip`：若目标路径已存在，保留现有文件、丢弃暂存文件并标记该项为跳过（`conflict_resolution = skipped`、`STORAGE_CONFLICT_SKIPPED`），继续处理其余条目。

### 6.4 无客户端 Web 会话安全约束（仅 `omnidrop`）

- **短生命周期与一次性令牌**：`WebSession` 令牌采用高熵随机生成，具备严格 TTL（默认未配对 5 分钟、配对后空闲自动失效）；
- **单对端绑定与统一审批**：每个 `WebSession` 仅允许绑定 1 个 `web_guest` 端点，且统一要求浏览器完成加密握手并经宿主显式调用 `web_session.approve_peer` 批准后方可进入 `paired`；
- **关闭即吊销**：调用 `web_session.close` 或到期后，令牌立即作废，防止浏览历史、截图或二次扫码重新进入。

### 6.5 抗滥用与防 DoS 限制（适用于全部协议适配器）

- **要约速率与并发上限**：针对单个未信任 `device_id`、`protocol_peer_id` 或来源地址，默认最多允许 1 个同时处于 `waiting_acceptance` 的待确认要约，并在滑动窗口内限制重复要约频率与 PIN 错误尝试次数，超限直接返回 `RATE_LIMITED`；
- **清单体量与磁盘空间预检**：限制单次入站要约的最大条目数（如默认 10,000 项）与清单元数据总大小（如默认 4 MiB），防止恶意构造海量目录树耗尽内存（超限返回 `MANIFEST_LIMIT_EXCEEDED`），并在放行前校验目标卷剩余空间（不足返回 `STORAGE_INSUFFICIENT_SPACE`）；
- **拉黑前置拦截**：对 `TrustLevel == blocked` 的 `omnidrop` 设备在握手阶段即刻拒绝，不分配接收缓冲区，不写入传输历史，也不触发客户端通知；
- **第三方强制人工确认边界**：所有 `protocol != omnidrop` 入站要约绝不自动接收、绝不写入或升级 `TrustRecord`；
- **全阶段超时守卫**：握手、要约确认、活跃数据流及中继房间均配置硬性超时，避免半开连接长期占满资源。

---

## 7. 设计取舍（Why Not）

- **为什么不支持跨会话断点续传？**  
  跨会话断点续传需要长期持久化未完成文件碎片、分块位图以及跨重连的状态恢复令牌，会显著增加本地垃圾回收复杂度与安全面。OmniDrop 面向即时投递场景，单次会话内提供背压流控与逐项校验，中断后整项重传最简洁可靠。
- **为什么合并 `transfer.progress` 而不逐块推送事件？**  
  高速局域网传输每秒可达数千个数据块，逐块推送事件会压垮客户端主线程与界面刷新。按 `transfer_id` 合并节流进度，同时保证状态迁移与安全事件零丢失，兼顾流畅度与一致性。
- **为什么同时提供 `adapter.set_enabled` 与 `settings.update(protocol_configs)` 而不再拆独立配置写接口？**  
  启停协议适配器是设置页最高频且带有即时启停监听副作用的操作，独立 `adapter.set_enabled` 可直接返回最新 `ProtocolAdapterState`；其余细项配置（如 `require_pin`）统一收敛在 `settings.update` 中持久化，避免控制 API 膨胀成重复的 CRUD 集合。
- **为什么第三方协议适配器也必须经由统一路径沙箱与原子暂存管线落盘？**  
  公共局域网或近场环境中任何兼容第三方协议的恶意发送方都可能伪造越界文件名或制造半成品垃圾文件。强制全部适配器复用同一路径校验、符号链接封闭、空间预检与原子暂存提交管线，可确保引入多协议互操作不会扩大本地文件系统攻击面。
- **为什么对恶意相对路径直接整批拒绝而非静默清洗 `..`？**  
  静默剥离越界路径段会掩盖发送端异常或篡改行为，并可能导致文件落盘到用户未预期的扁平位置。直接返回 `PATH_TRAVERSAL_REJECTED` 并中止要约符合防御性安全原则。

---

## 8. 待决问题（Open Questions）

- 内联 `text` / `link`（剪贴板快照）单次传输的最大允许字节阈值（如 1 MiB 或 4 MiB），待结合移动端剪贴板与内存约束进一步确认统一上限。
- 局域网广播或近场无线发现被操作系统权限拒绝（`DISCOVERY_PERMISSION_DENIED` / `ADAPTER_BLUETOOTH_REQUIRED`）时，是否由运行时提供更细粒度的系统权限诊断字段还是通过 `ProtocolAdapterState.status_reason_code` 与 `runtime.warning` 统一驱动客户端引导，待客户端交互规范联动定稿。
