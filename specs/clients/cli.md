# 命令行客户端（CLI）规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](../README.md) · [core.md](../core.md) · [adapters.md](../adapters.md) · [transport.md](../transport.md) · [protocol.md](../protocol.md) · [desktop.md](./desktop.md)

## 1. 概述与架构定位

本规范定义 OmniDrop 命令行客户端（`omnidrop`，对应 `ClientKind = cli`）的运行时附着与共享模型、命令树与协议绑定、上下文推导顺序、人机双模交互、流纪律、结构化输出与语义化退出码。

命令行客户端面向终端高频收发、脚本自动化与无头主机运维场景，遵循以下架构不变量：

- **单实例运行时共享优先（Attach-First）**：本机同一用户边界内始终只运行唯一一个本地运行时引擎实例。CLI 启动时优先通过本地 IPC 端点附着至已运行的桌面端（`desktop`）或后台守护进程（`daemon`）；仅在无活跃宿主时回退获取排他运行时锁并以临时独立模式（`cli_ephemeral`）运行，杜绝端口争抢、无线电/发现冲突、存储锁竞争或并发崩溃恢复。
- **无独立领域状态机**：全部设备发现、多协议适配器状态、信任校验、`Transfer` 与 `WebSession` 生命周期均由本地运行时引擎驱动；CLI 仅通过 [protocol.md](../protocol.md) 定义的控制 API 提交意图并订阅有序事件流。
- **多协议能力驱动与安全不降级**：CLI 严格遵守 [adapters.md](../adapters.md) 的 `ProtocolAdapterCapabilities` 预检与安全边界——默认优先使用 `omnidrop`、支持单次 `--protocol` 覆写、严禁静默跨协议降级、第三方互通协议永不写入 `TrustRecord` 且入站强制人工确认（`receive --yes` 仅作用于单次调用，绝不修改持久化 `ReceiveSettings.auto_accept_policy`）。
- **人机双模与严格流纪律**：在交互式终端（TTY）提供带分页与色彩的人类可读表格、实时进度与缺参方向键交互引导；在管道、重定向、`--non-interactive` 或 `OMNIDROP_PROMPT_DISABLED=1` 下自动切换为无表头无截断的制表符分隔值（TSV）并禁用交互询问，缺失必填项或高风险确认时以确定性退出码 `2` 快速失败；结构化/主数据统一写至 `stdout`，进度、核验码、告警与错误统一写至 `stderr`。

---

## 2. 运行时附着模型与多端协同

### 2.1 三种运行模式

CLI 与本地运行时引擎之间依据当前宿主归属（`RuntimeOwnerKind`：`desktop | daemon | cli_ephemeral`）存在三种运行模式：

| 运行模式 | `RuntimeOwnerKind` | 生命周期与锁归属 | 允许 `--detach` | 典型场景 |
| --- | --- | --- | --- | --- |
| **附着模式（Attach Mode）** | `desktop` 或 `daemon`（亦可短暂附着 `cli_ephemeral`） | 通过本地 IPC 端点附着至既有运行时，调用 `runtime.attach` 获取 `client_session_id`，退出时调用 `runtime.detach`；不占用 `runtime.lock` 且绝不执行崩溃恢复。 | 仅当宿主为 `desktop \| daemon` 时允许（附着 `cli_ephemeral` 仍禁止） | 桌面端已常驻、或已启动 `omnidrop daemon` 时的日常 CLI 操作与后台传输移交；短暂附着 `cli_ephemeral` 适用于只读查询。 |
| **独立模式（Standalone Mode）** | `cli_ephemeral` | 无活跃运行时时，CLI 获取独占 `runtime.lock` 并在当前进程内启动完整本地运行时（执行重启恢复、加载存储与适配器探测），同时暴露本地 IPC 端点；命令结束时停止发现、释放 `runtime.lock` 并退出。 | **禁止**（返回 `RUNTIME_DETACH_UNSUPPORTED`，退出码 `2`） | 未打开桌面端也未启动守护进程时的单次即时收发、查询或配置管理。 |
| **守护进程模式（Daemon Mode）** | `daemon` | 由 `omnidrop daemon start` 显式启动的无界面常驻运行时；获取独占 `runtime.lock`、启动多协议发现并暴露本地 IPC 端点；后续 CLI 与桌面端均附着于此实例。 | 供后续附着客户端使用 | 无头服务器、纯终端工作流，或需要跨多次 CLI 调用维持持续在线发现与后台传输。 |

### 2.2 启动附着与排他锁决策流

CLI 按命令类别执行三条确定性启动路径，避免只读探测或守护进程管理命令意外拉起临时运行时：

- **纯本地静态命令**（`completion`、`help`）：直接输出至 `stdout` 并退出，不探测 IPC 亦不获取 `runtime.lock`；
- **仅探测与守护进程管理命令**（`version`、`daemon status`、`daemon stop`、`daemon start`）：
  - `version` 仅可选探测本地 IPC（`runtime.info`），无宿主时照常输出版本并以 `0` 退出，绝不启动 `cli_ephemeral`；
  - `daemon status` 与 `daemon stop` 仅探测本地 IPC，不可达时直接以退出码 `1` 失败，绝不启动 `cli_ephemeral`；
  - `daemon start` **永不附着**至已有运行时，直接尝试获取独占 `runtime.lock`，若任一宿主（`desktop | daemon | cli_ephemeral`）已持锁则返回 `RUNTIME_LOCK_BUSY`（退出码 `5`）；
- **常规领域命令**（`status`、`config`、`device`、`adapter`、`trust`、`pair`、`transfer` / `send` / `receive`、`web`）：优先附着本地 IPC，仅在未显式指定外部 `--ipc` 且端点不可达时回退获取 `runtime.lock` 进入独立模式（`cli_ephemeral`）。

```mermaid
flowchart TD
    Start["CLI 命令启动（解析 --ipc / OMNIDROP_IPC / 默认 IPC 端点）"] --> Route{"命令启动类别"}

    Route -- "纯本地静态：completion / help" --> RunStatic["直接输出帮助或补全脚本至 stdout 并退出（退出码 0）"]

    Route -- "守护启动：daemon start" --> DaemonLock{"尝试直接获取独占 runtime.lock（永不附着）"}
    DaemonLock -- "锁被占用（desktop / daemon / cli_ephemeral）" --> FailBusy["返回 RUNTIME_LOCK_BUSY（退出码 5）"]
    DaemonLock -- "获取成功" --> HostDaemon["执行崩溃恢复与适配器探测，以 owner_kind = daemon 常驻托管并开放本地 IPC"]

    Route -- "仅探测：version / daemon status / daemon stop" --> ProbeOnly{"探测本地 IPC 端点是否可达 ?"}
    ProbeOnly -- "不可达" --> ProbeMiss{"当前命令为 version ?"}
    ProbeMiss -- "是" --> PrintVerOnly["输出离线版本信息并退出（退出码 0）"]
    ProbeMiss -- "否（daemon status / stop）" --> FailIPC["输出诊断至 stderr，返回 RUNTIME_IPC_UNAVAILABLE（退出码 1）"]
    ProbeOnly -- "可达" --> AuthProbe["同用户校验 + 本地 IPC 令牌认证 -> 调用 runtime.info（stop 继续调用 runtime.shutdown）"]
    AuthProbe -- "认证失败或断开" --> FailIPC

    Route -- "常规领域命令（Attach-First）" --> ProbeIPC{"探测本地 IPC 端点是否可达 ?"}
    ProbeIPC -- "可达" --> AuthIPC["同用户身份校验 + 出示当前纪元本地 IPC 认证令牌"]
    AuthIPC -- "认证失败或端点不可用" --> FailIPC
    AuthIPC -- "成功" --> Attach["调用 runtime.attach(client_kind=cli, claims_incoming_ui)"]
    Attach -- "返回 RUNTIME_OWNER_SHUTTING_DOWN" --> RetryOrWait["宿主正在排空关闭：短暂退避后重新探测 IPC / 锁状态"]
    Attach -- "成功获得 RuntimeInstanceInfo" --> RunAttach["进入附着模式（Attach Mode）：执行控制 API / 订阅事件流"]
    RunAttach --> Detach["结束前调用 runtime.detach(client_session_id)"]

    ProbeIPC -- "不可达（且显式指定了 --ipc）" --> FailIPC
    ProbeIPC -- "不可达（且未显式强制外部 --ipc）" --> TryLock{"尝试获取本机用户级独占 runtime.lock"}
    TryLock -- "获取失败（锁被占用或过渡中）" --> RetryLock{"短退避重探 IPC / 锁是否收敛 ?"}
    RetryLock -- "发现新宿主已就绪" --> AuthIPC
    RetryLock -- "仍冲突超时" --> FailBusy
    TryLock -- "获取成功" --> HostEphemeral["执行崩溃恢复与适配器探测，以 owner_kind = cli_ephemeral 运行当前命令，结束后排空释放 runtime.lock"]
    RetryOrWait --> ProbeIPC
```

