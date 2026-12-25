# DazzDrop 核心领域模型与生命周期

> 状态：Draft v0.1

本文档定义 DazzDrop 的系统拓扑、本地持久化与重启恢复语义、规范枚举与领域实体模型、`Transfer` 与 `WebSession` 状态机，以及核心设计取舍。多协议适配器生命周期与能力矩阵见 [adapters.md](adapters.md)，通道能力与发现握手见 [transport.md](transport.md)，本地控制接口、事件流、线协议与错误码目录见 [protocol.md](protocol.md)。

## 1. 系统拓扑

DazzDrop 采用**本地运行时引擎（内建多协议适配器层）+ 多形态客户端表面 + 无状态零知识实时中继**的三段式拓扑：

```mermaid
flowchart LR
    subgraph LocalDevice["本机设备"]
        Client["客户端表面：桌面 / 移动 / 分享扩展 / CLI"]
        Runtime["单实例本地运行时引擎（runtime.lock）：身份 · 信任 · 协议适配器 · 状态机 · 暂存区 · 本地 IPC 端点"]
        SecureStore["系统安全凭据库：私钥材料"]
        LocalStore["本地持久化存储：信任 · 配置 · 历史 · 纪元"]
        Client <-->|"本地 IPC / 控制接口与事件流"| Runtime
        Runtime --> SecureStore
        Runtime <--> LocalStore
    end

    subgraph LocalPeer["同局域网与近场对端"]
        PeerApp["对端 DazzDrop 运行时"]
        ThirdPartyPeer["第三方互通对端：Quick Share / AirDrop / LocalSend"]
        LanBrowser["局域网浏览器访客"]
    end

    subgraph Remote["跨网环境（仅 dazzdrop）"]
        Relay["无状态零知识实时中继：dazzdrop.dazzlabs.io"]
        RemoteApp["跨网 DazzDrop 运行时"]
        RemoteBrowser["跨网浏览器访客"]
    end

    Runtime <-->|"lan_direct"| PeerApp
    Runtime <-->|"lan_direct / proximity_direct"| ThirdPartyPeer
    Runtime <-->|"web_local"| LanBrowser
    Runtime <-->|"encrypted_relay / web_relay"| Relay
    Relay <-->|"encrypted_relay"| RemoteApp
    Relay <-->|"web_relay"| RemoteBrowser
```

### 角色与职责边界

- **本地运行时引擎（Local Runtime Engine）**：本机每个操作系统用户配置文件下唯一的领域状态权威，由独占运行锁（`runtime.lock`）保护并对外暴露严格本机的 IPC 控制端点。负责管理 `LocalIdentity`、驱动各可插拔协议适配器（`dazzdrop`、`quick_share`、`airdrop`、`localsend`）并动态汇报 `ProtocolAdapterState`、聚合维护多协议在线 `Device` / `DeviceEndpoint` 视图、执行 `TrustRecord` 与 `ReceiveSettings` 校验、驱动 `Transfer` 与 `WebSession` 状态机、操作接收暂存区并校验载荷完整性、管理附着客户端会话并向订阅客户端提供控制接口与有序事件流，以及在需要时托管局域网临时网页入口（`web_local`）。
- **客户端表面（Desktop / Mobile / Share Extension / CLI）**：无独立业务状态机的表现与交互层，通过订阅运行时事件流渲染状态，并将用户操作转发为控制命令。同一宿主机上的桌面端、无头守护进程与命令行客户端通过单实例运行锁与本地 IPC 附着共享同一本地身份、协议适配器与持久化配置边界；移动端主应用与系统分享扩展同样共享同一本地身份与持久化配置边界。
- **第三方互通对端（Quick Share / AirDrop / LocalSend）**：在局域网或近场无线范围内通过对应协议适配器互通的外部设备，统一映射为受限 `Device` / `Transfer` 模型，强制人工确认且不参与长期 `TrustRecord` 或跨网中继。
- **免安装浏览器访客（Web Guest）**：不安装本地运行时的临时对端，仅通过 DazzDrop 协议（`dazzdrop`）的 `WebSession` 颁发的一次性入口与会话密钥接入，经由 `web_local` 或 `web_relay` 在受限会话周期内完成收发。
- **无状态零知识实时中继（Stateless Zero-Knowledge Relay）**：托管于 `dazzdrop.dazzlabs.io` 的纯内存密文桥接服务，按临时会话路由标识配对两端连接并实时转发 `dazzdrop` 端到端密文流。中继不持有解密密钥、不落盘任何载荷或传输记录、不维护用户账号体系。

### 1.1 单实例本地运行时与多客户端共享模型

当桌面端、无头守护模式与命令行客户端（CLI）在同一宿主机上并发运行时，必须遵守以下单实例托管与本地 IPC 共享规则，防止端口监听竞争、无线硬件冲突与误触发崩溃恢复：

1. **单实例运行锁（`runtime.lock`）与宿主角色（`RuntimeOwnerKind`）**：
   - 每个操作系统用户配置文件下最多允许 1 个活跃本地运行时实例持有独占操作系统运行锁（`runtime.lock`），并在用户私有运行时目录下暴露受限的本机 IPC 控制端点与元数据（`RuntimeInstanceInfo`）。
   - 三类宿主所有权角色：
     - `desktop`：桌面端正常启动且当前无活跃运行时，获取 `runtime.lock` 托管主运行时并开放本地 IPC 端点，同时以 `ClientKind = desktop` 注册自身会话。
     - `daemon`：无头守护进程（`dazzdrop daemon`）持久化持有 `runtime.lock` 并开放本地 IPC 端点；若桌面端在 `daemon` 运行期间启动，桌面端不抢占运行锁，而是直接作为附着客户端接入（`ClientKind = desktop`），且关闭或退出桌面端仅调用 `runtime.detach` 断开自身会话，**不会**停止 `daemon`。
     - `cli_ephemeral`：当本机无活跃主运行时，命令行客户端在执行命令期间尝试获取 `runtime.lock` 进入**独立模式（Standalone Mode）**，并同样公布实例元数据与本地 IPC 端点；命令执行完毕后有序释放锁并退出。若桌面端恰好在此短暂窗口内启动，探测到 `owner_kind == cli_ephemeral` 后可先附着观测或短暂等待交接，待临时实例释放锁后平滑接管为 `desktop` 宿主，严禁强行并行起第二个运行时。
   - 命令行客户端每次启动**始终优先探测**活跃本地 IPC 端点：存在存活宿主（`desktop`、`daemon` 或其他活跃运行时）时直接进入**附着模式（Attach Mode）**；无活跃端点时才尝试获取 `runtime.lock` 进入独立模式（`cli_ephemeral`），若瞬时竞争锁失败且对端尚未就绪，返回 `RUNTIME_LOCK_BUSY`。
2. **多客户端会话附着与入站要约决策仲裁**：
   - 附着客户端通过 `runtime.attach(client_kind, claims_incoming_ui)` 注册会话并获取 `client_session_id` 与 `RuntimeInstanceInfo`，退出时调用 `runtime.detach(client_session_id)`（本地 IPC 连接意外断开时，运行时自动注销其订阅并回收 `client_session_id`）。
   - `claims_incoming_ui` 声明该会话是否承接入站要约的人工确认提示：
     - 桌面端以 `client_kind = desktop, claims_incoming_ui = true` 注册；
     - 仅显式接收命令（`dazzdrop receive`）以及未传 `--detach` 的前台入站网页会话命令（`dazzdrop web create`，`mode` 为 `receive_from_web | bidirectional`）在其活动期间以 `client_kind = cli, claims_incoming_ui = true` 注册；
     - 其余所有常规 CLI 命令（如 `device list`、`transfer send`、`status`、`web create --detach`、`web create --mode send_to_web` 等）一律以 `client_kind = cli, claims_incoming_ui = false` 注册，使日常入站要约仍由桌面端统一承接提示，避免干扰命令行工作流。
   - **乐观单赢家锁定（Optimistic Single-Winner Locking）**：当多个 `claims_incoming_ui == true` 的附着客户端同时观察到同一条 `waiting_acceptance` 入站要约时，运行时对 `transfer.accept` 与 `transfer.reject` 实行原子单赢家仲裁——首个校验通过的有效调用胜出并广播 `transfer.state_changed`，驱动其余客户端静默关闭对应提示；任何并发落败的调用返回 `STALE_OPERATION_REJECTED`，绝不产生重复落盘或误导性错误。
