# DazzDrop 产品与系统规格说明

> 状态：Draft v0.1

DazzDrop（`dazzdrop.dazzlabs.io`）是一套面向多设备、跨平台的即时传输系统，以可插拔协议适配器架构为核心：在 DazzDrop 协议（DazzDrop Protocol，`dazzdrop`；局域网直连优先、跨网零知识实时加密中继回落、密钥钉扎信任、悬浮投放架与免安装网页访客）的基础上，无缝兼容 `Quick Share`、`AirDrop` 与 `LocalSend` v2 等主流近场与局域网互通协议，安全、快速地传输文件、文件夹、纯文本、链接与单次剪贴板快照。

本目录为 DazzDrop 的**实现无关（implementation-agnostic）**单一事实来源，约束产品边界、核心领域模型、协议适配器能力、传输通道、协议契约与各端交互规范。具体技术栈与工程架构文档存放于仓库 `docs/` 目录，不混入本目录。

## 核心定位

- **即时多形态传输**：支持单文件、多文件、完整目录树、纯文本、链接以及用户显式触发的单次剪贴板快照。
- **多协议互通与统一枢纽**：通过可插拔协议适配器（Protocol Adapter）统一承载 DazzDrop 协议（`dazzdrop`）与 `Quick Share`、`AirDrop`、`LocalSend` 互通；同一物理设备在满足确定性关联条件时自动去重聚合为单一设备视图，默认优先路由 `dazzdrop` 并支持单次手动切换协议。
- **直连优先、跨网兜底**：同局域网或近场无线直连优先（`lan_direct` / `proximity_direct`），无中心节点介入；DazzDrop 协议（`dazzdrop`）在跨网段或隔离网络下，可按配置自动回落至托管于 `dazzdrop.dazzlabs.io` 的零知识实时转发加密中继（`encrypted_relay`）。
- **宿主机能力自适应**：各协议适配器按当前宿主机操作系统权限与无线硬件能力动态上报状态、方向支持与能力矩阵，统一驱动客户端界面适配。
- **全端一致覆盖**：
  - **桌面端**：常驻菜单栏/系统托盘、支持拖拽暂存与定向投递的悬浮投放架（Drop Shelf）、主管理窗口、协议适配器开关与设备信任管理；通常作为宿主机主运行时托管并开放本地 IPC 共享。
  - **命令行端（CLI）**：面向终端工作流与自动化脚本的统一命令行客户端（支持 `noun + verb` 命令树、标准输入管道、结构化 `--json` 输出与语义化退出码），优先经由本地 IPC 附着共享主运行时（桌面端或无头守护模式），无活跃运行时时自动以独占临时模式运行。
  - **移动端**：主应用、系统分享扩展交接（Share Extension Handoff）与扫码配对。
  - **免安装网页端**：无需安装客户端即可通过浏览器扫码或输入短码与宿主设备收发，优先使用宿主局域网临时入口（`web_local`），跨网时自动回落至 `dazzdrop.dazzlabs.io` 加密中继（`web_relay`）。

## 设计原则

1. **本地主权与免账号**：设备身份、密钥与信任关系完全由本地生成并托管，无需注册账号或维护云端设备列表。
2. **直连优先与零知识中继**：中继节点仅对 DazzDrop 协议（`dazzdrop`）端到端密文执行纯内存实时转发，双方必须同时在线，服务端不落盘、不解密、不保留传输历史。
3. **显式安全边界**：未受信设备默认需要人工确认；全部第三方互通协议（`quick_share`、`airdrop`、`localsend`）一律强制人工确认，永不自动接收、永不提升为 `TrustRecord`；接收路径在所有协议下统一受规范化与目标目录沙箱约束；已钉扎对端公钥发生变更时强制告警阻断，绝不静默降级安全级别或静默跨协议回退。
4. **统一内核语义**：领域实体、状态机与错误码在所有客户端表面与协议适配器间保持同一契约，客户端仅负责原生交互呈现与平台能力衔接；同一宿主机上的桌面端、无头守护进程与命令行客户端通过单实例运行时锁与本地 IPC 附着共享唯一运行时权威，避免资源竞争与恢复冲突。
5. **简洁平铺建模**：优先使用扁平实体与显式区分器，并通过显式能力矩阵建模异构通道与协议适配器，避免冗余层级和隐式后台行为。

## 明确非目标（Non-Goals）

以下能力被明确排除在 DazzDrop 系统边界之外：

- **非持久化云盘或双向文件夹同步**：不提供云端文件存储、离线投递箱、历史版本同步或跨设备目录镜像；传输双方必须同时在线。
- **非强制用户账号体系**：不要求注册、登录、云端通讯录或跨设备账号漫游；信任仅通过点对点配对与本地密钥钉扎建立。
- **非重型文档协作或媒体转码平台**：不提供在线文档协同编辑，也不对图片、音频或视频做服务端转码与预览渲染，确保载荷原样完整性。
- **非后台持续自动剪贴板镜像**：不后台静默监听或自动同步系统剪贴板；剪贴板传输仅限用户显式发起的单次快照发送。

## 规范术语表

跨文档共享的规范标识符（完整字段定义见 [core.md](core.md)，协议适配器与能力矩阵见 [adapters.md](adapters.md)，通道与接口契约见 [transport.md](transport.md) 与 [protocol.md](protocol.md)）：