### 2.3 运行时共享关键语义与安全边界

1. **排他锁、崩溃恢复隔离与同用户本地 IPC 隔离**：
   - 本地 IPC 端点仅绑定本机操作系统进程间通信通道，访问权限严格限定为当前操作系统用户，绝不监听对外网络接口。
   - **崩溃恢复锁不变量**：仅当进程新获取独占 `runtime.lock` 成为主运行时宿主（`daemon` 或 `cli_ephemeral`）时，才执行启动崩溃恢复（`RUNTIME_INTERRUPTED` 收敛与暂存区清理）；处于附着模式的 CLI **严禁**直接访问持久化存储文件或暂存目录。
   - 运行时每次启动刷新 `RuntimeInstanceInfo.epoch`（等同 `LocalIdentity.runtime_epoch`），同步生成仅存于受保护用户目录状态文件中的随机本机 IPC 认证令牌；CLI 附着时必须通过同用户校验与令牌验证。
   - 若用户显式指定了不可达的 `--ipc` / `OMNIDROP_IPC` 端点，CLI 直接返回 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`），不静默回退启动独立运行时以免误操作不同实例。
   - **附着至临时宿主（`owner_kind == cli_ephemeral`）的约束**：若另一条 CLI 命令在已有 `cli_ephemeral` 存活期间附着接入，短时只读查询（如 `status`、`device list`、`transfer view`）可正常执行；任何要求持久化托管的操作（`--detach`、`pair join --no-wait`）直接返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`）；若发起长生命周期前台命令（如 `send`、`receive`、`web create`），CLI 须在 `stderr` 明确警告当前附着的是临时宿主、其所属主命令结束时将触发 `runtime.error(RUNTIME_OWNER_SHUTTING_DOWN)` 中断本次会话，并建议改用 `omnidrop daemon start` 支撑并发 CLI 工作流（若附着瞬间该临时宿主已在排空，则按退避重探并交接锁）。
2. **工作目录路径规范化（Path Canonicalization）**：
   - 附着模式下，宿主进程（`desktop` 或 `daemon`）与 CLI 的当前工作目录相互独立。CLI 在调用 `transfer.create_and_send`、`transfer.create_draft`、`transfer.update_draft`、`transfer.accept`、`web_session.create` 或 `settings.update` 之前，**必须先基于 CLI 自身当前工作目录将所有相对文件/目录路径与接收目录解析为规范绝对路径**，并验证出站源路径可读，随后再经 IPC 发送给运行时（跨本地 IPC 直接传递相对路径将被运行时以 `INVALID_ARGUMENT` 拒绝）。
3. **标准输入（`stdin`）UTF-8 文本采集与标志互斥**：
   - `send` 仅支持通过 `stdin` 采集合法 **UTF-8 纯文本或链接载荷**（通过 `--text -`、`--link -`、显式 `-` 参数或在无文件参数且 `stdin` 非交互重定向时触发，映射为 `ItemKind = text | link`）。无论前台模式还是 `--detach` 模式，CLI **均须先将 `stdin` 完整读取缓冲至 EOF 并校验合法 UTF-8** 后再提交控制 API；若检测到非 UTF-8 二进制流，提交前即以 `INVALID_ARGUMENT`（退出码 `2`）拒绝并提示改传文件路径。
   - 严禁同时使用 `--pin-stdin` 与任何读取 `stdin` 作为发送载荷的形式（冲突时返回 `INVALID_ARGUMENT`，退出码 `2`）。
   - 在 `--detach` 模式下，CLI 在完整缓冲 `stdin` 后提交 `transfer.create_and_send(..., detach_on_disconnect = true)`，并**等待持久化宿主确认传输已进入 `offering`（或已被自动接受进入 `transferring`）后**方可调用 `runtime.detach` 退出，防止管道提前关闭导致载荷截断。
4. **前台阻塞等待 vs `--detach` 后台移交**：
   - **默认前台模式（`detach_on_disconnect = false`）**：`transfer send` 订阅 `events.subscribe` 并在前台持续跟踪传输直至终态；实时进度、速率与发送端 `Transfer.verification_code` 输出至 `stderr`。等待期间收到 `SIGINT` / `SIGTERM`（`Ctrl+C`）时，CLI 调用 `transfer.cancel(transfer_id)` 中止传输并清理未提交数据，再调用 `runtime.detach`，以退出码 `4` 退出；即便前台 CLI 异常崩溃导致本地 IPC 突然断开，宿主运行时亦会自动取消该 `client_session_id` 名下全部 `detach_on_disconnect == false` 的非终态 `Transfer`（含未提交 `draft` 与进行中传输，`TRANSFER_CANCELLED_LOCAL`）与活动 `WebSession` 并清理未提交暂存。
   - **`--detach` 后台移交模式（`detach_on_disconnect = true`）**：CLI 先校验 `RuntimeInstanceInfo.owner_kind` 必须为 `desktop` 或 `daemon`；若当前处于 `cli_ephemeral`（独立模式或附着至临时实例），立即失败并返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`），提示先启动 `omnidrop daemon start` 或打开桌面端。校验通过后，CLI 携带 `detach_on_disconnect = true` 调用 `transfer.create_and_send`（或先 `transfer.create_draft` 再 `transfer.submit_draft(..., detach_on_disconnect = true)`）；一旦传输进入 `offering`（或已被自动接受进入 `transferring`），即向 `stdout` 输出 `transfer_id` 摘要并安全 `runtime.detach` 退出（退出码 `0`）。该传输继续由持久化运行时托管，并实时呈现在桌面端主窗口活跃传输列表与系统托盘中。
5. **入站要约所有权与乐观并发协调（`claims_incoming_ui`）**：
   - 常规 CLI 命令（如 `status`、`device list`、`transfer send`、`config`、`web create --detach`、`web create --mode send_to_web` 等）在附着时一律传入 `claims_incoming_ui = false`，不介入桌面端的入站确认流程。
   - **仅当用户显式执行 `omnidrop receive`（`omnidrop transfer receive`），或在前台（未传 `--detach`）执行可接收浏览器上传的 `omnidrop web create`（`mode` 为 `receive_from_web | bidirectional`）时**，CLI 在该次调用中以 `claims_incoming_ui = true` 附着。
   - 当桌面端与 CLI 同时声明 `claims_incoming_ui = true` 时，双方在单胜者乐观锁机制下协同：若桌面端先行执行 `transfer.accept` 或 `transfer.reject`，运行时广播 `transfer.state_changed`，CLI 立即取消当前待确认提示并退出或等待下一条要约；若双方并发提交导致 CLI 收到 `STALE_OPERATION_REJECTED`（或 `INVALID_STATE_TRANSITION`），CLI 将其识别为已被另一端处理并优雅收敛，不输出误导性故障报错。
6. **宿主关闭排空与重启 `epoch` 变化**：
   - 若附着期间宿主（`desktop`、`daemon` 或 `cli_ephemeral`）进入关闭排空阶段，运行时向全部活跃事件订阅者广播 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)`，并对新的写入型控制命令与 `runtime.attach` 返回 `RUNTIME_OWNER_SHUTTING_DOWN`。CLI 收到后停止发起新变更，向 `stderr` 输出明确说明（如“本地运行时正在关闭”）并以退出码 `1` 结束（持续观察类命令如 `status --watch` 可按需提示宿主停止并退出）。
   - 若断线重连后检测到 `RuntimeInstanceInfo.epoch` 变更，CLI 必须丢弃旧 `(epoch, seq)` 游标并基于新的 `runtime.snapshot` 重建本地视图。