3. **附着客户端断开与后台托管传输（`detach_on_disconnect`）**：
   - 客户端断开本地 IPC 连接（异常断连或显式调用 `runtime.detach`）时，运行时自动注销其事件流订阅并释放 `client_session_id`。
   - 发起传输（`transfer.create_draft` / `transfer.submit_draft` / `transfer.create_and_send`）或创建网页会话（`web_session.create`）时可通过 `detach_on_disconnect` 声明断连语义（默认 `false`）：
     - 设为 `true`（如 CLI `--detach`）时**仅允许**在持久宿主（`owner_kind` 为 `desktop | daemon`）下使用；若当前宿主为 `cli_ephemeral`，运行时直接拒绝并返回 `RUNTIME_DETACH_UNSUPPORTED`。提交成功后，发起端断开或退出不会中断对应的已提交在途 `Transfer` 或活动 `WebSession`（包括通过 `preset_transfer_id` 绑定至该已分离 `WebSession` 的预置 `draft`），主运行时继续托管执行并实时同步给桌面端等所有附着客户端。
     - 设为 `false`（默认前台绑定）时，前台 CLI 收到中断信号（如 `Ctrl+C`）显式调用 `transfer.cancel` 或 `web_session.close`；无论客户端正常调用 `runtime.detach` 还是因进程崩溃导致本地 IPC 异常断开，运行时均自动将归属该 `client_session_id` 且 `detach_on_disconnect == false` 的**全部**非终态 `Transfer`（包含未提交 `draft` 以及处于 `offering | waiting_acceptance | transferring | verifying` 的在途传输）取消为 `cancelled`（`TRANSFER_CANCELLED_LOCAL`），清理全部未提交暂存文件（保留已原子提交条目），并将归属该会话且未分离的活动 `WebSession` 关闭为 `closed`。
     - **孤立草稿清理不变量**：任何尚未提交且未通过 `preset_transfer_id` 绑定到已分离 `WebSession`（`detach_on_disconnect == true`）的 `draft`，在其归属客户端会话断开或 `runtime.detach` 时一律自动取消清理，防止产生无人管理的孤立草稿。
4. **宿主关闭排空语义（Host Shutdown Drain）**：
   - 桌面端关闭主窗口默认保持托盘/菜单栏后台常驻，不触发宿主关闭；附着于 `daemon` 或 `cli_ephemeral` 的桌面端退出时仅调用 `runtime.detach` 断开自身会话，不触发宿主排空。
   - 当以下任一主运行时宿主终止时，主运行时必须进入排空阶段（draining）：(a) 处于托管角色的桌面端显式退出（`owner_kind == desktop`）；(b) 无头守护进程收到合法的 `runtime.shutdown` 控制调用或显式停机信号（`owner_kind == daemon`）；(c) 独立临时模式的命令行宿主完成其所属命令准备退出（`owner_kind == cli_ephemeral`）。
   - 排空阶段按以下确定性顺序执行：
     1. 首先向所有活跃事件订阅者广播一条 `runtime.error` 事件（`error_code = RUNTIME_OWNER_SHUTTING_DOWN`、`recoverable = true`），通知附着客户端（含等待接管 `cli_ephemeral` 的桌面端）立即感知宿主正在交接/退出；
     2. 拒绝所有新的写入型控制命令与 `runtime.attach` 请求并返回 `RUNTIME_OWNER_SHUTTING_DOWN`；
     3. 将所有仍在途的非终态 `Transfer` 有序取消为 `cancelled`（`TRANSFER_CANCELLED_LOCAL`），清理全部未提交暂存文件（保留已原子提交条目），并将全部活动 `WebSession` 关闭为 `closed`；
     4. 断开全部附着客户端连接、刷盘持久化状态并释放 `runtime.lock`。

## 2. 本地持久化与重启恢复语义

### 2.1 存储分层与安全边界

| 数据分类 | 存储位置 | 生命周期 | 约束与安全要求 |
| --- | --- | --- | --- |
| 长期私钥材料与本地接收 PIN 凭据 | 系统安全凭据库 | 跨重启持久 | 长期私钥仅通过 `private_key_ref` 间接引用；支持接收端 PIN 保护的适配器（如 `localsend`）其本地接收 PIN 密钥/加盐哈希同样隔离存放于安全凭据库中，外部仅暴露只读布尔标记 `ProtocolAdapterConfig.pin_configured`。严禁明文或哈希写入普通元数据存储、日志、导出文件、控制接口响应或事件载荷。 |
| 身份元数据、信任表、接收配置、传输历史与重启纪元 | 本地持久化存储 | 跨重启持久 | 仅保留 `dazzdrop` 长期设备 `TrustRecord`（不含 `web_guest` 与第三方协议对端）；`ReceiveSettings` 持久化各协议 `protocol_configs`（不含原始接收 PIN 凭据）；历史记录受 `ReceiveSettings.keep_history_limit` 约束，淘汰旧记录时**不得删除**用户已落盘文件。 |
| 适配器实时状态、在线设备缓存、实时进度、短核验码、附着客户端会话与活动 `WebSession` | 运行时内存 | 易失（重启清零） | 进程退出或崩溃后全部丢弃；重启时重新探测各协议 `ProtocolAdapterState` 并重新聚合 `Device` / `DeviceEndpoint`；活动传输在 `waiting_acceptance` 期间的内存短核验码 `Transfer.verification_code` 与既有 `WebSession` 的临时链接、短码及一次性会话密钥立即失效。 |
| 单实例运行锁（`runtime.lock`）、本机 IPC 端点元数据与每纪元 IPC 认证令牌 | 操作系统用户私有运行时目录与内存 | 单次运行纪元内有效（退出清理） | 严格限定于当前操作系统用户可读写权限，严禁全局可读（world-readable）或暴露至网络接口；认证令牌每次启动随 `epoch` 重新高熵随机生成，严禁写入日志或崩溃报告。 |
| 未提交接收载荷 | 与 `receive_directory` 同卷的专用隐藏暂存区 | 传输期间临时存在 | 按 `transfer_id` 隔离存放，保证同卷原子重命名且不提前暴露于用户可见目标目录；仅在完整性校验通过后原子提交至目标目录。 |

### 2.2 重启纪元与事件游标安全

- 本地运行时每次启动时必须刷新 `LocalIdentity.runtime_epoch`（全局唯一启动纪元标识）。
- 控制面事件流中的每条事件携带 `(epoch, seq)` 组合游标（其中 `epoch` 等于当前 `LocalIdentity.runtime_epoch`，`seq` 在单次启动纪元内从 `1` 开始严格单调递增）。客户端重连或恢复订阅时若发现 `epoch` 变化，必须丢弃旧游标并接收 `runtime.snapshot` 全量快照后再续接增量事件流，避免漏感知崩溃恢复产生的状态迁移。

### 2.3 崩溃与重启恢复规则

> **崩溃恢复锁不变量（Crash Recovery Lock Invariant）**：启动崩溃恢复（下述在途传输 `RUNTIME_INTERRUPTED` 收敛、未提交暂存区垃圾回收与遗留 `WebSession` 作废）**仅且只能**在进程验证当前无存活锁持有者并**新获取独占 `runtime.lock` 之后**，由该主运行时进程同步执行。任何以附着模式（Attach Mode）经本地 IPC 接入的客户端**严禁**直接访问持久化文件、扫描暂存目录或执行崩溃恢复，彻底防止多客户端并发启动时误将宿主正在执行的在途传输标记为中断或误删活跃暂存文件。

新任主运行时在成功持有独占 `runtime.lock` 并完成存储加载后、对外开放发现、本地 IPC 服务与新传输前，必须同步执行以下恢复步骤：

1. **在途传输收敛（In-Flight Transfers）**：扫描持久化存储中所有处于非终态（`draft`、`offering`、`waiting_acceptance`、`transferring`、`verifying`）的 `Transfer` 记录：
   - 统一迁移至 `failed`，写入规范错误码 `RUNTIME_INTERRUPTED`（见 [protocol.md](protocol.md)）与 `finished_at` 时间戳；
   - 保留 `Transfer` 与 `TransferItem` 历史记录，便于用户回溯与发起新的重试传输（重试必须创建新的 `transfer_id`）；
   - 对于在崩溃前已经通过校验并完成原子提交（`final_path` 已落盘）的单条 `TransferItem`，保留该已提交文件不回滚；对尚未原子提交的条目清除其临时状态。