| 术语 / 标识符 | 含义 |
| --- | --- |
| `LocalIdentity` | 本机长期非对称设备身份、指纹与重启纪元元数据。 |
| `单实例运行时锁`（`runtime.lock`） | 每个操作系统用户配置文件下仅允许一个本地运行时引擎持有的独占运行锁，按 `RuntimeOwnerKind`（`desktop \| daemon \| cli_ephemeral`）标识宿主角色，唯一负责协议监听、持久化写入与崩溃恢复。 |
| `本地 IPC 附着`（Local IPC Attachment） | 同一宿主机上的多个客户端（`ClientKind`：`desktop \| mobile \| cli`）经由受用户权限隔离与每纪元令牌认证的本机独占 IPC 通道接入主运行时，通过 `runtime.attach` / `runtime.detach` 共享设备视图、在途传输与事件流。 |
| `RuntimeInstanceInfo` | 当前单实例本地运行时的内存元数据快照，包含 `epoch`、`owner_kind`、`pid`、`started_at`、`attached_clients` 与本机 `ipc_endpoint`。 |
| `DazzDrop 协议（DazzDrop Protocol）` | DazzDrop 的核心内建传输协议（`ProtocolKind = dazzdrop`，不可禁用），提供完整能力集：局域网直连、零知识实时加密中继、密钥钉扎信任、完整目录树、剪贴板快照、桌面悬浮投放架与免安装网页访客会话。 |
| `Protocol Adapter`（协议适配器） | 将特定传输协议的发现、握手与数据流映射到统一 `Device` 与 `Transfer` 内核语义的可插拔模块，动态上报宿主机状态与能力矩阵。 |
| `ProtocolKind` | 传输协议规范枚举：`dazzdrop`、`quick_share`、`airdrop`、`localsend`。 |
| `DeviceEndpoint` | 某台 `Device` 在单一 `ProtocolKind` 下被发现的协议端点记录，包含协议内对端标识、可达通道与核验提示。 |
| `Device` | 对端设备的聚合在线视图，汇总一个或多个 `DeviceEndpoint`、首选协议（`preferred_protocol`）、协议徽章列表（`supported_protocols`）与可达通道，按 `DeviceKind`（`desktop \| mobile \| web_guest`）分类。 |
| `TrustRecord` | 本机对已知 `dazzdrop` 对端设备的长期公钥钉扎与信任记录（严格限定于 `dazzdrop`，不适用于第三方互通协议），状态由 `TrustLevel`（`untrusted \| trusted \| blocked`）表示。 |
| `ReceiveSettings` | 本机接收策略与持久化配置，包含 `AutoAcceptPolicy`、`ConflictPolicy` 与各协议适配器配置 `protocol_configs`。 |
| `Transfer` | 一次端到端传输会话及其生命周期状态，锁定承载协议（`protocol`）与通道（`channel`），包含 `TransferDirection` 与 `TransferState`。 |
| `TransferItem` | 归属于某次 `Transfer` 的单个载荷条目，通过 `ItemKind`（`file \| directory \| text \| link`）区分。 |
| `WebSession` | 面向免安装浏览器访客的 DazzDrop 协议（`dazzdrop`）临时配对会话，由 `WebSessionMode` 与 `WebSessionState` 约束。 |
| `ChannelKind` | 实际承载传输的通道类别：`lan_direct`、`proximity_direct`、`encrypted_relay`、`web_local`、`web_relay`。 |
| 零知识实时中继 | 托管于 `dazzdrop.dazzlabs.io` 的无状态密文转发节点，仅在双方在线时实时桥接 `dazzdrop` 加密流，零落盘、零明文可见性。 |
| 投放架（Drop Shelf） | 桌面端悬浮暂存区，支持跨窗口拖入文件或文本并定向发送至目标设备。 |
| 密钥指纹与短验证码 | 从设备公钥或临时会话密钥派生的短可读摘要，用于二维码扫码或人工口头核验。 |

## 文档导航

| 文档 | 职责范围 |
| --- | --- |
| [core.md](core.md) | 系统拓扑、本地持久化与崩溃/重启恢复语义、规范枚举、领域实体与关系图、`Transfer` 与 `WebSession` 状态机及设计取舍。 |
| [adapters.md](adapters.md) | 协议适配器抽象与宿主机自适应生命周期、四协议能力矩阵、多协议设备确定性去重与路由优先级、第三方互通语义及防降级安全边界。 |
| [transport.md](transport.md) | 传输通道抽象与能力矩阵、局域网与多适配器发现聚合、零知识实时中继契约、通道优先级与回落规则、设备配对与信任握手。 |
| [protocol.md](protocol.md) | 本地运行时控制接口、结构化事件流与背压规则、端到端线上传输协议、规范错误码目录、安全与路径隔离基线。 |
| [clients/desktop.md](clients/desktop.md) | 桌面端交互与表面模型（菜单栏/托盘、悬浮投放架、主窗口、设备信任、接收设置及单实例运行时托管/附着行为）。 |
| [clients/cli.md](clients/cli.md) | 命令行客户端规范（单实例运行时附着/独立/守护模式、命令树与协议绑定、上下文推断、交互与非交互双模式、流分离与退出码）。 |
| [clients/mobile.md](clients/mobile.md) | 移动端交互与表面模型（主应用、系统分享扩展交接、扫码配对、前后台生命周期约束）。 |
| [clients/web.md](clients/web.md) | 免安装网页端交互规范（局域网入口优先与中继回落、扫码/短码配对、收发体验与会话生命周期）。 |