---

## 3. 上下文推导顺序（Context Inference Order）

当命令依赖目标设备、传输协议、接收目录、冲突策略、IPC 端点或交互模式时，CLI 严格按以下确定性优先级解析（高优先级覆盖低优先级）：

1. **显式命令行标志（Explicit Flags）**：例如 `-d` / `--device`（别名 `--to`）、`-p` / `--protocol`、`--channel`、`--receive-dir`、`--conflict`、`--ipc`、`--non-interactive`、`--json <fields>`、`-q` / `--jq`、`-t` / `--template`、`--timeout`。
2. **环境变量（Environment Variables）**：

| 环境变量 | 作用与对应标志 | 约束 |
| --- | --- | --- |
| `OMNIDROP_IPC` | 指定本地运行时 IPC 端点（对应 `--ipc`） | 指向不可达端点时直接返回 `RUNTIME_IPC_UNAVAILABLE`，不回退独立模式。 |
| `OMNIDROP_DEVICE` | 默认发送目标 `device_id` 或设备名称（对应 `-d` / `--device` / `--to`） | 名称匹配多台在线设备时，TTY 引导方向键选择，非交互模式失败（退出码 `2`）。 |
| `OMNIDROP_PROTOCOL` | 默认单次协议覆写（对应 `-p` / `--protocol`） | 仅接受 `omnidrop \| localsend \| quick_share \| airdrop`；仍须通过目标能力预检。 |
| `OMNIDROP_RECEIVE_DIR` | 默认接收目录覆写（对应 `--receive-dir`） | 须解析为合法可写的规范绝对路径，不改写持久化 `ReceiveSettings`。 |
| `OMNIDROP_PROMPT_DISABLED` | 设为 `1` / `true` 时禁用全部交互式提示（等价于 `--non-interactive`） | 缺失必填参数或确认时立即返回退出码 `2`，不阻塞等待终端输入。 |
| `NO_COLOR` / `OMNIDROP_NO_COLOR` | 设为非空值时禁用终端 ANSI 彩色输出 | 仅影响人类可读格式化，不影响 `--json` 与 TSV 输出。 |
| `OMNIDROP_PAGER` / `PAGER` | 交互式 TTY 下长列表与帮助输出使用的分页器（`OMNIDROP_PAGER` 优先于 `PAGER`） | 仅当 `stdout` 为 TTY 且未启用 `--json` / `-w` 时生效；设为空值或 `cat` 等价于禁用分页。 |

3. **当前工作目录（Current Working Directory）**：用于将相对源文件/目录路径与相对 `--receive-dir` 参数规范化为绝对路径（绝不用于隐式推测目标设备或协议）。
4. **运行时持久化默认配置（Runtime Defaults）**：回落至本地运行时的 `ReceiveSettings`（`receive_directory`、`conflict_policy`、`offer_timeout_seconds` 等）及目标设备的 `Device.preferred_protocol`。

---

## 4. 命令树与控制 API 绑定

CLI 采用统一的 `omnidrop <noun> <verb> [args] [flags]` 语法，保留高频快捷入口与全局管理命令；所有公共子命令与长标志均使用完整领域名词，避免晦涩缩写。

### 4.1 顶层命令分组与帮助版式

顶层帮助（`omnidrop --help` / `omnidrop help`）与各子命令帮助（`omnidrop help <command>` / `omnidrop <command> -h`）严格遵循统一分区版式：**`USAGE`**、**`COMMANDS`**、**`FLAGS`**、**`INHERITED FLAGS`**、**`EXAMPLES`**。顶层命令划分为三大语义分组：

```text
USAGE
  omnidrop <command> <subcommand> [flags]

CORE COMMANDS
  send:        快速向目标设备或网页会话发送文件、目录、文本或链接（transfer send 别名）
  receive:     监听并接收传入的传输要约（transfer receive 别名）
  transfer:    管理传输发送、接收、查询、取消与历史记录
  device:      发现附近多协议设备与手动探测端点
  web:         创建与管理免安装浏览器临时会话（仅 omnidrop）

TRUST & ADAPTER COMMANDS
  pair:        发起、加入与核验设备配对（仅 omnidrop）
  trust:       管理本地信任记录与公钥钉扎（仅 omnidrop）
  adapter:     查看与启停多协议互通适配器

GENERAL COMMANDS
  status:      查看本机运行时、适配器、在线设备与活跃传输总览
  daemon:      管理无界面常驻本地运行时（start / stop / status）
  config:      列出、读取与更新本机身份与接收配置（list / get / set）
  completion:  生成终端壳层自动补全脚本
  version:     输出客户端与活跃运行时版本信息
  help:        查看任意命令或子命令的标准帮助文档
```

### 4.2 继承标志（Inherited Flags）与共享短标志约定

以下继承标志适用于全部支持对应能力的子命令，短标志全局唯一无冲突：

| 继承标志 | 说明 |
| --- | --- |
| `--ipc <endpoint>` | 指定本地运行时 IPC 端点（覆盖 `OMNIDROP_IPC` 与默认端点）。 |
| `--json <fields>` | 以规范 JSON（流式命令为 NDJSON）输出指定逗号分隔字段至 `stdout`；省略 `<fields>` 或传入未知字段时向 `stderr` 打印该命令可用字段名清单并返回退出码 `2`（详见第 5.3 节）。 |
| `-q, --jq <expr>` | 使用内建 JSON 查询表达式过滤/投影 `--json` 输出；必须与 `--json <fields>` 同用，不可与 `-t/--template` 同用（否则退出码 `2`）。 |
| `-t, --template <tpl>` | 使用内建模板格式化表达式渲染 `--json` 输出；必须与 `--json <fields>` 同用，不可与 `-q/--jq` 同用（否则退出码 `2`）。 |
| `--non-interactive` | 禁用全部交互式选择与确认提示（等价于 `OMNIDROP_PROMPT_DISABLED=1`），缺参时以退出码 `2` 快速失败。 |
| `--quiet` | 抑制 `stderr` 的非必要进度与信息提示（保留错误、可用字段清单与必需的核验码/确认告警）。 |
| `-h, --help` | 按标准版式输出命令帮助信息至 `stdout` 并以 `0` 退出。 |

跨域共享领域标志在全部命令组保持一致语义与短标志绑定：