2. **暂存区垃圾回收（Staging Cleanup）**：删除上述中断 `Transfer` 关联的全部未提交临时文件与暂存子目录，同时清理无对应活跃记录的孤立陈旧暂存文件，保证磁盘空间不泄漏且不遗留半成品文件。
3. **网页会话作废（WebSession Invalidation）**：所有内存 `WebSession` 随进程终止而失效；若持久化审计日志留有未闭合会话摘要，统一标记为 `expired` 并写入 `closed_at`。外部浏览器继续请求旧临时地址或旧中继令牌时一律按 `WEB_SESSION_TOKEN_INVALID` 拒绝。
4. **外部文件系统变更处理**：
   - 发送端在读取源文件/目录期间若检测到文件被外部删除、不可读或长度与邀约清单不一致，立即终止传输并迁移至 `failed`（`STORAGE_ITEM_NOT_FOUND` 或 `STORAGE_IO_ERROR`）。
   - 接收端在开始写入前若检测到 `receive_directory_applied` 已被外部删除、变为只读或不再满足路径安全约束，立即拒绝落盘并迁移至 `failed`（`STORAGE_PATH_NOT_WRITABLE`），禁止静默写入其他目录。

## 3. 规范枚举

所有子规格（传输层、协议层与各客户端表面）必须使用以下完全一致的枚举标识符：

| 枚举名 | 规范取值 | 语义说明 |
| --- | --- | --- |
| `RuntimeOwnerKind` | `desktop \| daemon \| cli_ephemeral` | 单实例本地运行时持有独占 `runtime.lock` 的宿主所有权角色：桌面端常驻托管、无头守护进程持久化托管、或命令行独立临时托管。 |
| `ClientKind` | `desktop \| mobile \| cli` | 经本地控制面或本地 IPC 附着至运行时的客户端形态类别。 |
| `ProtocolKind` | `dazzdrop \| quick_share \| airdrop \| localsend` | 传输协议类别：`dazzdrop` 为 DazzDrop 协议（核心内建协议，不可禁用），其余三项为可插拔第三方互通协议适配器。 |
| `AdapterStatus` | `available \| degraded \| unsupported \| disabled` | 协议适配器实时运行状态：正常可用、受限降级、宿主机不支持或被用户禁用。 |
| `AdapterDirectionSupport` | `send_and_receive \| send_only \| receive_only \| none` | 协议适配器在当前宿主机硬件与权限条件下实际支持的传输方向。 |
| `DeviceKind` | `desktop \| mobile \| web_guest` | 设备形态：`web_guest` 仅表示免安装浏览器临时访客。 |
| `TrustLevel` | `untrusted \| trusted \| blocked` | 对端信任级别（严格适用于 `dazzdrop` 身份）：`untrusted` 为默认未知设备，`trusted` 为已完成核验的长期信任设备，`blocked` 为显式屏蔽设备。 |
| `AutoAcceptPolicy` | `always_ask \| trusted_only \| never_receive` | 接收授权策略：每次询问、仅自动接收受信 `dazzdrop` 设备、或拒收全部非主动邀请入站邀约。 |
| `TransferDirection` | `outgoing \| incoming` | 传输方向：本机发出或本机接收。 |
| `TransferState` | `draft \| offering \| waiting_acceptance \| transferring \| verifying \| completed \| rejected \| cancelled \| failed \| expired` | 传输会话生命周期状态；后 5 项为不可逆终态。 |
| `ItemKind` | `file \| directory \| text \| link` | 传输条目载荷类型。 |
| `ChannelKind` | `lan_direct \| proximity_direct \| encrypted_relay \| web_local \| web_relay` | 承载本次传输或网页会话的通道类型；其中 `proximity_direct` 表示近场点对点无线直连链路（如 BLE 发现 + Wi-Fi Direct / 近场对等无线直连，用于 Quick Share 与 AirDrop 等互通适配器）。 |
| `ConflictPolicy` | `auto_rename \| overwrite \| skip` | 接收端目标路径存在同名文件时的处理策略。 |
| `WebSessionMode` | `receive_from_web \| send_to_web \| bidirectional` | 网页会话允许的数据流向模式。 |
| `WebSessionState` | `active \| paired \| closed \| expired` | 网页会话生命周期状态；后 2 项为不可逆终态。 |

## 4. 核心领域实体模型

### 4.1 实体关系图

```mermaid
erDiagram
    RuntimeInstanceInfo ||--|| LocalIdentity : "hosts_with"
    LocalIdentity ||--|| ReceiveSettings : "configures"
    LocalIdentity ||--o{ ProtocolAdapterState : "exposes"
    ProtocolAdapterState ||--|| ProtocolAdapterCapabilities : "declares"
    ReceiveSettings ||--o{ ProtocolAdapterConfig : "persists"
    LocalIdentity ||--o{ TrustRecord : "maintains_dazzdrop_trust"
    TrustRecord |o--o| Device : "pins_dazzdrop_key_for"
    Device ||--o{ DeviceEndpoint : "reachable_via"
    Device |o--o{ Transfer : "counterparty_of"
    Transfer ||--o{ TransferItem : "contains"
    WebSession |o--o{ Transfer : "originates"
    WebSession |o--o| Device : "pairs_guest"
```

关系基数说明：
- 每个活跃的单实例本地运行时进程（持有独占 `runtime.lock`）暴露 1 份内存易失的 `RuntimeInstanceInfo`（随启动纪元刷新），恰好持有 1 份 `LocalIdentity` 与 1 份 `ReceiveSettings`，并为每种 `ProtocolKind` 暴露 1 条 `ProtocolAdapterState`（内含 1 份 `ProtocolAdapterCapabilities`）及对应的持久化 `ProtocolAdapterConfig`。
- 每台在线发现的 `Device` 聚合 1 至多个 `DeviceEndpoint`（按确定性关联信号合并，严禁仅按名称合并；详见 [adapters.md](adapters.md)）。
- `TrustRecord` 严格限定于 `protocol == dazzdrop` 的对端身份并按 `device_id` 关联；未曾配对或屏蔽的 `dazzdrop` 设备、以及全部纯第三方协议发现的设备均无对应 `TrustRecord`（`trust_level` 恒为 `untrusted`），离线的历史信任 `dazzdrop` 设备可仅存在于 `TrustRecord` 中。
- `Transfer` 在 `draft` 阶段可尚未选定 `peer_device_id` 且条目集合可逐步添加（故与 `Device`、`TransferItem` 均为 `0..*` 基数），但进入 `offering` 前必须满足至少包含 1 个 `TransferItem`、具备有效目标对端或关联 `WebSession`，并通过目标协议适配器的状态与能力预检。
- `WebSession` 仅适用于 `protocol == dazzdrop`；一旦配对成功即唯一绑定 1 个 `DeviceKind == web_guest` 的临时 `Device`，并可在有效期内发起或接收 0 至多个 `Transfer`。

### 4.2 实体字段定义

#### `RuntimeInstanceInfo`（单实例本地运行时信息，内存易失单例）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `epoch` | String | 是 | 当前运行时的全局唯一启动纪元标识，与 `LocalIdentity.runtime_epoch` 及事件信封 `epoch` 保持一致。 |
| `owner_kind` | `RuntimeOwnerKind` | 是 | 当前持有独占 `runtime.lock` 的宿主角色：`desktop \| daemon \| cli_ephemeral`。 |
| `pid` | Integer | 是 | 当前主运行时宿主进程的操作系统进程号，用于活性校验与诊断。 |
| `started_at` | Timestamp | 是 | 本次运行时实例的启动时间戳。 |
| `attached_clients` | Integer | 是 | 当前经 `runtime.attach` 注册且处于活跃状态的客户端会话总数（含托管主宿主自身会话，如桌面端）。 |
| `ipc_endpoint` | String | 是 | 当前实例开放的本机独占 IPC 控制端点地址（严格限定本机访问，严禁绑定网络地址）。 |