| 共享标志 | 适用命令 | 语义 |
| --- | --- | --- |
| `-d, --device <id_or_name>`（长别名 `--to`） | `transfer send` / `send` | 指定发送目标 `device_id` 或在线设备名称（保留 `-t` 专用于 `--template` 避免冲突）。 |
| `-p, --protocol <kind>` | `transfer send`、`device list` | 指定目标协议覆写或协议过滤（`omnidrop \| localsend \| quick_share \| airdrop`）。 |
| `-L, --limit <n>` | `transfer list`、`device list` | 限制单次返回的最大条目数（正整数）。 |
| `-w, --watch` | `status`、`device list`、`transfer view`、`transfer receive` | 持续订阅运行时事件流实时刷新或流式输出变更。 |
| `-y, --yes` | `transfer receive`、`transfer clear`、`trust set`、`trust remove` | 显式确认高风险或入站单次操作（非交互模式必需）。 |
| `-f, --force` | `daemon stop`、`adapter disable` | 强制执行存在在途传输/活跃会话时的中止与关闭操作。 |

### 4.3 通用命令与快捷别名（General & Shortcut Commands）

| 命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `omnidrop status` | `[-w, --watch]` | `runtime.info`、`identity.get`、`settings.get`、`adapter.list`、`discovery.list_devices`、`transfer.list`、`web_session.list`；`-w/--watch` 追加 `events.subscribe` | 汇总本机身份摘要、运行时宿主信息（`owner_kind`、`pid`、`epoch`、`attached_clients`）、协议适配器状态、在线设备数、活跃传输与网页会话。`-w/--watch` 持续流式输出事件变更（`--json <fields>` 下逐行输出 NDJSON）。 |
| `omnidrop config list` | — | `identity.get`、`settings.get` | 列出本机全部生效配置键与当前值（映射 `LocalIdentity.display_name`、`ReceiveSettings` 各字段及 `protocol_configs`）；非 TTY 管道下自动输出为两列 TSV（`key<TAB>value`）。对支持 PIN 的协议仅输出只读 `pin_configured`，**严禁**回显明文 PIN 或哈希。 |
| `omnidrop config get` | `<key>` | `identity.get`、`settings.get` | 读取指定配置键的当前值并直接输出至 `stdout`；未知配置键返回 `INVALID_ARGUMENT`（退出码 `2`）。对支持 PIN 的协议仅允许读取 `protocol.<kind>.pin_configured`，**严禁**回显明文 PIN 或哈希。 |
| `omnidrop config set` | `<key> <value>` / `[--pin-stdin]` / `[--unset]` | `identity.update_display_name`、`settings.update` | 修改本机展示名或 `ReceiveSettings`（如 `display_name`、`auto_accept_policy`、`conflict_policy`、`receive_directory`、`discoverable`、`allow_encrypted_relay`、`relay_endpoint`、`allow_web_sessions`、`offer_timeout_seconds`、`max_auto_accept_bytes`、`keep_history_limit`、`protocol.<kind>.enabled`、`protocol.<kind>.require_pin`、`protocol.<kind>.pin`）。设置 `receive_directory` 前规范化为绝对路径；设置接收 PIN 时优先引导交互遮蔽输入或 `--pin-stdin`（避免参数暴露在进程列表中），`omnidrop` 禁用返回 `INVALID_ARGUMENT`。 |
| `omnidrop daemon start` | `[--foreground]` | 直接获取独占 `runtime.lock`（`owner_kind = daemon`）+ `discovery.start` | 永不附着至既有运行时；启动无界面常驻运行时并暴露本地 IPC 端点。默认后台化并在 IPC 就绪后返回 `0`，`--foreground` 在前台阻塞运行便于系统服务托管。若 `desktop`、`daemon` 或 `cli_ephemeral` 已持有 `runtime.lock`，直接返回 `RUNTIME_LOCK_BUSY`（退出码 `5`）。 |
| `omnidrop daemon stop` | `[-f, --force]` | `runtime.info`、`transfer.list`、`web_session.list`、`runtime.shutdown(force?)` | 仅探测本地 IPC（绝不启动 `cli_ephemeral`）：若无可达宿主则返回 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`）；若当前宿主 `owner_kind != daemon`（如 `desktop` 或 `cli_ephemeral`），运行时拒绝越权关闭并返回 `INVALID_STATE_TRANSITION`（退出码 `2`，提示在桌面端退出或等待临时命令结束）；若 `daemon` 存在非终态 `Transfer` 或活跃 `WebSession`，TTY 下提示确认后再调用 `runtime.shutdown(force = true)`，非交互模式须显式传入 `-f/--force`（否则 `runtime.shutdown(force = false)` 返回 `INVALID_STATE_TRANSITION`，退出码 `2`）。成功后触发宿主排空并释放 `runtime.lock`。 |
| `omnidrop daemon status` | — | `runtime.info` | 仅探测本地 IPC（绝不启动 `cli_ephemeral`）并输出 `owner_kind`、`pid`、`epoch`、`started_at`、`attached_clients`、`ipc_endpoint`；无活跃运行时输出未运行摘要并返回退出码 `1`。 |
| `omnidrop completion` | `<shell>` | 无（纯本地静态生成） | 向 `stdout` 输出主流终端壳层的补全定义脚本，不连接运行时或获取 `runtime.lock`。 |
| `omnidrop version` | — | 可选 `runtime.info` | 输出 CLI 版本与兼容协议版本；若存在可达运行时，附加输出宿主 `owner_kind` 与 `epoch`（不启动 `cli_ephemeral`）。 |
| `omnidrop help` | `[command...]` | 无（纯本地静态生成） | 按统一 `USAGE / COMMANDS / FLAGS / INHERITED FLAGS / EXAMPLES` 版式输出指定命令帮助（TTY 长文档支持分页器），不连接运行时或获取 `runtime.lock`。 |
| `omnidrop send` | 同 `transfer send` | 同 `transfer send` | `omnidrop transfer send` 的一等快捷别名，参数、输出与退出码完全一致。 |
| `omnidrop receive` | 同 `transfer receive` | 同 `transfer receive` | `omnidrop transfer receive` 的一等快捷别名，参数、输出与退出码完全一致。 |

### 4.4 `device` — 设备发现与主动探测

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `device list` | `[--include-offline-trusted]` `[-p, --protocol <kind>]` `[-L, --limit <n>]` `[--refresh]` `[-w, --watch]` `[--wait <seconds>]` | `discovery.list_devices(include_offline_trusted?)`、`discovery.refresh`；独立模式下先 `discovery.start`；`-w/--watch` 追加 `events.subscribe`（`device.discovered`、`device.updated`、`device.lost`） | 列出经运行时确定性去重聚合后的在线设备（展示 `device_id`、`display_name`、`device_kind`、`supported_protocols` 并标注 `preferred_protocol`、`available_channels`、`trust_level` 及 `key_mismatch` 告警）。`-p/--protocol` 按支持该协议的端点过滤；`-L/--limit` 限制输出条数；独立模式下默认等待短发现窗口（可用 `--wait` 调整）以便捕获局域网/近场宣告；非 TTY 管道输出为无表头 TSV。 |
| `device probe` | `<host:port>` `[--expected-device-id <id>]` | `discovery.probe_endpoint(host, port, expected_device_id?)` | 仅针对 OmniDrop 协议（`omnidrop`）主动探测指定端点并验证身份签名。若对端协议不兼容返回 `ADAPTER_PROTOCOL_INCOMPATIBLE`（退出码 `2`）；若触发已钉扎公钥冲突，向 `stderr` 并排输出 `pinned_fingerprint` 与 `observed_fingerprint` 并返回 `TRUST_KEY_MISMATCH`（退出码 `3`），严禁自动重置或静默回退。 |

### 4.5 `adapter` — 多协议适配器管理

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `adapter list` | `[--verbose]` | `adapter.list`（`--verbose` 追加 `transport.get_capabilities`） | 列出全部四类协议适配器（`omnidrop`、`localsend`、`quick_share`、`airdrop`）的实时 `enabled`、`status`、`direction_support`、`status_reason_code` 与 `ProtocolAdapterCapabilities` 能力摘要（非 TTY 输出为无表头 TSV）。 |
| `adapter enable` | `<protocol>` | `adapter.set_enabled(protocol, enabled = true)` | 启用指定第三方协议适配器并持久化至 `ReceiveSettings.protocol_configs`。若宿主机不支持（`status == unsupported`），返回 `ADAPTER_UNSUPPORTED_ON_HOST`（退出码 `2`）。 |
| `adapter disable` | `<protocol>` `[-f, --force]` | `transfer.list`、`adapter.set_enabled(protocol, enabled = false)` | 停用指定第三方协议适配器。尝试停用 `omnidrop` 返回 `INVALID_ARGUMENT`（退出码 `2`）；通过 `transfer.list` 检测到该协议当前存在在途传输时，停用会立即中止并收敛为 `cancelled`（`TRANSFER_CANCELLED_LOCAL`），TTY 下须二次确认，非交互模式需显式 `-f/--force`（否则退出码 `2`）。 |

### 4.6 `trust` — 设备信任与公钥钉扎（仅 `omnidrop`）

> **协议作用域硬约束**：本组全部子命令严格限定于具备 `omnidrop` 身份的设备（`supports_trust_pinning == true`）。对仅通过第三方协议发现的设备调用返回 `ADAPTER_CAPABILITY_UNSUPPORTED`（退出码 `2`）；对 `web_guest` 调用返回 `INVALID_ARGUMENT`（退出码 `2`）。

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `trust list` | `[--level <untrusted\|trusted\|blocked>]` | `trust.list(trust_level?)` | 列出本地持久化的 `omnidrop` `TrustRecord`（含 `device_id`、`display_name_snapshot`、`trust_level`、`key_fingerprint`、`paired_via`、`last_verified_at`；非 TTY 输出为无表头 TSV）。 |
| `trust set` | `<device_id> <untrusted\|trusted\|blocked>` `[--reset-key-pinning --expected-public-key <key>]` `[-y, --yes]` | `trust.set_level(device_id, trust_level, reset_key_pinning?, expected_public_key?)` | 更新设备信任级别。设为 `blocked` 会立即中止该设备在途 `omnidrop` 传输（`TRUST_PEER_BLOCKED`）；在密钥冲突状态下执行 `--reset-key-pinning` 必须显式携带观测到的 `--expected-public-key` 并在 TTY 二次确认（或非交互传入 `-y/--yes`），观测锚点变化时返回 `STALE_OPERATION_REJECTED`（退出码 `5`）。 |
| `trust remove` | `<device_id>` `[-y, --yes]` | `trust.remove(device_id)` | 删除 `omnidrop` 设备的 `TrustRecord` 与公钥钉扎；非交互模式需 `-y/--yes`（否则退出码 `2`）。 |

### 4.7 `pair` — 设备配对与 SAS 核验（仅 `omnidrop`）

> **协议作用域硬约束**：配对仅适用于 `omnidrop` 协议；对纯第三方协议设备调用 `pair join <device_id>` 返回 `ADAPTER_CAPABILITY_UNSUPPORTED`（退出码 `2`）。

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `pair create` | `[--allow-relay]` `[--ttl <seconds>]` `[--no-qr]` | `pairing.create_invitation(allow_relay?, ttl_seconds?)` + `events.subscribe`（`pairing.requested`、`pairing.completed`、`pairing.failed`）+ `pairing.confirm` / `pairing.reject` | 生成一次性配对邀请；在 TTY 且未传 `--no-qr` 时向 `stderr` 渲染文本二维码与倒计时，向 `stdout` 输出 `pairing_code` / `pairing_id`（`--json <fields>` 时输出结构化邀请信息；严禁将 `qr_payload` 写入持久化日志）。阻塞等待对端接入后，在 `stderr` 醒目显示 `sas_code` 与 `key_fingerprint` 引导核对并提交确认或拒绝。 |
| `pair join` | `<code-or-qr-or-device-id>` `[--no-wait]` | `pairing.join(qr_payload \| pairing_code \| peer_device_id)` + 可选 `pairing.confirm` / `pairing.reject` | 解析配对码/二维码载荷或直连局域网 `omnidrop` 设备完成临时 ECDH 握手，在 `stderr` 展示 `sas_code` 与 `key_fingerprint`。交互式 TTY 默认引导就地确认（`pairing.confirm`）或拒绝（`pairing.reject`）；指定 `--no-wait`（跨调用两步确认）仅允许在持久化宿主（`desktop \| daemon`）下使用，输出 `{ pairing_id, peer_device, key_fingerprint, sas_code, expires_at }` 至 `stdout` 供后续 `pair confirm / reject` 调用——若当前为 `cli_ephemeral`（易失 `pairing_id` 随退出销毁），立即拒绝并返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`）。 |
| `pair confirm` | `<pairing_id>` `--fingerprint <expected_key_fingerprint>` | `pairing.confirm(pairing_id, expected_key_fingerprint)` | 校验 `pairing_id` 与指纹锚点无过期（失配返回 `STALE_OPERATION_REJECTED` / 退出码 `5`）后完成配对并写入 `TrustRecord(trusted)`。 |
| `pair reject` | `<pairing_id>` `[--reason <text>]` | `pairing.reject(pairing_id, reason?)` | 拒绝或取消进行中的配对请求（幂等）。 |