#### `LocalIdentity`（本机设备身份，单例）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `device_id` | String | 是 | 本机全局唯一稳定标识，首次初始化生成并持久化。 |
| `display_name` | String | 是 | 本机对外展示名称，用户可编辑；存储前须去除控制字符并限制合理长度。 |
| `device_kind` | `DeviceKind` | 是 | 仅允许 `desktop` 或 `mobile`。 |
| `public_key` | String | 是 | 本机长期非对称身份公钥（规范编码）。 |
| `key_fingerprint` | String | 是 | 由 `public_key` 派生的可读密钥指纹，用于人工或扫码核验。 |
| `private_key_ref` | String | 是 | 系统安全凭据库中的私钥引用标识；仅运行时内部使用，严禁通过任何外部接口或事件暴露原始私钥。 |
| `runtime_epoch` | String | 是 | 进程启动纪元唯一标识，每次重启刷新，在事件信封中以 `epoch` 字段下发。 |
| `created_at` | Timestamp | 是 | 身份首次创建时间。 |
| `updated_at` | Timestamp | 是 | 名称或元数据最近更新时间。 |

#### `ProtocolAdapterCapabilities`（协议适配器只读能力声明）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `supports_files` | Boolean | 是 | 是否支持 `ItemKind == file` 传输。 |
| `supports_directories` | Boolean | 是 | 是否原生支持 `ItemKind == directory` 目录树传输。 |
| `supports_text` | Boolean | 是 | 是否支持 `ItemKind == text` 纯文本与剪贴板快照传输。 |
| `supports_links` | Boolean | 是 | 是否支持 `ItemKind == link` 链接传输。 |
| `supports_relay` | Boolean | 是 | 是否支持跨网 `encrypted_relay`；仅 `dazzdrop` 为 `true`。 |
| `supports_web_session` | Boolean | 是 | 是否支持免安装浏览器 `WebSession`；仅 `dazzdrop` 为 `true`。 |
| `supports_trust_pinning` | Boolean | 是 | 是否支持长期公钥钉扎与持久化 `TrustRecord`；仅 `dazzdrop` 为 `true`。 |
| `supports_auto_accept` | Boolean | 是 | 是否支持 `AutoAcceptPolicy == trusted_only` 自动接收；仅 `dazzdrop` 为 `true`。 |
| `supports_pin_verification` | Boolean | 是 | 是否支持接收端预设 PIN 校验（如 `localsend`）。 |
| `supports_cancel` | Boolean | 是 | 是否支持传输完成前主动取消与清理。 |
| `max_single_item_bytes` | Integer | 否 | 可选协议层单条目最大字节上限；为空表示协议本身无硬性单条目上限。 |

#### `ProtocolAdapterState`（协议适配器运行时状态，内存易失）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `protocol` | `ProtocolKind` | 是 | 适配器对应的协议标识。 |
| `enabled` | Boolean | 是 | 是否已启用（`dazzdrop` 恒为 `true`）。 |
| `status` | `AdapterStatus` | 是 | 当前宿主机自适应状态：`available \| degraded \| unsupported \| disabled`。 |
| `direction_support` | `AdapterDirectionSupport` | 是 | 当前支持的传输方向：`send_and_receive \| send_only \| receive_only \| none`。 |
| `status_reason_code` | String | 否 | `status != available` 时的规范原因码（如 `ADAPTER_UNSUPPORTED_ON_HOST`、`ADAPTER_DISABLED_BY_USER`、`ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`）。 |
| `capabilities` | `ProtocolAdapterCapabilities` | 是 | 该协议适配器当前生效的能力声明（详细矩阵见 [adapters.md](adapters.md)）。 |

#### `ProtocolAdapterConfig`（协议适配器持久化配置）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `protocol` | `ProtocolKind` | 是 | 主键（在 `ReceiveSettings.protocol_configs` 内唯一）。 |
| `enabled` | Boolean | 是 | 是否启用该协议适配器；`dazzdrop` 恒为 `true` 不可禁用。 |
| `require_pin` | Boolean | 是 | 默认 `false`；仅当对应适配器 `capabilities.supports_pin_verification == true` 时生效（如 `localsend`）。启用 `require_pin = true` 时必须满足 `pin_configured == true` 或在同次 `settings.update` 中传入非空只写参数 `pin`（否则返回 `INVALID_ARGUMENT`）。 |
| `pin_configured` | Boolean | 是 | 只读派生字段，默认 `false`；表示本机安全凭据库中是否已配置该协议的接收 PIN。原始 PIN 与哈希永不通过任何控制接口或事件载荷返回；对 `supports_pin_verification == false` 的协议恒为 `false`。 |

#### `DeviceEndpoint`（对端单协议发现端点）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `protocol` | `ProtocolKind` | 是 | 该端点所属协议。 |
| `protocol_peer_id` | String | 是 | 该协议命名空间下的对端标识（`dazzdrop` 对应其 `device_id`，第三方协议对应其协议内端点/证书标识）。 |
| `available_channels` | List\<`ChannelKind`\> | 是 | 该协议端点当前探测可达的通道列表，按偏好顺序排列。 |
| `address_hint` | String | 否 | 可选局域网地址/端口或近场链路提示。 |
| `verification_hint` | String | 否 | 可选对端核验提示（如 `dazzdrop` 截断公钥指纹、`localsend` TLS 证书指纹等）。 |
| `last_seen_at` | Timestamp | 是 | 该协议端点最近一次发现心跳或成功通信时间。 |

#### `Device`（对端设备多协议聚合在线视图）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `device_id` | String | 是 | 对端唯一设备标识；包含 `dazzdrop` 端点时为其长期 `dazzdrop` `device_id`；仅第三方协议发现时为运行时基于确定性端点归因生成的稳定会话标识；对 `web_guest` 为本次 `WebSession` 派生的临时标识。 |
| `display_name` | String | 是 | 对端宣称名称（客户端渲染前须清洗控制字符与超长文本）。 |
| `device_kind` | `DeviceKind` | 是 | `desktop \| mobile \| web_guest`。 |
| `endpoints` | List\<`DeviceEndpoint`\> | 是 | 该物理对端当前活跃的协议端点列表（至少 1 项；仅允许依据确定性关联信号合并，严禁仅凭 `display_name` 合并）。 |
| `preferred_protocol` | `ProtocolKind` | 是 | 默认首选路由协议；只要活跃 `endpoints` 包含 `dazzdrop` 即恒为 `dazzdrop`。 |
| `supported_protocols` | List\<`ProtocolKind`\> | 是 | 由 `endpoints` 派生并按路由优先级排序的去重协议列表，用于客户端展示协议徽章与单次传输协议切换。 |
| `public_key` | String | 否 | 对端 `dazzdrop` 长期或会话公钥；`dazzdrop` 协议完成握手建链后必填；仅通过第三方互通协议发现的对端为 `null`。 |
| `key_fingerprint` | String | 否 | 由 `public_key` 派生的 `dazzdrop` 密钥指纹；纯第三方发现对端为 `null`。 |
| `trust_level` | `TrustLevel` | 是 | 仅对具备 `dazzdrop` 身份的设备由 `TrustRecord` 派生；无对应记录、纯第三方协议发现的对端以及 `web_guest` 均恒为 `untrusted`。 |
| `available_channels` | List\<`ChannelKind`\> | 是 | 聚合各活跃 `endpoints` 可达通道的去重偏好列表。 |
| `is_online` | Boolean | 是 | 对端当前是否至少存在 1 个活跃可达端点。 |
| `key_mismatch` | Boolean | 是 | 探测或握手得到的 `dazzdrop` `public_key` 与本地 `TrustRecord.pinned_public_key` 不一致时为 `true`，触发安全阻断告警；纯第三方对端恒为 `false`。 |
| `last_seen_at` | Timestamp | 是 | 所有活跃端点中最近一次发现心跳或成功通信时间。 |

#### `TrustRecord`（对端信任与公钥钉扎记录，仅限 `dazzdrop`）

> **作用域硬约束**：`TrustRecord` 严格限定于 `protocol == dazzdrop` 的对端身份。第三方互通协议（`quick_share`、`airdrop`、`localsend`）严禁创建 `TrustRecord`、严禁提升为 `trusted`、亦不可用于绕过人工确认；第三方协议入站风险通过强制 `waiting_acceptance` 人工确认 + 单适配器启停开关 + 频率限流（`RATE_LIMITED`）控制。

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `device_id` | String | 是 | 主键；对应 `dazzdrop` 对端的 `Device.device_id`。 |
| `display_name_snapshot` | String | 是 | 最近一次核验或更新信任时的对端名称快照，供离线管理列表展示。 |
| `device_kind` | `DeviceKind` | 是 | 仅允许 `desktop` 或 `mobile`；`web_guest` 与纯第三方协议对端不得写入 `TrustRecord`。 |
| `pinned_public_key` | String | 否 | 本地钉扎的 `dazzdrop` 对端公钥；当 `trust_level == trusted` 时必填；通过 `trust.set_level(..., blocked)` 拉黑尚未完成握手的局域网 `dazzdrop` 发现设备且尚未观测到 `Device.public_key` 时允许为空。一旦钉扎，后续若检测到对端公钥变更，禁止静默覆盖，必须经用户显式重置或重新配对。 |
| `key_fingerprint` | String | 否 | 钉扎公钥的指纹（存在 `pinned_public_key` 或已由局域网发现记录获知指纹时填写）。 |
| `trust_level` | `TrustLevel` | 是 | `untrusted \| trusted \| blocked`。 |
| `paired_via` | String | 否 | 信任建立来源（如 `qr_code`、`pairing_code`、`manual_confirm`）。 |
| `paired_at` | Timestamp | 否 | 完成配对并升级为 `trusted` 的时间。 |
| `created_at` | Timestamp | 是 | 记录创建时间。 |
| `updated_at` | Timestamp | 是 | 信任级别或钉扎状态最近变更时间。 |
| `last_verified_at` | Timestamp | 否 | 最近一次完成指纹或配对核验的时间。 |
| `last_lan_endpoints` | List\<String\> | 否 | 最多 3 条最近可达的局域网 `ip:port` 本地元数据，供组播受限网络下自动单播探活（严格本地留存、仅限 `dazzdrop`）。 |

#### `ReceiveSettings`（本机接收与策略配置，单例）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `auto_accept_policy` | `AutoAcceptPolicy` | 是 | 默认 `always_ask`。设为 `never_receive` 时全局拒收所有非主动邀请的对端入站邀约（含 `dazzdrop` 与全部第三方协议，返回 `TRANSFER_REJECTED_BY_POLICY`），但不阻断宿主显式创建并批准的 `WebSession`（`receive_from_web \| bidirectional`）进入 `waiting_acceptance` 人工确认；设为 `trusted_only` 时**仅**对满足安全条件的 `protocol == dazzdrop` 且 `trust_level == trusted` 设备自动接收，**全部第三方协议入站仍强制进入 `waiting_acceptance` 人工确认**。 |
| `conflict_policy` | `ConflictPolicy` | 是 | 默认 `auto_rename`；接收落盘遇到重名文件时按该策略处理（覆盖所有协议适配器）。 |
| `receive_directory` | String | 是 | 接收文件与目录的默认根目录（必须为合法可写的绝对路径，覆盖所有协议适配器）。 |
| `discoverable` | Boolean | 是 | 默认 `true`；关闭后同步停止 `dazzdrop` 与全部已启用第三方协议的被动可见性广播并撤销宣告，但仍可主动扫描或通过配对发起连接。 |
| `allow_encrypted_relay` | Boolean | 是 | 默认 `true`；关闭后禁止 `dazzdrop` 使用 `encrypted_relay` 与 `web_relay`（请求走中继时返回 `RELAY_DISABLED_BY_POLICY`）。 |
| `relay_endpoint` | String | 否 | 零知识实时中继服务地址，默认 `dazzdrop.dazzlabs.io`，允许指定兼容的自托管中继地址。 |
| `allow_web_sessions` | Boolean | 是 | 默认 `true`；关闭后禁止创建面向免安装浏览器的 `WebSession`（返回 `TRANSFER_REJECTED_BY_POLICY`）。 |
| `protocol_configs` | List\<`ProtocolAdapterConfig`\> | 是 | 各 `ProtocolKind` 适配器的持久化启停与安全配置（含 `localsend` 的 `require_pin`）；`dazzdrop` 始终保持 `enabled = true`。 |
| `offer_timeout_seconds` | Integer | 是 | 默认 `60`；传输邀约等待确认的默认超时秒数（正整数）。 |
| `max_auto_accept_bytes` | Integer | 否 | `trusted_only` 模式下可选的自动接收总字节阈值（仅作用于 `dazzdrop`）；超限时降级为人工确认，为空表示不设阈值。 |
| `keep_history_limit` | Integer | 是 | 默认 `200`；本地保留的最大历史终态 `Transfer` 条数。 |
| `auto_save_media_to_gallery` | Boolean | 是 | 默认 `false`；移动端接收标准图片/视频完成完整性校验与原子提交后，是否自动无损归档至系统相册。 |
| `auto_copy_trusted_clipboard_snapshot` | Boolean | 是 | 默认 `false`；仅当同时满足 `protocol == dazzdrop`、`trust_level == trusted`、`key_mismatch == false`、`auto_accepted == true`、`ItemKind in (text, link)` 且 `is_clipboard_snapshot == true` 时，自动写入本地系统剪贴板。 |
| `updated_at` | Timestamp | 是 | 配置最近修改时间。 |

#### `Transfer`（传输会话）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `transfer_id` | String | 是 | 主键；全局唯一传输会话标识，同时作为控制命令幂等与反过期锚点。 |
| `direction` | `TransferDirection` | 是 | `outgoing \| incoming`。 |
| `state` | `TransferState` | 是 | 当前生命周期状态。 |
| `protocol` | `ProtocolKind` | 否 | 本次传输实际采用的协议；`draft` 阶段可为空，进入 `offering` / `waiting_acceptance` 时必填且锁定，单次传输内不可变更（关联 `WebSession` 时恒为 `dazzdrop`）。 |
| `target_protocol` | `ProtocolKind` | 否 | 仅 `draft` 阶段可选，用于保存用户在提交前手动覆写的目标协议偏好；提交进入 `offering` 时解析并锁定至 `protocol`（为空时默认采用目标 `Device.preferred_protocol`）。 |
| `peer_device_id` | String | 否 | 对端 `Device.device_id`；`draft` 阶段尚未选定目标时可为空，进入 `offering` 及后续状态必填。 |
| `peer_display_name` | String | 否 | 发起或接收时的对端名称快照，用于历史记录展示。 |
| `channel` | `ChannelKind` | 否 | 本次传输实际选定的通道；进入 `offering` / `waiting_acceptance` 后锁定且单次传输内不可变更。 |
| `verification_code` | String | 否 | 仅驻留内存、不持久化的瞬态短核验码；仅在需要人工核对短码的适配器（如 `quick_share`）处于 `waiting_acceptance` 期间由运行时填充，以便发送端与接收端在 `runtime.snapshot` / `transfer.get` 重同步时保持可见；离开 `waiting_acceptance` 后立即清空。 |
| `web_session_id` | String | 否 | 经由 `dazzdrop` 的 `web_local` 或 `web_relay` 传输时关联的 `WebSession.session_id`。 |
| `conflict_policy_applied` | `ConflictPolicy` | 否 | 接收端本次传输生效的冲突策略（快照自 `ReceiveSettings` 或本次接收确认时的单次覆写）。 |
| `receive_directory_applied` | String | 否 | 接收端本次传输生效的保存根目录（允许单次确认时覆写默认目录，须通过目录合法性校验）。 |
| `item_count` | Integer | 是 | 包含的 `TransferItem` 总数；进入 `offering` 时必须 `>= 1`。 |
| `total_bytes` | Integer | 是 | 所有条目的逻辑总字节数（`directory` 计 `0`，其下各文件独立计入；`text`/`link` 按 UTF-8 字节计）。 |
| `transferred_bytes` | Integer | 是 | 已传输总字节数，单调非递减；`completed` 时等于 `total_bytes`。 |
| `error_code` | String | 否 | 当状态为非 `completed` 终态（`failed \| expired \| rejected \| cancelled`）时的规范错误码（如 `ADAPTER_*`、`TRANSFER_REJECTED_*`、`TRANSFER_CANCELLED_*`、`TRUST_PEER_BLOCKED`、`TIMEOUT_OFFER_EXPIRED`、`RUNTIME_INTERRUPTED` 等，定义见 [protocol.md](protocol.md)）。 |
| `error_message` | String | 否 | 面向诊断的简短错误描述，不作为客户端逻辑分支依据。 |
| `expires_at` | Timestamp | 否 | 邀约等待确认截止时间，在 `offering` / `waiting_acceptance` 期间生效。 |
| `created_at` | Timestamp | 是 | 会话创建时间。 |
| `started_at` | Timestamp | 否 | 进入 `transferring` 的时间。 |
| `finished_at` | Timestamp | 否 | 进入任一终态的时间。 |