### 4.8 `transfer` — 传输发送、接收与历史管理

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `transfer send`（别名 `send`） | `[paths...]` `[-d, --device <device_id_or_name> \| --to <device_id_or_name> \| --web-session <session_id>]` `[--text <content\|->] [--link <url\|->] [--clipboard]` `[-p, --protocol <kind>]` `[--channel <kind>]` `[--pin <pin> \| --pin-stdin]` `[--detach]` `[--timeout <seconds>]` | （独立模式先 `discovery.start`）规范化本地路径 -> `transfer.create_and_send`（或需交互补充目标/PIN 重试时经 `transfer.create_draft` + `transfer.submit_draft(..., detach_on_disconnect?)`）+ `events.subscribe`（`transfer.state_changed`、`transfer.progress`、`transfer.completed`、`trust.key_mismatch`）+ `transfer.cancel` | **载荷与 `stdin` 约束**：支持混合传入多个文件/目录路径、`--text`、`--link`、`stdin` 管道或 `--clipboard` 单次剪贴板快照（标记 `is_clipboard_snapshot = true`）。`stdin` 仅接受合法 UTF-8 文本/链接并始终完整读至 EOF 后校验提交（非 UTF-8 二进制流返回 `INVALID_ARGUMENT` / 退出码 `2`，提示改传文件路径；与 `--pin-stdin` 同时使用时返回 `INVALID_ARGUMENT` / 退出码 `2`）。<br>**目标引导与协议路由**：在交互式 TTY 下省略 `-d/--device`（例如直接执行 `omnidrop send ./file.pdf`）时，在 `stderr` 启动方向键交互列表供从在线/已信任设备中选取目标；默认选用目标 `Device.preferred_protocol`（有 `omnidrop` 时恒优先）；`-p/--protocol` 仅覆写本次传输，发送前严格执行 `ProtocolAdapterCapabilities` 预检（如向不支持目录的 `quick_share`/`airdrop` 发目录或向 `airdrop` 发纯文本直接失败返回 `ADAPTER_CAPABILITY_UNSUPPORTED`，退出码 `2`），**严禁**从失败的 `omnidrop` 静默降级至第三方协议。<br>**PIN 与短核验码**：优先推荐交互遮蔽提示或 `--pin-stdin`（避免 `--pin` 暴露在操作系统进程列表中）。遇 `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID` 时，TTY 在 `stderr` 提示遮蔽输入 PIN 并重试提交同一草稿，非交互模式退出码 `3`；进入 `waiting_acceptance` 若 `transfer.state_changed` 携带非空 `Transfer.verification_code`（如 `quick_share`），在 `stderr` 醒目打印核验码供双端屏幕比对。<br>**前台等待与 `--detach`**：默认前台（`detach_on_disconnect = false`）输出进度至 `stderr`，`Ctrl+C` 调用 `transfer.cancel` 并退出码 `4`（进程异常断连亦由宿主自动取消并清理）；`--detach`（`detach_on_disconnect = true`）须附着于 `desktop \| daemon`（否则 `RUNTIME_DETACH_UNSUPPORTED` / 退出码 `2`），完整读完 `stdin` 且确认传输进入 `offering`/`transferring` 后向 `stdout` 输出 `transfer_id` 即 `runtime.detach` 返回 `0`。 |
| `transfer receive`（别名 `receive`） | `[--transfer-id <id>]` `[--receive-dir <dir>]` `[--conflict <auto_rename\|overwrite\|skip>]` `[--once \| -w, --watch]` `[-y, --yes]` `[--verify-code <code>]` `[--fail-on-skip]` `[--timeout <seconds>]` | `runtime.attach(client_kind = cli, claims_incoming_ui = true)` +（独立模式 `discovery.start`）+ `events.subscribe`（`runtime.snapshot`、`transfer.offer_received`、`transfer.state_changed`、`transfer.progress`、`transfer.completed`）+ 可选 `transfer.get` + `transfer.accept` / `transfer.reject` / `transfer.cancel` | **接收监听与单次覆写**：默认 `--once` 完成单次入站接收即退出，`-w/--watch` 持续监听后续入站传输；指定 `--transfer-id` 时先经 `transfer.get` / `runtime.snapshot` 定位既有 `waiting_acceptance` 要约；`--receive-dir`（规范化为绝对路径）与 `--conflict` 仅覆写本次传输而不改写 `ReceiveSettings`。<br>**第三方强制人工确认与 `-y/--yes` 边界**：所有 `protocol != omnidrop` 入站要约均进入 `waiting_acceptance`（永不触发 `trusted_only` 自动接收）。TTY 在 `stderr` 展示发送方、`protocol`、`channel`、条目摘要、总字节数与倒计时并交互确认；若携带 `verification_code`（如 `quick_share`），展示核验码并要求用户确认一致后再传入 `verification_code_confirmed = true`。非交互模式缺少 `-y/--yes`（或存在 `verification_code` 但缺少 `--verify-code`）时立即失败（退出码 `2`）；若提供的 `--verify-code <code>` 与要约 `verification_code` 不匹配，CLI 拒绝调用 `transfer.accept` 并以退出码 `3` 失败；传入 `-y/--yes` 仅代表本次 `receive` 调用的显式单次同意，**绝不修改持久化 `ReceiveSettings.auto_accept_policy`**。<br>**并发桌面协同**：若桌面端先行决策导致 `transfer.state_changed` 或 `STALE_OPERATION_REJECTED`，CLI 优雅关闭当前提示并同步状态，不误报致命故障。<br>**完成输出**：收到 `transfer.completed` 后向 `stdout` 输出已提交条目清单（`final_path`、`conflict_resolution` 或 `inline_text`）；默认因 `ConflictPolicy = skip` 跳过同名文件时仍正常返回 `0`，指定 `--fail-on-skip` 且存在 `STORAGE_CONFLICT_SKIPPED` 时返回退出码 `5`。 |
| `transfer list` | `[--direction <outgoing\|incoming>]` `[--state <states>]` `[--active]` `[-L, --limit <n>]` `[--cursor <c>]` | `transfer.list(direction?, states[]?, limit?, cursor?)` | 分页列出活动与历史传输摘要（含 `transfer_id`、`direction`、`state`、`protocol`、`channel`、`peer_display_name`、`item_count`、`total_bytes`、`error_code`）。`--active` 等价于筛选全部非终态；`-L/--limit` 控制单页条数；非 TTY 管道自动输出无表头 TSV。 |
| `transfer view` | `<transfer_id>` `[-w, --watch]` | `transfer.get(transfer_id)`；`-w/--watch` 追加 `events.subscribe`（`transfer.state_changed`、`transfer.progress`、`transfer.completed`） | 查看单次传输完整元数据、当前 `verification_code`（仅 `waiting_acceptance` 期间有效）及全部 `TransferItem[]` 明细（`item_id`、`kind`、`name`、`size_bytes`、`final_path`、`conflict_resolution`、`inline_text`、`is_clipboard_snapshot`）。传入 `-w/--watch` 时持续跟踪该传输的实时进度与状态变化直至进入终态（适用于观测桌面端或先前 `--detach` 发起的后台传输；仅只读观测，`Ctrl+C` 停止观察并返回 `4`，**不取消**被观察传输）。 |
| `transfer cancel` | `<transfer_id>` | `transfer.cancel(transfer_id)` | 取消未终结传输（含桌面端或先前 `--detach` 发起的活跃传输）；对已处于 `cancelled` 的传输幂等返回 `0`，对已 `completed` 传输返回 `INVALID_STATE_TRANSITION`（退出码 `2`）。 |
| `transfer clear` | `[--transfer-id <id> \| --before <timestamp>]` `[-y, --yes]` | `transfer.delete_history(transfer_id)` 或 `transfer.clear_history(before_timestamp?)` | 删除单条或批量清空已终结历史记录（活动传输返回 `INVALID_STATE_TRANSITION`）。确认文案明确告知**不会删除磁盘上已保存的文件**；非交互模式需 `-y/--yes`（否则退出码 `2`）。 |