#### `TransferItem`（传输条目）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `item_id` | String | 是 | 主键；在所属 `Transfer` 内唯一。 |
| `transfer_id` | String | 是 | 外键；所属 `Transfer.transfer_id`。 |
| `kind` | `ItemKind` | 是 | `file \| directory \| text \| link`。 |
| `name` | String | 是 | 展示标题（文件名、目录名，或文本/链接的摘要标签）。 |
| `relative_path` | String | 否 | 仅 `file \| directory` 必填；以 `/` 分隔的规范相对路径（如 `photos/trip/01.jpg`）。严禁绝对路径、盘符前缀、`..` 路径段、空段或控制字符。 |
| `mime_type` | String | 否 | 可选内容类型提示，仅用于界面图标或展示提示，不触发自动执行。 |
| `size_bytes` | Integer | 是 | 条目逻辑字节数（`directory` 恒为 `0`；`text`/`link` 为 UTF-8 编码字节数）。 |
| `transferred_bytes` | Integer | 是 | 当前条目已发送或已接收字节数。 |
| `sha256` | String | 否 | 端到端完整性校验 SHA-256 摘要；`dazzdrop` 协议下 `file \| text \| link` 在 `verifying` 阶段必须核验一致，`directory` 为空；对于线协议本身不携带发送端 `sha256` 声明的第三方互通协议，接收端在加密流完整性与精确字节长度校验通过后原子提交（可选记录本地计算的 `sha256`）。 |
| `inline_text` | String | 否 | 仅 `text \| link` 必填；存放纯文本或规范化链接载荷（`link` 须为合法安全 URI 方案，接收端默认仅展示与提供复制/用户主动打开）。 |
| `source_path` | String | 否 | 仅发送端本地保存的本机源路径；**严禁通过线协议或事件暴露给对端**。 |
| `final_path` | String | 否 | 仅接收端在条目原子提交成功后写入的最终绝对路径；若因 `skip` 跳过或为纯文本/链接未落盘则为空。 |
| `conflict_resolution` | String | 否 | 实际执行的冲突结果：`none \| renamed \| overwritten \| skipped`。 |
| `is_clipboard_snapshot` | Boolean | 是 | 默认 `false`；标记该条目是否来自用户主动触发的单次剪贴板快捷发送动作。 |

#### `WebSession`（免安装网页临时会话）

| 字段 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `session_id` | String | 是 | 主键；全局唯一临时会话标识。 |
| `mode` | `WebSessionMode` | 是 | `receive_from_web \| send_to_web \| bidirectional`。 |
| `state` | `WebSessionState` | 是 | `active \| paired \| closed \| expired`。 |
| `channel` | `ChannelKind` | 是 | 当前实际对外服务的通道类型，仅允许 `web_local` 或 `web_relay`。 |
| `access_url` | String | 是 | 当前对外生效的浏览器接入地址（优先局域网 `web_local`，不可达或跨网时回落 `dazzdrop.dazzlabs.io` 的 `web_relay` 入口）。 |
| `qr_payload` | String | 是 | 供宿主界面渲染二维码的完整配对载荷（含一次性会话密钥片段，不落盘且不写入日志）。 |
| `pairing_code` | String | 是 | 与二维码等价的短配对码，供不便扫码时手动输入。 |
| `session_secret_ref` | String | 是 | 内存中一次性会话握手密钥的内部引用；仅运行时内部使用，严禁落盘或写入诊断日志。 |
| `paired_guest_id` | String | 否 | 浏览器访客配对成功后绑定的临时 `Device.device_id`（`DeviceKind == web_guest`）。 |
| `paired_guest_label` | String | 否 | 访客浏览器/设备简短展示标签（经安全清洗）。 |
| `preset_transfer_id` | String | 否 | 当 `mode` 为 `send_to_web` 或 `bidirectional` 时可选预绑定的待发 `draft` 传输 `Transfer.transfer_id`（要求 `item_count >= 1`）。绑定时写入该 `Transfer.web_session_id`；会话从 `active` 进入 `paired` 时自动触发该草稿迁移至 `offering`（目标为 `paired_guest_id`、通道锁定为 `WebSession.channel`）；若会话在仍为 `active` 时关闭或过期，则解除 `web_session_id` 绑定并完整保留该 `draft`。 |
| `max_transfers` | Integer | 否 | 可选会话内允许的最大传输次数上限；单次分享场景可设为 `1`。 |
| `created_at` | Timestamp | 是 | 会话创建时间。 |
| `expires_at` | Timestamp | 是 | 会话绝对过期时间（同时受空闲超时收敛，以先到者为准）。 |
| `closed_at` | Timestamp | 否 | 进入 `closed` 或 `expired` 的时间。 |

## 5. 核心状态机

### 5.1 `Transfer` 状态机

`Transfer` 覆盖发送端（`outgoing`）与接收端（`incoming`）的完整生命周期。发送端通常从 `draft`（暂存选品）或直接发起 `offering` 启动；接收端在收到合法邀约后从 `waiting_acceptance` 启动。`completed`、`rejected`、`cancelled`、`failed`、`expired` 为不可逆终态。

```mermaid
stateDiagram-v2
    [*] --> draft : outgoing 创建草稿或拖入暂存
    [*] --> offering : outgoing 直接选定目标发起
    [*] --> waiting_acceptance : incoming 收到邀约清单

    draft --> offering : 选定目标与协议且通过适配器预检 (item_count >= 1)
    draft --> cancelled : 用户清空或取消草稿
    draft --> failed : 不可恢复草稿存储故障 / 运行时重启

    offering --> waiting_acceptance : 邀约送达，等待对端决策
    offering --> transferring : 对端自动接收并立即返回接受（仅 dazzdrop）
    offering --> rejected : 对端拒收 / never_receive / 对端已拉黑
    offering --> cancelled : 发送端主动取消
    offering --> expired : 建链或等待邀约响应超时
    offering --> failed : 通道不可达 / 密钥失配 / ADAPTER_* 失败 / 预检失败 / 途中拉黑 / 运行时重启

    waiting_acceptance --> transferring : 人工确认接受，或仅限 dazzdrop 的 trusted_only 自动接受
    waiting_acceptance --> rejected : 接收端拒绝 / never_receive / 途中切换为 blocked
    waiting_acceptance --> cancelled : 发送端撤回邀约
    waiting_acceptance --> expired : 超过 expires_at 未响应
    waiting_acceptance --> failed : 对端断连 / 预检或目录校验失败 / 运行时重启

    transferring --> verifying : 全部条目传输完成，进入末项核验与清单终结确认
    transferring --> cancelled : 任一端主动取消
    transferring --> failed : 断连 / 磁盘满 / 路径违规 / 源文件变更 / 途中拉黑 / 运行时重启

    verifying --> completed : 末项核验提交与清单终结确认完成
    verifying --> cancelled : 清单终结提交前收到取消指令
    verifying --> failed : 完整性校验失败 / 提交失败 / 断连 / 途中拉黑 / 运行时重启

    completed --> [*]
    rejected --> [*]
    cancelled --> [*]
    failed --> [*]
    expired --> [*]
```

#### `Transfer` 状态转换矩阵与不变量

| 当前状态 | 触发事件 | 目标状态 | 副作用与核心不变量 |
| --- | --- | --- | --- |
| `[*] -> draft` | 发送端创建暂存批次（如投放架或分享扩展） | `draft` | `direction = outgoing`；允许逐步增删 `TransferItem`。 |
| `draft` | 选定目标对端并提交发送 | `offering` | 前置条件：`item_count >= 1`、`peer_device_id`（或 `web_session_id`）有效，且通过源文件可读性与目标协议适配器的状态、方向、载荷能力与 PIN 前置校验。可恢复的提交前预检失败（`ADAPTER_*`、`STORAGE_ITEM_NOT_FOUND`）直接拒绝 `transfer.submit_draft` 命令并**保持 `Transfer` 处于 `draft` 状态**（保留同一 `transfer_id` 以便用户调整条目、切换协议或补填 PIN 后重试）；预检通过后锁定 `protocol` 与 `channel`，计算清单摘要并启动发包。 |
| `draft` | 发送端取消或清空暂存 | `cancelled` | 记录 `TRANSFER_CANCELLED_LOCAL` 与 `finished_at`；未发起任何网络通信。 |
| `draft` | 不可恢复的草稿存储故障（`STORAGE_IO_ERROR`）或运行时重启（`RUNTIME_INTERRUPTED`） | `failed` | 仅用于不可恢复终结场景（可恢复的提交前预检拒绝停留在 `draft`）；记录 `error_code` 与 `finished_at`。 |
| `offering` | 邀约清单送达对端并进入等待 | `waiting_acceptance` | 设置 `expires_at`；`protocol` 与 `channel` 保持锁定不可变更。 |
| `offering` | 对端立即自动接收（快路径，仅 `dazzdrop`） | `transferring` | 记录 `started_at`，开始分块流式发送。 |
| `offering` | 对端明确拒绝、处于 `never_receive` 或对端已将本机设为 `blocked` | `rejected` | 记录 `error_code`（`TRANSFER_REJECTED_BY_USER` / `TRANSFER_REJECTED_BY_POLICY` / `TRUST_PEER_BLOCKED`）与 `finished_at`；已被拉黑场景下对端在握手层拦截，不弹窗、不记历史。 |
| `offering` | 发送端主动取消 | `cancelled` | 中止建链或通知对端撤销邀约，记录 `TRANSFER_CANCELLED_LOCAL` 与 `finished_at`。 |
| `offering` | 邀约响应超过 `expires_at` | `expired` | 关闭通道，记录 `TIMEOUT_OFFER_EXPIRED` 与 `finished_at`。 |
| `offering` | 通道全部不可达、`key_mismatch`、适配器前置或握手失败（`ADAPTER_UNSUPPORTED_ON_HOST` / `ADAPTER_DISABLED_BY_USER` / `ADAPTER_CAPABILITY_UNSUPPORTED` / `ADAPTER_BLUETOOTH_REQUIRED` / `ADAPTER_WIFI_DIRECT_UNAVAILABLE` / `ADAPTER_PROTOCOL_INCOMPATIBLE` / `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID`）、对端清单预检失败（`STORAGE_INSUFFICIENT_SPACE` / `PATH_*` / `MANIFEST_LIMIT_EXCEEDED`）、本端将对端切为 `blocked` 或运行时重启 | `failed` | 不得静默降级安全检查（如 `TRUST_KEY_MISMATCH` 禁止回退中继），且**严禁从失败的 `dazzdrop` 静默回退至任何第三方协议**；途中拉黑写入 `TRUST_PEER_BLOCKED`，重启写入 `RUNTIME_INTERRUPTED`；记录 `error_code` 与 `finished_at`。 |
| `waiting_acceptance` | 接收端人工确认，或满足 `dazzdrop` `trusted_only` 自动接收条件 | `transferring` | 自动接收要求：`protocol == dazzdrop`、`trust_level == trusted`、`key_mismatch == false`、非 `web_guest`、且未超出 `max_auto_accept_bytes`。所有 `protocol != dazzdrop` 的第三方协议入站传输一律强制人工确认，绝不自动接收。接收端必须先校验 `receive_directory_applied` 与路径安全边界，记录 `started_at`。 |
| `waiting_acceptance` | 接收端拒绝、策略命中 `never_receive`（适用于 `dazzdrop` 与全部第三方协议的非主动邀请入站），或接收端在待确认期间将该 `dazzdrop` 对端切换为 `blocked` | `rejected` | 向发送端返回拒绝状态并记录 `error_code`（`TRANSFER_REJECTED_BY_USER` / `TRANSFER_REJECTED_BY_POLICY` / `TRUST_PEER_BLOCKED`）与 `finished_at`（注：原本已处于 `blocked` 的 `dazzdrop` 设备在握手层即被拦截，不会创建入站 `Transfer`）。 |
| `waiting_acceptance` | 发送端撤回邀约 | `cancelled` | 关闭入站待确认弹窗并清理提示，记录 `TRANSFER_CANCELLED_REMOTE` 与 `finished_at`。 |
| `waiting_acceptance` | 超过 `expires_at` 未获决策 | `expired` | 自动关闭待确认提示，记录 `TIMEOUT_OFFER_EXPIRED` 与 `finished_at`。 |
| `waiting_acceptance` | 传输链路断开、清单预检失败（`STORAGE_INSUFFICIENT_SPACE` / `PATH_*` / `MANIFEST_LIMIT_EXCEEDED`）、目标目录不可写（`STORAGE_PATH_NOT_WRITABLE`）或运行时重启（`RUNTIME_INTERRUPTED`） | `failed` | 记录 `error_code` 与 `finished_at`。 |
| `transferring` | 逐条目流式传输并在每项结束后即时核验与原子提交；全部条目字节传输完毕进入收尾核验 | `verifying` | 传输期间已通过校验的条目顺序原子提交并写入 `final_path`（`dazzdrop` 校验逐项 `sha256` 与字节长度；不携带发送端 `sha256` 声明的第三方互通协议校验加密流完整性与精确字节长度）；进入 `verifying` 完成末项核验提交及清单级终结确认（`dazzdrop` 为 `TRANSFER_FINISH` / `TRANSFER_FINISH_ACK`，第三方协议为各自协议的传输完成确认语义）。 |
| `transferring` | 任一端主动取消 | `cancelled` | 立即停止读写并通知对端；接收端删除全部未提交暂存文件，保留已原子提交的条目，记录 `TRANSFER_CANCELLED_LOCAL` / `TRANSFER_CANCELLED_REMOTE` 与 `finished_at`。 |
| `transferring` | 断连、中继空闲超时、磁盘空间不足、路径越界、源文件变更、途中将对端设为 `blocked`（`TRUST_PEER_BLOCKED`）或运行时重启（`RUNTIME_INTERRUPTED`） | `failed` | 立即释放通道；接收端清理全部未提交暂存文件（保留已原子提交的条目），记录 `error_code` 与 `finished_at`。 |
| `verifying` | 末项完整性与字节数匹配并完成原子提交，且最终完成确认收敛 | `completed` | 确认全部条目 `final_path` 与 `conflict_resolution` 收敛（`dazzdrop` 要求末项 `sha256`/长度与 `TRANSFER_FINISH` / `TRANSFER_FINISH_ACK` 双确认；第三方协议要求加密流完整性、精确字节长度及各自协议的完成确认）；`transferred_bytes == total_bytes`；记录 `finished_at`。 |
| `verifying` | 在清单终结与末项提交完成前收到取消请求 | `cancelled` | 仅在尚未收敛至 `completed` 前允许取消：回滚并删除尚未原子提交的暂存条目，保留此前已原子提交的条目，记录 `TRANSFER_CANCELLED_LOCAL` / `TRANSFER_CANCELLED_REMOTE` 与 `finished_at`；若已收敛完成则保持 `completed`（取消命令返回 `INVALID_STATE_TRANSITION`）。 |
| `verifying` | 末项或清单完整性校验失配（`INTEGRITY_HASH_MISMATCH` / `INTEGRITY_SIZE_MISMATCH`）、原子提交失败、确认断连、途中将对端设为 `blocked`（`TRUST_PEER_BLOCKED`）或运行时重启（`RUNTIME_INTERRUPTED`） | `failed` | 清理全部未提交暂存文件（保留已原子提交的条目），绝不将损坏文件留在目标目录；记录 `error_code` 与 `finished_at`。 |