### 4.9 `web` — 免安装网页会话管理（仅 `omnidrop`）

> **协议作用域硬约束**：`web` 命令组严格锁定为 OmniDrop 协议（`omnidrop`，`supports_web_session == true`）；若本地配置 `allow_web_sessions == false`，拒绝并返回 `TRANSFER_REJECTED_BY_POLICY`（退出码 `4`）。

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `web create` | `[--mode <receive_from_web\|send_to_web\|bidirectional>]` `[paths...]` `[--text <content>]` `[--link <url>]` `[--channel <web_local\|web_relay>]` `[--max-transfers <n>]` `[--ttl <seconds>]` `[--no-qr]` `[--detach]` | `runtime.attach(client_kind = cli, claims_incoming_ui)` + 规范化本地路径 + 可选 `transfer.create_draft(..., detach_on_disconnect?)` -> `web_session.create(..., detach_on_disconnect?)` + `events.subscribe`（`web_session.updated`、`transfer.*`）+ `web_session.approve_peer` / `web_session.reject_peer` / `web_session.close` | 创建临时网页会话（默认 `bidirectional`，传入预置路径/文本时默认 `send_to_web`）。向 `stdout` 输出 `session_id`、`access_url`、`pairing_code`、`channel` 与 `expires_at`（TTY 且未传 `--no-qr` 时在 `stderr` 渲染二维码；严禁将 `qr_payload` 写入持久化日志）。<br>**前台模式（`detach_on_disconnect = false`）**：当 `mode` 为 `receive_from_web \| bidirectional` 时以 `claims_incoming_ui = true` 附着（`send_to_web` 传 `false`）；前台监听 `pending_peer` 并交互审批接入与后续入站传输，`Ctrl+C` 调用 `web_session.close` 并退出码 `4`（进程异常断连亦由宿主自动关闭会话并清理未提交草稿）。<br>**后台移交模式（`--detach`）**：仅附着于 `desktop \| daemon` 时有效（否则 `RUNTIME_DETACH_UNSUPPORTED` / 退出码 `2`），以 `claims_incoming_ui = false` 附着并传入 `detach_on_disconnect = true` 创建会话（及预绑定的 `preset_transfer_id` 草稿），使会话与预置草稿在 `runtime.detach` 后继续由持久化宿主托管，CLI 立即返回 `0`，后续审批由桌面端或 `web approve / reject / close` 完成。 |
| `web approve` | `<session_id> <pending_peer_id>` | `web_session.approve_peer(session_id, pending_peer_id)` | 批准待接入浏览器访客进入 `paired`（自动触发预置草稿进入 `offering`）；锚点过期返回 `STALE_OPERATION_REJECTED`（退出码 `5`）。 |
| `web reject` | `<session_id> <pending_peer_id>` | `web_session.reject_peer(session_id, pending_peer_id)` | 拒绝待接入浏览器访客并断开其连接。 |
| `web close` | `<session_id>` | `web_session.close(session_id)` | 立即关闭会话、吊销一次性令牌并中止该会话上未完成的传输（幂等）。 |
| `web list` | `[--include-closed]` | `web_session.list(include_closed?)` | 列出当前活动或近期结束的网页会话摘要（非 TTY 输出为无表头 TSV）。 |