补充安全不变量：
- **防过期/幂等控制与多客户端并发仲裁**：对 `accept`、`reject`、`cancel` 等状态迁移命令必须携带 `transfer_id`；若当前已处于终态或不匹配前置状态，运行时必须拒绝迁移并返回 `INVALID_STATE_TRANSITION`（或锚点过期时返回 `STALE_OPERATION_REJECTED`），不产生重复落盘或误改历史。当多个声明 `claims_incoming_ui == true` 的附着客户端（如桌面端与 `dazzdrop receive`）并发对同一 `waiting_acceptance` 入站要约发起 `transfer.accept` 或 `transfer.reject` 时，运行时以乐观单赢家锁定裁决：首个校验通过的调用胜出并广播 `transfer.state_changed` 通知其余客户端关闭提示，落败并发调用一律返回 `STALE_OPERATION_REJECTED`。
- **第三方协议强制人工确认与零静默降级**：所有 `protocol != dazzdrop` 的入站传输（即使对端在同一张聚合 `Device` 卡片上存在已受信的 `dazzdrop` 端点）一律强制进入 `waiting_acceptance`，永不通过 `AutoAcceptPolicy == trusted_only` 自动接收，永不写入或提升 `TrustRecord`，同时无差别执行路径规范化、符号链接隔离、原子临时文件提交与 `ConflictPolicy`。单次 `dazzdrop` 传输失败时，运行时严禁在后台静默降级至任何第三方协议重试（详见 [adapters.md](adapters.md)）。
- **网页访客授权与 `never_receive` 优先级边界**：`web_guest` 的 `trust_level` 恒为 `untrusted` 且不可被写入长期 `TrustRecord`，永不触发自动接收。`AutoAcceptPolicy == never_receive` 仅全局拒收未主动邀请的对端入站邀约（含 `dazzdrop` 与全部第三方协议）；当宿主机显式创建并批准了一个 `receive_from_web` 或 `bidirectional` 模式的 `WebSession` 后，该已批准访客发来的入站传输邀约不受 `never_receive` 静默拦截，而是进入 `waiting_acceptance` 等待宿主显式调用 `transfer.accept` 确认，并同样执行完整路径规范化与 `ConflictPolicy` 校验。

### 5.2 `WebSession` 状态机

`WebSession` 为严格限定于 DazzDrop 协议（`dazzdrop`）的单访客绑定、短生命周期内存会话。任何浏览器访客都必须经由宿主显式批准（`web_session.approve_peer`）方可进入 `paired`；一次性配对凭据在进入 `paired` 后即被消费，防止同一二维码或短码被第二名访客劫持复用。`closed` 与 `expired` 为不可逆终态。

```mermaid
stateDiagram-v2
    [*] --> active : 宿主创建临时网页会话

    active --> paired : 访客完成加密握手且宿主显式批准接入
    active --> closed : 宿主手动关闭会话
    active --> expired : 超过 expires_at / 空闲超时 / 运行时重启

    paired --> closed : 宿主关闭 / 访客主动断开 / 达到 max_transfers 并完成传输
    paired --> expired : 超过硬性 expires_at / 空闲超时 / 运行时重启

    closed --> [*]
    expired --> [*]
```

#### `WebSession` 状态转换矩阵与不变量

| 当前状态 | 触发事件 | 目标状态 | 副作用与核心不变量 |
| --- | --- | --- | --- |
| `[*] -> active` | 宿主创建网页会话 | `active` | 生成 `session_id`、`pairing_code`、`qr_payload`、`access_url` 与一次性 `session_secret_ref`，设置 `expires_at`；若传入预置待发草稿则记录 `preset_transfer_id` 并在该 `draft` 上绑定 `web_session_id`。 |
| `active` | 首位浏览器访客通过二维码或 `pairing_code` 完成端到端握手，且宿主显式调用 `web_session.approve_peer` 批准 | `paired` | 绑定临时 `paired_guest_id`（`DeviceKind = web_guest`）；立即作废配对令牌，拒绝其他访客再次加入。若设置了 `preset_transfer_id`，自动将该 `draft` 迁移至 `offering`（目标为 `paired_guest_id`，通道锁定为 `WebSession.channel`）。 |
| `active` | 宿主主动关闭会话 | `closed` | 销毁 `session_secret_ref`、停止本地临时路由注册/中继房间监听，记录 `closed_at`；若存在已绑定的 `preset_transfer_id`，解除该 `draft` 的 `web_session_id` 绑定并保留 `draft` 不丢失。 |
| `active` | 超过 `expires_at`、空闲超时或运行时重启 | `expired` | 销毁临时密钥并回收路由资源，记录 `TIMEOUT_WEB_SESSION_EXPIRED`（如适用）与 `closed_at`；若存在已绑定的 `preset_transfer_id`，解除该 `draft` 的 `web_session_id` 绑定并保留 `draft` 不丢失。 |
| `paired` | 宿主手动关闭、访客主动退出，或完成 `max_transfers` 次传输 | `closed` | 若存在关联的在途 `Transfer`：宿主主动关闭触发其迁移至 `cancelled`（`TRANSFER_CANCELLED_LOCAL`），访客主动断开触发其迁移至 `cancelled`（`TRANSFER_CANCELLED_REMOTE`），两种情形均清理全部未提交暂存文件并保留已原子提交条目；销毁会话密钥并记录 `closed_at`。 |
| `paired` | 达到硬性最长存活期 `expires_at`、空闲超时、底层链路异常不可恢复或运行时重启 | `expired` | 关联在途 `Transfer` 迁移至 `failed`（对应超时/断连或 `RUNTIME_INTERRUPTED`）并清理未提交暂存文件；销毁会话密钥并记录 `closed_at`。 |

## 6. 关键设计取舍（Why Not）

- **为什么不引入用户账号体系（Why No User Accounts）**  
  账号体系需要维护云端用户库、登录态、密码/令牌恢复以及集中式隐私合规边界，违背“开箱即用、局域网零依赖”的即时传输定位。基于本地非对称密钥与二维码/短码配对的设备身份模型，已在无账号前提下完整满足跨网认证、密钥钉扎与防中间人要求。

- **为什么中继采用仅在线实时转发而非云端暂存（Why Live-Only Zero-Knowledge Relay）**  
  一旦服务端允许落盘暂存，系统就会演化出存储配额、垃圾清理、大文件限流、内容合规与滥用治理等完整网盘复杂度。限定“双方同时在线 + 纯内存密文实时桥接”既解决了跨网 NAT 穿透，又从架构上守住零知识隐私与极简运维边界。

- **为什么采用扁平 `TransferItem` 加 `kind` 区分器而非按类型拆分子实体（Why Flat `TransferItem` with `kind`）**  
  将 `file`、`directory`、`text`、`link` 统一建模为 `TransferItem`，避免复制多套传输实体、进度事件与历史查询结构；同一批次内混传文件、目录与附带说明文本可自然归属同一个 `Transfer`，显著缩小协议与客户端接口面积。

- **为什么仅支持显式单次剪贴板快照而非后台自动镜像（Why Explicit Clipboard Snapshot Only）**  
  持续监听并自动同步剪贴板极易在用户无感知时将密码、密钥或一次性验证码广播至其他设备，且多设备并发操作易产生覆盖冲突。通过用户主动触发并将条目打上 `is_clipboard_snapshot` 标记，既提供快捷流转体验，又确保每一次跨设备共享都有明确意图。

- **为什么将多协议扩展收敛为扁平 `DeviceEndpoint` 与能力矩阵（Why Flat `DeviceEndpoint` & Capability Matrix）**  
  若为每种互通协议派生独立的设备与传输子类，会使状态机、事件流与客户端列表成倍膨胀。在 `Device` 下聚合 `endpoints: List<DeviceEndpoint>`、在 `Transfer` 上锁定 `protocol`，并配合显式 `ProtocolAdapterCapabilities` 矩阵驱动客户端适配，既保留各协议真实差异，又维持单一简洁内核（更多协议级取舍见 [adapters.md](adapters.md)）。

- **为什么采用单实例运行时独占锁 + 本地 IPC 附着而非允许桌面端与 CLI 并行运行独立运行时（Why Single-Instance Runtime Lock + Local IPC Attachment）**  
  若同一宿主机允许桌面端与命令行各自启动独立运行时，会直接引发局域网监听端口竞争、蓝牙/近场无线资源互斥，更会导致后启动实例误将先启动实例正在进行的在途传输按崩溃恢复标为 `RUNTIME_INTERRUPTED` 并误删活跃暂存文件。通过独占 `runtime.lock` 约束单一宿主权威，并让其他客户端经本地 IPC 附着共享状态，既彻底消除了并发冲突，也使 CLI 发起的传输天然实时可见于桌面端。

## 7. 未决问题（Open Questions）

- **历史剪贴板快照的持久化留存与自动脱敏策略**：`TransferItem` 中标记为 `is_clipboard_snapshot == true` 的历史记录，是否需要提供独立于 `keep_history_limit` 的自动过期清除开关或一键脱敏机制，待客户端历史视图规范定稿后收敛。
- **`max_auto_accept_bytes` 默认值设定**：在 `AutoAcceptPolicy == trusted_only` 模式下，`max_auto_accept_bytes` 默认应设为不限（`null`）还是给出保守默认阈值（防止受信设备误发超大目录瞬间耗尽移动端存储），待桌面与移动端交互规范评估后确定。