---

## 5. 双模交互、流纪律与结构化输出契约

### 5.1 交互式终端（TTY）与非 TTY 管道模式对比

| 维度 | 交互式终端（Interactive TTY） | 非 TTY（管道/重定向） / `--non-interactive` / `OMNIDROP_PROMPT_DISABLED=1` |
| --- | --- | --- |
| **颜色与动画** | 启用语义彩色徽章（遵循 `NO_COLOR` / `OMNIDROP_NO_COLOR`）与 `stderr` 动态进度条/旋转指示器。 | 彻底禁用 ANSI 转义色码、动态进度条与清行控制符。 |
| **缺失参数与交互引导** | 如执行 `omnidrop send ./file.pdf` 省略 `-d/--device` 时，在 `stderr` 启动方向键交互列表供选取在线/已信任设备；遇 `ADAPTER_PIN_REQUIRED` 提示遮蔽输入 PIN。 | 自动禁用一切交互询问：立即以退出码 `2` 快速失败（缺少目标、目标名称歧义或缺少必需选项）或 `3`（缺少 PIN）。 |
| **高风险 / 入站确认** | 在 `stderr` 展示完整摘要并要求显式按键确认（默认安全项 `N`）；展示 SAS 与 `verification_code` 供核对。 | 绝不阻塞等待终端输入：缺失 `-y/--yes`、`-f/--force`、`--expected-public-key` 或 `--verify-code` 时立即返回退出码 `2`。 |
| **列表与人类可读输出** | 带列标题、语义配色与自适应列宽的对齐表格，以及易读字节单位；长列表与帮助文档经 `OMNIDROP_PAGER` / `PAGER` 分页浏览。 | `stdout` 被管道或重定向时，列表类命令（`device list`、`adapter list`、`trust list`、`transfer list`、`web list`、`config list`）自动切换为**无表头、无色彩、无列截断的制表符分隔值（TSV）**，并自动关闭分页器，无需 `--json` 即可直接对接管道处理。 |

### 5.2 严格流分离（Stream Discipline）

- **`stdout`（主数据流）**：仅写入命令的结构化结果或主载荷——包括设备/传输/信任/适配器/配置列表（TTY 表格或非 TTY TSV）、单条详情、`--detach` 返回的 `transfer_id` / `session_id`、接收到的纯文本/文件路径清单、`--json <fields>`（含 `-q/--jq` 与 `-t/--template` 渲染结果）JSON/NDJSON 输出、帮助文本、补全脚本与版本信息。任何进度刷新、等待提示、二维码、核验码、可用字段提示或错误文本**严禁污染 `stdout`**。
- **`stderr`（交互与诊断流）**：承载实时进度百分比与速率 `bytes_per_second`、方向键交互列表与确认提示、二维码、配对 `sas_code`、发送/接收端 `Transfer.verification_code`、`--json` 缺失或非法字段时的可用字段名清单、`runtime.warning` 非致命告警与错误详情。

### 5.3 结构化输出三件套（`--json <fields>` · `-q/--jq` · `-t/--template`）与 NDJSON

1. **显式字段契约（`--json <fields>`）**：
   - `--json` **必须**携带以逗号分隔的规范顶层字段列表（如 `--json transfer_id,state,protocol,total_bytes`），键名严格沿用 [core.md](../core.md) 与 [protocol.md](../protocol.md) 的规范字段名（数组输出逐元素投影）。
   - 若调用 `--json` 时未提供字段参数，或包含该命令不支持的字段名，CLI **严禁**静默倾倒完整未约束结构，而必须向 `stderr` 打印该命令全部可用 JSON 字段名清单并以退出码 `2` 失败，确保脚本显式声明依赖且可自发现。
2. **内建查询过滤（`-q, --jq <expr>`）**：
   - 仅允许与 `--json <fields>` 组合使用（未传 `--json` 时立即以退出码 `2` 失败）；通过内建 JSON 查询表达式对输出结果执行过滤、映射或提取，将最终结果写至 `stdout`。
3. **内建模板渲染（`-t, --template <tpl>`）**：
   - 仅允许与 `--json <fields>` 组合使用（未传 `--json` 时立即以退出码 `2` 失败）；通过内建模板格式化表达式将 JSON 字段渲染为自定义文本输出至 `stdout`。
   - `-q, --jq` 与 `-t, --template` 互斥，同时传入返回退出码 `2`。
4. **流式 NDJSON**：`status -w --json <fields>`、`device list -w --json <fields>`、`transfer view <id> -w --json <fields>`、`transfer send --json <fields>`（前台模式）与 `transfer receive -w --json <fields>` 按行输出独立合法的 JSON 对象（NDJSON），每条事件行立即刷新缓冲，保留事件信封字段 `{ epoch, seq, timestamp, event, payload }`；命令结束时（如 `transfer send --json`）输出最终终态 `Transfer` 摘要行；配合 `-q/--jq` 或 `-t/--template` 时逐行应用过滤或渲染。
5. **结构化错误输出**：启用 `--json` 且命令失败（非参数缺字段引导错误）时，向 `stderr` 输出单一合法 JSON 错误对象 `{ error_code, message, retryable, details, exit_code }`，`stdout` 保持为空（或仅保留失败前已完整刷出的合法 NDJSON 行）。
6. **敏感凭据零泄漏**：无论采用默认输出、TSV 还是 `--json` / `-q` / `-t`，CLI 严禁向 `stdout`、`stderr` 或任何本地日志输出 `private_key_ref`、长期私钥、会话密钥、`session_secret_ref`、本地接收 PIN 原文/哈希或本地 IPC 认证令牌。

---

## 6. 语义化退出码（Semantic Exit Codes）

所有 CLI 命令共享以下稳定退出码表，供脚本与自动化流水线无歧义分支：

| 退出码 | 类别 | 触发条件与映射规范错误码 |
| --- | --- | --- |
| `0` | 成功 | 命令正常完成；`--detach` 成功移交持久化运行时；幂等取消/关闭；`receive` 并发场景下要约已被桌面端正常处理。 |
| `1` | 运行时、网络、存储或协议传输失败 | `NETWORK_UNREACHABLE`、`CONNECTION_REFUSED`、`CONNECTION_RESET`、`PEER_OFFLINE`、`PEER_NOT_FOUND`、`DISCOVERY_UNAVAILABLE`、`RELAY_UNREACHABLE`、`RELAY_ROOM_NOT_FOUND`、`RELAY_ROOM_FULL`、`RELAY_ROOM_EXPIRED`、`RELAY_RATE_LIMITED`、`RELAY_PAYLOAD_LIMIT_EXCEEDED`、`STORAGE_PATH_NOT_WRITABLE`、`STORAGE_INSUFFICIENT_SPACE`、`STORAGE_IO_ERROR`、`STORAGE_ITEM_NOT_FOUND`、`PATH_TRAVERSAL_REJECTED`、`PATH_SYMLINK_REJECTED`、`PATH_INVALID_NAME`、`PROTOCOL_VERSION_UNSUPPORTED`、`PROTOCOL_MALFORMED_FRAME`、`MANIFEST_LIMIT_EXCEEDED`、`INTEGRITY_HASH_MISMATCH`、`INTEGRITY_SIZE_MISMATCH`、`TRANSFER_NOT_FOUND`、`WEB_SESSION_NOT_FOUND`、`RUNTIME_INTERRUPTED`、`RUNTIME_IPC_UNAVAILABLE`、`RUNTIME_OWNER_SHUTTING_DOWN`、`INTERNAL_ERROR`；以及 `daemon status` 检测到无运行宿主。 |
| `2` | 用法、参数、非交互缺参或能力不支持 | 命令行语法/未知标志/`--json` 省略 `<fields>` 或指定未知字段（向 `stderr` 输出可用字段名清单）/未传 `--json` 单独使用 `-q/--jq` 或 `-t/--template`（或两者同用）；非 TTY / `--non-interactive` / `OMNIDROP_PROMPT_DISABLED=1` 下缺少必填参数、目标名称歧义或缺少 `-y/--yes` / `-f/--force` / `--verify-code` / `--expected-public-key`；`INVALID_ARGUMENT`、`INVALID_STATE_TRANSITION`、`CHANNEL_UNAVAILABLE`、`ADAPTER_UNSUPPORTED_ON_HOST`、`ADAPTER_DISABLED_BY_USER`、`ADAPTER_CAPABILITY_UNSUPPORTED`、`ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`、`ADAPTER_PROTOCOL_INCOMPATIBLE`、`RUNTIME_DETACH_UNSUPPORTED`；尝试通过 `daemon stop` 终止 `desktop` 或 `cli_ephemeral` 宿主。 |
| `3` | 认证、权限、信任、PIN 或密钥失配 | `DISCOVERY_PERMISSION_DENIED`、`TRUST_KEY_MISMATCH`、`TRUST_PEER_BLOCKED`、`AUTH_HANDSHAKE_FAILED`、`PAIRING_INVALID_PAYLOAD`、`PAIRING_CODE_EXPIRED`、`PAIRING_VERIFICATION_FAILED`、`WEB_SESSION_TOKEN_INVALID`、`WEB_SESSION_NOT_APPROVED`、`ADAPTER_PIN_REQUIRED`、`ADAPTER_PIN_INVALID`、`RELAY_DISABLED_BY_POLICY`、`RATE_LIMITED`；以及 `transfer receive --verify-code` 核验码与入站要约不匹配。 |
| `4` | 取消或被拒绝 | 前台传输/等待期间收到 `SIGINT` / `SIGTERM`（`Ctrl+C`）；`TRANSFER_CANCELLED_LOCAL`、`TRANSFER_CANCELLED_REMOTE`、`TRANSFER_REJECTED_BY_USER`、`TRANSFER_REJECTED_BY_POLICY`、`PAIRING_REJECTED_BY_USER`。 |
| `5` | 冲突或过期状态拒绝 | `STALE_OPERATION_REJECTED`（非并发 `receive` 自动收敛场景）、`RUNTIME_LOCK_BUSY`、`STORAGE_CONFLICT_SKIPPED`（当调用方显式指定 `--fail-on-skip` 且存在被跳过条目时）。 |
| `6` | 超时 | `TIMEOUT_HANDSHAKE`、`TIMEOUT_OFFER_EXPIRED`、`TIMEOUT_TRANSFER_IDLE`、`TIMEOUT_WEB_SESSION_EXPIRED`，以及达到命令显式 `--timeout` 等待上限。 |

---

## 7. 设计取舍（Why Not）

- **为什么优先附着已有本地运行时，而不是让 CLI 独立占用第二个端口运行？（Why Attach-First Instead of an Independent Second Port）**  
  同机启动第二个独立运行时会造成设备身份重复广播、固定协议端口与近场无线电（BLE / Wi-Fi Direct）资源竞争、持久化存储与暂存区恢复冲突，并割裂桌面端与 CLI 的活跃传输视图。通过排他运行时锁与本地 IPC 附着共享单实例，既彻底消除资源冲突，又让 `--detach` 后台任务无缝显示在桌面端。
- **为什么独立模式（`cli_ephemeral`）禁止使用 `--detach`？（Why `--detach` Is Disallowed in Standalone Mode）**  
  独立模式下运行时引擎随当前 CLI 进程退出而结束；若允许 `--detach`，要么传输会在进程退出瞬间中断（`RUNTIME_INTERRUPTED`），要么 CLI 必须隐式派生难以感知生命周期的孤立后台进程。明确要求 `--detach` 仅在附着于 `desktop` 或 `daemon` 时可用（否则返回 `RUNTIME_DETACH_UNSUPPORTED` / 退出码 `2`），让常驻后台行为始终显式可控。
- **为什么 `omnidrop receive --yes` 绝不修改持久化 `ReceiveSettings.auto_accept_policy`？（Why `omnidrop receive` Never Mutates Persistent `AutoAcceptPolicy`）**  
  在单次终端命令中传入 `--yes` 仅代表用户针对本次接收窗口的显式授权；若顺带修改持久化策略，会在命令结束后意外留下长期自动接收风险，且违背第三方协议严禁自动接收的安全基线。将 `--yes` 的生效边界严格限定于当前 `receive` 调用（并在存在 `verification_code` 时要求显式 `--verify-code`），兼顾自动化脚本便利与系统安全。
- **为什么 `--json` 强制显式指定 `<fields>`（缺省时打印可用字段并退出码 `2`），而非默认倾倒全量对象？（Why Explicit `--json <fields>` Instead of Implicit Full Dumps）**  
  默认全量输出容易让外部脚本隐式耦合到未承诺的嵌套或易变字段，并拉取不必要的大对象载荷。强制显式声明字段并在省略或拼写错误时向 `stderr` 自发现列出全部可用字段，配合 `-q/--jq` 查询与 `-t/--template` 渲染，使脚本依赖清晰稳定且零文档切换成本。

---

## 8. 未决问题（Open Questions）

- **独立模式下设备发现默认等待窗口时长**：未运行 `desktop` / `daemon` 时执行 `omnidrop device list` 或按名称调用 `omnidrop send --device <name>`，临时启动 `cli_ephemeral` 后的默认局域网/近场发现等待时间（如 2 秒或 3 秒）及提前命中即返回的策略，待实机局域网与近场发现延迟基准测试后确定。
- **动态 Shell 补全是否探测本地 IPC**：`omnidrop completion` 生成的补全脚本默认静态补全子命令与标志；是否可选在已存在活跃本地运行时时，以严格极短超时通过只读 `discovery.list_devices` 动态补全在线设备名称与 `device_id`，待命令行体验验证后决定。
