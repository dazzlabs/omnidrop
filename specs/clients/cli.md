# 命令行客户端（CLI）规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](../README.md) · [core.md](../core.md) · [adapters.md](../adapters.md) · [transport.md](../transport.md) · [protocol.md](../protocol.md) · [desktop.md](./desktop.md)

## 1. 概述与架构定位

本规范定义 OmniDrop 命令行客户端（`omnidrop`，对应 `ClientKind = cli`）的运行时附着与共享模型、精简 7 命令表面与控制 API 绑定、上下文推导顺序、帮助与输出契约、流纪律及语义化退出码。

命令行客户端面向终端高频收发、脚本自动化与无头主机运维场景，遵循以下架构不变量：

- **单实例运行时共享优先（Attach-First）**：本机同一用户边界内始终只运行唯一一个本地运行时引擎实例。CLI 启动时优先通过本地 IPC 端点附着至已运行的桌面端（`desktop`）或后台守护进程（`daemon`）；仅在无活跃宿主且未显式指定外部 `OMNIDROP_IPC` 时，回退获取排他 `runtime.lock` 并以临时独立模式（`cli_ephemeral`）运行，杜绝端口争抢、无线电/发现冲突、存储锁竞争或并发崩溃恢复。
- **无独立领域状态机**：全部设备发现、多协议适配器状态、信任校验、`Transfer` 与 `WebSession` 生命周期均由本地运行时引擎驱动；CLI 仅通过 [protocol.md](../protocol.md) 定义的 41 项控制 API 提交意图并订阅有序事件流。
- **多协议能力驱动与安全不降级**：CLI 严格遵守 [adapters.md](../adapters.md) 的 `ProtocolAdapterCapabilities` 预检与安全边界——默认优先使用 `omnidrop`、支持单次 `-p/--protocol` 覆写、严禁静默跨协议降级、第三方互通协议永不写入 `TrustRecord` 且入站强制人工确认（`receive -y/--yes` 仅作用于单次调用，绝不修改持久化 `ReceiveSettings.auto_accept_policy`）。
- **克制命令表面与人机双模输出**：顶层仅暴露 7 个聚焦命令（4 个核心命令 + 3 个附加命令）与仅 2 个顶层标志（`-h/--help`、`-V/--version`）；交互式终端（TTY）提供对齐表格、实时进度与缺参交互引导，非 TTY 管道自动降级为无表头无截断的制表符分隔值（TSV）并禁用交互提示，`--json` 输出干净的结构化 JSON（配合 `-w/--watch` 输出 NDJSON）。

---

## 2. 运行时附着模型与多端协同

### 2.1 三种运行模式

CLI 与本地运行时引擎之间依据当前宿主归属（`RuntimeOwnerKind`：`desktop | daemon | cli_ephemeral`）存在三种运行模式：

| 运行模式 | `RuntimeOwnerKind` | 生命周期与锁归属 | 允许 `--detach` | 典型场景 |
| --- | --- | --- | --- | --- |
| **附着模式（Attach Mode）** | `desktop` 或 `daemon`（亦可短暂附着 `cli_ephemeral`） | 通过本地 IPC 端点附着至既有运行时，调用 `runtime.attach` 获取 `client_session_id`，退出时调用 `runtime.detach`；不占用 `runtime.lock` 且绝不执行崩溃恢复。 | 仅当宿主为 `desktop \| daemon` 时允许（附着 `cli_ephemeral` 仍禁止） | 桌面端已常驻、或已启动 `omnidrop daemon start` 时的日常 CLI 操作与后台传输移交；短暂附着 `cli_ephemeral` 适用于只读查询。 |
| **独立模式（Standalone Mode）** | `cli_ephemeral` | 无活跃运行时时，CLI 获取独占 `runtime.lock` 并在当前进程内启动完整本地运行时（执行重启恢复、加载存储与适配器探测），同时暴露本地 IPC 端点；命令结束时停止发现（`discovery.stop`）、释放 `runtime.lock` 并退出。 | **禁止**（返回 `RUNTIME_DETACH_UNSUPPORTED`，退出码 `2`） | 未打开桌面端也未启动守护进程时的单次即时收发、查询或配置管理。 |
| **守护进程模式（Daemon Mode）** | `daemon` | 由 `omnidrop daemon start` 显式启动的无界面常驻运行时；获取独占 `runtime.lock`、启动多协议发现并暴露本地 IPC 端点；后续 CLI 与桌面端均附着于此实例。 | 供后续附着客户端使用 | 无头服务器、纯终端工作流，或需要跨多次 CLI 调用维持持续在线发现与后台传输。 |

### 2.2 启动附着与排他锁决策流

CLI 按命令类别执行四条确定性启动路径，避免只读探测或守护进程管理命令意外拉起临时运行时：

- **纯本地静态标志**（`-h` / `--help`、`-V` / `--version`）：直接向 `stdout` 输出帮助或客户端版本信息并退出（退出码 `0`）；`-V/--version` 仅可选以极短超时只读探测本地 IPC（`runtime.info`）附加显示活跃宿主信息，无宿主时照常返回 `0`，绝不获取 `runtime.lock` 或启动 `cli_ephemeral`。
- **守护启动命令**（`daemon start`）：**永不附着**至已有运行时，直接尝试获取独占 `runtime.lock`；若任一宿主（`desktop | daemon | cli_ephemeral`）已持锁则返回 `RUNTIME_LOCK_BUSY`（退出码 `5`）。
- **仅探测守护控制命令**（`daemon status`、`daemon stop`）：仅探测本地 IPC 端点，绝不启动 `cli_ephemeral`；端点不可达时直接以 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`）结束。
- **常规领域命令**（`send`、`receive`、`device`、`web`、`status`、`config`）：优先附着本地 IPC，仅在未通过 `OMNIDROP_IPC` 强制指定外部端点且默认端点不可达时，回退获取独占 `runtime.lock` 进入独立模式（`cli_ephemeral`）。

```mermaid
flowchart TD
    Start["CLI 启动（解析参数与 OMNIDROP_IPC / OMNIDROP_DATA_DIR）"] --> Route{"命令启动类别"}

    Route -- "纯本地静态：-h/--help · -V/--version" --> RunStatic["直接输出帮助或版本至 stdout 并退出（退出码 0，绝不启动 cli_ephemeral）"]

    Route -- "守护启动：daemon start" --> DaemonLock{"尝试直接获取独占 runtime.lock（永不附着）"}
    DaemonLock -- "锁被占用（desktop / daemon / cli_ephemeral）" --> FailBusy["返回 RUNTIME_LOCK_BUSY（退出码 5）"]
    DaemonLock -- "获取成功" --> HostDaemon["执行崩溃恢复与适配器探测，以 owner_kind = daemon 常驻托管并开放本地 IPC"]

    Route -- "仅探测：daemon status / daemon stop" --> ProbeOnly{"探测本地 IPC 端点是否可达 ?"}
    ProbeOnly -- "不可达" --> FailIPC["输出诊断至 stderr，返回 RUNTIME_IPC_UNAVAILABLE（退出码 1）"]
    ProbeOnly -- "可达" --> AuthProbe["同用户校验 + 每纪元 IPC 令牌认证 -> runtime.info（stop 继续调用 runtime.shutdown）"]
    AuthProbe -- "认证失败或断开" --> FailIPC

    Route -- "常规领域命令（Attach-First）" --> ProbeIPC{"探测本地 IPC 端点是否可达 ?"}
    ProbeIPC -- "可达" --> AuthIPC["同用户身份校验 + 出示当前纪元本地 IPC 认证令牌"]
    AuthIPC -- "认证失败或端点不可用" --> FailIPC
    AuthIPC -- "成功" --> Attach["调用 runtime.attach(client_kind=cli, claims_incoming_ui)"]
    Attach -- "返回 RUNTIME_OWNER_SHUTTING_DOWN" --> RetryOrWait["宿主正在排空关闭：短暂退避后重新探测 IPC / 锁状态"]
    Attach -- "成功获得 RuntimeInstanceInfo" --> RunAttach["进入附着模式（Attach Mode）：执行控制 API / 订阅事件流"]
    RunAttach --> Detach["结束前取消事件订阅并调用 runtime.detach(client_session_id)"]

    ProbeIPC -- "不可达（且显式设置了 OMNIDROP_IPC）" --> FailIPC
    ProbeIPC -- "不可达（未强制 OMNIDROP_IPC）" --> TryLock{"尝试获取本机用户级独占 runtime.lock"}
    TryLock -- "获取失败（锁被占用或交接中）" --> RetryLock{"短退避重探 IPC / 锁是否收敛 ?"}
    RetryLock -- "发现新宿主已就绪" --> AuthIPC
    RetryLock -- "仍冲突超时" --> FailBusy
    TryLock -- "获取成功" --> HostEphemeral["执行崩溃恢复与适配器探测，以 owner_kind = cli_ephemeral 运行当前命令，结束后排空释放 runtime.lock"]
    RetryOrWait --> ProbeIPC
```

### 2.3 运行时共享关键语义与安全边界

1. **排他锁、崩溃恢复锁不变量与同用户本地 IPC 隔离**：
   - 本地 IPC 端点仅绑定本机操作系统进程间通信通道，访问权限严格限定为当前操作系统用户，绝不监听对外网络接口。
   - **崩溃恢复锁不变量（Crash Recovery Lock Invariant）**：仅当进程新获取独占 `runtime.lock` 成为主运行时宿主（`daemon` 或 `cli_ephemeral`）时，才执行启动崩溃恢复（`RUNTIME_INTERRUPTED` 收敛与暂存区清理）；处于附着模式的 CLI **严禁**直接访问持久化存储文件或暂存目录。
   - 运行时每次启动刷新 `RuntimeInstanceInfo.epoch`（等同 `LocalIdentity.runtime_epoch`），同步生成仅存于受保护用户目录状态文件中的高熵每纪元本机 IPC 认证令牌；CLI 附着时必须通过同用户校验与令牌验证。
   - 若用户显式设置了不可达的 `OMNIDROP_IPC` 端点，CLI 直接返回 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`），不静默回退启动独立运行时以免误操作不同实例。
   - **附着至临时宿主（`owner_kind == cli_ephemeral`）的约束**：若另一条 CLI 命令在已有 `cli_ephemeral` 存活期间附着接入，短时只读查询（如 `status`、`device list`、`config list`）可正常执行；任何要求持久化托管的操作（`--detach`、`device pair --no-wait`）直接返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`）；若发起长生命周期前台命令（如 `send`、`receive`、`web`），CLI 须在 `stderr` 明确警告当前附着的是临时宿主、其主命令结束时将触发 `runtime.error(RUNTIME_OWNER_SHUTTING_DOWN)` 中断本次会话，并建议改用 `omnidrop daemon start` 支撑并发工作流。
2. **工作目录路径规范化（Path Canonicalization）**：
   - 附着模式下，宿主进程（`desktop` 或 `daemon`）与 CLI 的当前工作目录相互独立。CLI 在调用 `transfer.create_and_send`、`transfer.create_draft`、`transfer.update_draft`、`transfer.accept`、`web_session.create` 或 `settings.update` 之前，**必须先基于 CLI 自身当前工作目录将所有相对文件/目录路径与接收目录解析为规范绝对路径**，并验证出站源路径可读，随后再经 IPC 发送给运行时（跨本地 IPC 直接传递相对路径将被运行时以 `INVALID_ARGUMENT` 拒绝）。
3. **标准输入（`stdin`）UTF-8 文本采集**：
   - `send` 仅支持通过 `stdin` 采集合法 **UTF-8 纯文本或链接载荷**（在未提供 `path`、`--text`、`--clipboard` 且 `stdin` 经管道/重定向接入时自动触发，亦支持显式传入位置参数 `-`；映射为 `ItemKind = text | link`）。
   - 无论前台模式还是 `--detach` 模式，CLI **均须先将 `stdin` 完整读取缓冲至 EOF 并校验合法 UTF-8** 后再提交控制 API；若检测到非 UTF-8 二进制流，提交前即以 `INVALID_ARGUMENT`（退出码 `2`）拒绝并提示改传文件路径。
   - 在 `--detach` 模式下，CLI 在完整缓冲 `stdin` 后提交 `transfer.create_and_send(..., detach_on_disconnect = true)`，并**等待持久化宿主确认传输已进入 `offering`（或已被自动接受进入 `transferring`）后**方可调用 `runtime.detach` 退出，防止管道提前关闭导致载荷截断。
4. **前台阻塞等待与 `--detach` 后台移交（`detach_on_disconnect`）**：
   - **默认前台模式（`detach_on_disconnect = false`）**：`send` / `web` 订阅 `events.subscribe` 并在前台持续跟踪直至终态；实时进度、速率与 `Transfer.verification_code` 输出至 `stderr`。等待期间收到 `SIGINT` / `SIGTERM`（`Ctrl+C`）时，CLI 显式调用 `transfer.cancel`（或 `web_session.close`）中止并清理未提交数据，再调用 `events.unsubscribe` 与 `runtime.detach`，以退出码 `4` 退出；即便前台 CLI 异常崩溃导致本地 IPC 突然断开，宿主运行时亦会自动取消该 `client_session_id` 名下全部 `detach_on_disconnect == false` 的非终态 `Transfer`（含未提交 `draft` 与进行中传输，`TRANSFER_CANCELLED_LOCAL`）及活动 `WebSession` 并清理未提交暂存。
   - **`--detach` 后台移交模式（`detach_on_disconnect = true`）**：CLI 先校验 `RuntimeInstanceInfo.owner_kind` 必须为 `desktop` 或 `daemon`；若当前处于 `cli_ephemeral`（独立模式或附着至临时实例），立即失败并返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`），提示先启动 `omnidrop daemon start` 或打开桌面端。校验通过后携带 `detach_on_disconnect = true` 提交控制 API，确认已进入活跃托管状态（`Transfer` 进入 `offering`/`transferring` 或 `WebSession` 创建成功）后向 `stdout` 输出摘要并安全 `runtime.detach` 退出（退出码 `0`）；该任务继续由持久化运行时托管并对桌面端等附着客户端实时可见。
5. **入站要约所有权与乐观并发协调（`claims_incoming_ui`）**：
   - 常规 CLI 命令（`status`、`config`、`device`、`send`、`web --detach`、`web [path...]` 等）附着时一律传入 `claims_incoming_ui = false`，不介入桌面端的入站确认流程。
   - **仅当用户显式执行 `omnidrop receive`，或在前台（未传 `--detach`）执行可接收浏览器上传的 `omnidrop web`（`mode` 为 `receive_from_web | bidirectional`）时**，CLI 在该次调用中以 `claims_incoming_ui = true` 附着。
   - 当桌面端与 CLI 同时声明 `claims_incoming_ui = true` 时，双方在单胜者乐观锁机制下协同：若桌面端先行执行 `transfer.accept` 或 `transfer.reject`，运行时广播 `transfer.state_changed`，CLI 立即静默取消当前待确认提示并退出（单次模式返回 `0`）或继续等待（`-w/--watch`）；若并发提交导致 CLI 收到 `STALE_OPERATION_REJECTED`（或 `INVALID_STATE_TRANSITION`），CLI 将其识别为已被另一端处理并优雅收敛，不输出误导性故障报错。
6. **宿主关闭排空与重启 `epoch` 变化**：
   - 若附着期间宿主（`desktop`、`daemon` 或 `cli_ephemeral`）进入关闭排空阶段，运行时向全部活跃事件订阅者广播 `runtime.error(error_code = RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)`，并对新的写入型控制命令与 `runtime.attach` 返回 `RUNTIME_OWNER_SHUTTING_DOWN`。CLI 收到后停止发起新变更，向 `stderr` 输出明确说明并以退出码 `1` 结束。
   - 若断线重连后检测到 `RuntimeInstanceInfo.epoch` 变更，CLI 必须丢弃旧 `(epoch, seq)` 游标并基于新的 `runtime.snapshot` 重建本地视图。

---

## 3. 上下文推导顺序与环境变量

CLI 严格按以下确定性优先级解析运行环境与命令上下文（高优先级覆盖低优先级）：

1. **显式命令行标志（Explicit Flags）**：当前命令显式传入的标志（如 `-d/--to`、`-p/--protocol`、`-o/--dir`、`-f/--from`、`--json` 及可选隐藏标志 `--non-interactive`）。
2. **环境变量（Environment Variables）**：低频运行时路径与自动化覆盖项统一收纳于环境变量，避免污染每个命令的 `--help` 界面：

| 环境变量 | 作用 | 约束 |
| --- | --- | --- |
| `OMNIDROP_IPC` | 覆写本地运行时 IPC 控制端点地址 | 指向不可达端点时直接返回 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`），绝不静默回退启动独立模式。 |
| `OMNIDROP_DATA_DIR` | 覆写本机用户数据与运行时状态目录（含持久化存储、`runtime.lock` 与本机 IPC 端点元数据） | 目录须受当前操作系统用户私有权限隔离；与宿主实例保持一致方可共享附着。 |
| `OMNIDROP_PROMPT_DISABLED` | 设为 `1` / `true` 时禁用全部交互式选择与确认提示（等价于隐藏标志 `--non-interactive`） | 缺失必填参数、名称歧义或缺少必需确认时立即以退出码 `2` 快速失败，绝不阻塞等待终端输入。 |
| `NO_COLOR` | 设为非空值时禁用终端 ANSI 彩色输出 | 仅影响人类可读格式化，不影响 TSV 与 `--json` 输出。 |

3. **当前工作目录（Current Working Directory）**：用于将相对源文件/目录路径、`receive -o/--dir` 与 `config set receive_directory` 的相对路径规范化为绝对路径（绝不用于隐式推测目标设备或协议）。
4. **运行时持久化默认配置（Runtime Defaults）**：回落至本地运行时的 `ReceiveSettings`（`receive_directory`、`conflict_policy`、`offer_timeout_seconds`、`protocol_configs` 等）及目标设备的 `Device.preferred_protocol`。

---

## 4. 精简 7 命令表面与控制 API 绑定

### 4.1 顶层命令分组与统一极简帮助版式

所有命令（顶层与子命令）均遵循统一的大写分区帮助版式：**`USAGE`**、**`CORE COMMANDS`** / **`ADDITIONAL COMMANDS`**（或子命令页的 **`COMMANDS`**）、**`FLAGS`**、**`EXAMPLES`**、**`LEARN MORE`**。顶层标志**严格仅保留** `-h, --help` 与 `-V, --version`（低频覆盖项走第 3 节环境变量；自动化脚本亦可使用不出现在帮助主列表中的隐藏标志 `--non-interactive`）。

```text
USAGE
  omnidrop <command> [subcommand] [flags]

CORE COMMANDS
  send:     Send files, directories, text, clipboard, or piped stdin to a device
  receive:  Listen for and accept incoming transfers
  device:   Discover, pair, trust, and probe nearby devices
  web:      Create and manage temporary clientless browser sessions

ADDITIONAL COMMANDS
  status:   Inspect runtime, adapters, active transfers, and history
  config:   List, get, and set identity, receive, and protocol settings
  daemon:   Start, stop, and inspect the headless local runtime

FLAGS
  -h, --help     Show help for command
  -V, --version  Show omnidrop version

EXAMPLES
  $ omnidrop send ./report.pdf -d "Alice MacBook"
  $ echo "hello" | omnidrop send -d "Alice Phone"
  $ omnidrop receive -o ./inbox
  $ omnidrop web ./slides.pdf

LEARN MORE
  Use `omnidrop <command> --help` for more information about a command.
```

> 子命令帮助（如 `omnidrop device --help`、`omnidrop send --help`）采用完全一致的 `USAGE` / `COMMANDS`（若有子命令）/ `FLAGS` / `EXAMPLES` / `LEARN MORE` 版式，不在每页重复堆砌全局继承标志列表。

### 4.2 核心命令（CORE COMMANDS）

#### `omnidrop send [path...]`

| 标志 | 说明 |
| --- | --- |
| `-d, --to <device>` | 目标设备的 `device_id` 或在线展示名称；在交互式 TTY 下省略时弹出方向键设备选择列表，非交互模式下省略或名称歧义返回退出码 `2`。 |
| `-p, --protocol <kind>` | 单次协议覆写（`omnidrop \| localsend \| quick_share \| airdrop`）；默认取目标 `Device.preferred_protocol`（存在 `omnidrop` 端点时恒优先）。 |
| `--text <content>` | 发送纯文本或链接内容（映射为 `ItemKind = text \| link`）。 |
| `--clipboard` | 显式抓取一次本机系统剪贴板快照发送（支持文本、链接及 PNG 位图截图；标记 `is_clipboard_snapshot = true`，临时 PNG 在传输终态或取消后自动清理）。 |
| `--name <filename>` | 为标准输入（`stdin`）管道流指定接收文件名，并以 `ItemKind = file` 流式发送（同时支持非 UTF-8 二进制管道流）。 |
| `--pin <pin>` | 向启用了 PIN 保护的目标接收端（如 `localsend`）提供接收 PIN；交互式 TTY 遇到 `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID` 时可自动触发遮蔽输入提示，避免明文 PIN 暴露于进程参数列表。 |
| `--detach` | 后台移交模式（`detach_on_disconnect = true`）；仅附着于 `desktop \| daemon` 时允许，在 `cli_ephemeral` 下立即返回 `RUNTIME_DETACH_UNSUPPORTED`（退出码 `2`）。 |
| `--json` | 向 `stdout` 输出结构化 JSON（前台持续跟踪时逐行输出 NDJSON 事件与最终终态摘要）。 |

- **绑定控制 API 与事件**：（独立模式先 `discovery.start`）`discovery.list_devices`、`transfer.create_and_send`（需交互选目标或 PIN 重试时经 `transfer.create_draft` + `transfer.update_draft` + `transfer.submit_draft`）、`events.subscribe` / `events.unsubscribe`（`transfer.state_changed`、`transfer.progress`、`transfer.completed`、`trust.key_mismatch`）、`transfer.cancel`。
- **关键行为约束**：
  - **载荷与 `stdin` 自动读取**：当未传入 `[path...]`、`--text`、`--clipboard` 且 `stdin` 为非交互管道/重定向时自动读取 `stdin`（亦支持显式传入 `-` 位置参数）；未指定 `--name` 且内容为合法 UTF-8 时默认按 `ItemKind = text` 发送；若传入 `--name <filename>` 或输入为非 UTF-8 二进制流，则流式暂存为临时文件并以 `ItemKind = file` 发送（前台模式传输结束后自动清理临时文件）。
  - **路径规范化与能力预检**：全部 `[path...]` 相对路径先按 CLI 当前工作目录解析为规范绝对路径并校验可读；提交前由运行时严格执行 `ProtocolAdapterCapabilities` 预检（如向不支持目录的协议发目录返回 `ADAPTER_CAPABILITY_UNSUPPORTED` / 退出码 `2`），**严禁**从失败的 `omnidrop` 静默降级至第三方协议。
  - **核验码与 PIN 重试**：收到 `ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID` 时，TTY 在 `stderr` 提示遮蔽输入 PIN 并基于同一 `draft` 重试提交，非交互模式退出码 `3`；进入 `waiting_acceptance` 若事件携带 `Transfer.verification_code`（如 `quick_share`），在 `stderr` 醒目打印供双端比对。
  - **前台取消与后台移交**：默认前台（`detach_on_disconnect = false`）将进度输出至 `stderr`，`Ctrl+C` 调用 `transfer.cancel` 并以退出码 `4` 退出；`--detach` 须在 `stdin` 缓冲完成且确认传输进入 `offering`（或自动接受进入 `transferring`）后输出 `transfer_id` 摘要并 `runtime.detach` 返回 `0`。

#### `omnidrop receive`

| 标志 | 说明 |
| --- | --- |
| `-o, --dir <dir>` | 仅覆写本次接收的目标保存目录（按 CLI 当前工作目录规范化为绝对路径后传给 `transfer.accept`），不改写持久化 `ReceiveSettings.receive_directory`。 |
| `-f, --from <device>` | 按发送方 `device_id` 或名称筛选要约；仅处理匹配的入站传输，不干扰其他来源要约。 |
| `-y, --yes` | 显式同意本次 `receive` 调用中的入站要约（非交互模式必需）；**仅作用于当前进程调用，绝不修改持久化 `ReceiveSettings.auto_accept_policy`**。 |
| `-w, --watch` | 持续监听后续入站传输要约直至手动中断（默认完成单次入站接收即退出）。 |
| `--json` | 向 `stdout` 输出结构化 JSON（`-w/--watch` 时按行输出 NDJSON）。 |

- **绑定控制 API 与事件**：`runtime.attach(client_kind = cli, claims_incoming_ui = true)`、（独立模式 `discovery.start`）、`events.subscribe` / `events.unsubscribe`（`runtime.snapshot`、`transfer.offer_received`、`transfer.state_changed`、`transfer.progress`、`transfer.completed`）、`transfer.get`、`transfer.accept`、`transfer.reject`、`transfer.cancel`。
- **关键行为约束**：
  - **第三方协议强制人工确认与核验码安全**：所有 `protocol != omnidrop` 入站要约均进入 `waiting_acceptance`（永不触发 `trusted_only` 自动接收）。TTY 在 `stderr` 展示发送方、`protocol`、`channel`、条目摘要、总字节数与倒计时并要求确认；若携带 `verification_code`（如 `quick_share`），必须展示核验码并经用户确认一致后才传入 `verification_code_confirmed = true`（非交互模式下收到要求核验码确认的要约不得绕过核验，返回 `INVALID_ARGUMENT` / 退出码 `2`）。非交互模式缺少 `-y/--yes` 时立即以退出码 `2` 失败。
  - **并发桌面单胜者协调**：若桌面端与 CLI 同时 `claims_incoming_ui == true` 且桌面端先行决策，CLI 收到 `transfer.state_changed` 或 `STALE_OPERATION_REJECTED`（或 `INVALID_STATE_TRANSITION`）后立即静默关闭待确认提示并优雅收敛（单次模式以退出码 `0` 退出，`-w/--watch` 继续监听下一条要约）。
  - **完成输出**：传输完成后向 `stdout` 输出已原子提交的条目清单（`final_path`、`conflict_resolution` 或 `inline_text`）；`Ctrl+C` 取消进行中的接收（`transfer.cancel`）并以退出码 `4` 退出。

#### `omnidrop device [subcommand]`

| 子命令 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `device list`（别名 `ls`，**省略子命令时默认执行**） | `[-p, --protocol <kind>]` `[-w, --watch]` `[--all]` `[--json]` | `discovery.list_devices(include_offline_trusted?)`、`discovery.refresh`；（独立模式 `discovery.start`）；`-w/--watch` 追加 `events.subscribe`（`device.discovered`、`device.updated`、`device.lost`） | 列出经运行时确定性去重聚合后的在线设备（展示 `device_id`、`display_name`、`device_kind`、`supported_protocols`、`preferred_protocol`、`available_channels`、`trust_level` 及 `key_mismatch` 告警）。`-p/--protocol` 按协议过滤；`--all` 包含离线但已信任的 `omnidrop` 设备（`include_offline_trusted = true`）；独立模式下等待短发现窗口以捕获局域网/近场宣告；非 TTY 管道输出无表头 TSV。 |
| `device pair` | `[qr-or-code]` `[--no-wait]` `[-y, --yes]` `[--confirm <id>]` `[--reject <id>]` `[--json]` | `pairing.create_invitation`、`pairing.join`、`pairing.confirm`、`pairing.reject`、`events.subscribe`（`pairing.requested`、`pairing.completed`、`pairing.failed`） | **仅限 `omnidrop` 协议**（对纯第三方协议设备返回 `ADAPTER_CAPABILITY_UNSUPPORTED` / 退出码 `2`）。<br>• 无参数（且未传 `--confirm`/`--reject`）：调用 `pairing.create_invitation` 生成一次性配对邀请，TTY 在 `stderr` 渲染文本二维码与倒计时，向 `stdout` 输出 `pairing_code` / `pairing_id`（严禁将 `qr_payload` 写入持久化日志），阻塞等待对端接入后展示 `sas_code` 与 `key_fingerprint` 引导确认或拒绝。<br>• 传入 `[qr-or-code]`（二维码载荷、配对短码或已发现 `omnidrop` `device_id`）：调用 `pairing.join` 握手并在 `stderr` 展示 `sas_code` 与 `key_fingerprint`；TTY 默认就地确认（`-y/--yes` 跳过交互询问）；`--no-wait` 仅允许在 `desktop \| daemon` 持久宿主下使用（`cli_ephemeral` 下返回 `RUNTIME_DETACH_UNSUPPORTED` / 退出码 `2`），输出 `{ pairing_id, peer_device, key_fingerprint, sas_code, expires_at }` 后退出供后续两步确认。<br>• `--confirm <id>` / `--reject <id>`：按 `pairing_id` 与会话指纹锚点确认（`pairing.confirm`，锚点过期或失配返回 `STALE_OPERATION_REJECTED` / 退出码 `5`）或幂等拒绝（`pairing.reject`）。 |
| `device trust` | `<device-id>` `[--untrust \| --block \| --remove]` `[--list]` `[--json]` | `trust.list`、`trust.set_level`、`trust.remove` | **仅限 `omnidrop` 身份**（纯第三方协议设备返回 `ADAPTER_CAPABILITY_UNSUPPORTED`、`web_guest` 返回 `INVALID_ARGUMENT`，均退出码 `2`）。<br>• `--list`：列出全部本地持久化 `TrustRecord`（无需 `<device-id>`；非 TTY 输出无表头 TSV）。<br>• 默认 `device trust <device-id>`：设为 `trusted`（须已有已钉扎 `TrustRecord` 且 `key_mismatch == false`，严禁绕过配对直接信任；若处于密钥冲突状态，TTY 须并排展示 `pinned_fingerprint` 与 `observed_fingerprint` 并经二次确认后携带观测 `expected_public_key` 执行 `reset_key_pinning = true`，锚点变化返回 `STALE_OPERATION_REJECTED` / 退出码 `5`，非交互模式禁止静默重置）。<br>• `--untrust`：降为 `untrusted`。<br>• `--block`：设为 `blocked` 并立即中止该设备在途 `omnidrop` 传输（`TRUST_PEER_BLOCKED`）。<br>• `--remove`：删除 `TrustRecord` 与公钥钉扎（TTY 需确认，非交互模式拒绝未确认删除并返回退出码 `2`）。 |
| `device probe` | `<endpoint>` `[-p, --protocol <kind>]` `[--json]` | `discovery.probe_endpoint(host, port)` | 主动探测指定 `<host:port>` 端点并校验身份签名（默认 `omnidrop`；指定不支持主动探测的协议或对端协议不兼容返回 `ADAPTER_CAPABILITY_UNSUPPORTED` / `ADAPTER_PROTOCOL_INCOMPATIBLE` / 退出码 `2`）；若触发已钉扎公钥冲突，向 `stderr` 并排输出 `pinned_fingerprint` 与 `observed_fingerprint` 并返回 `TRUST_KEY_MISMATCH`（退出码 `3`），严禁自动重置。 |

#### `omnidrop web [path...]` 与子命令

> **协议作用域硬约束**：`web` 严格锁定为 OmniDrop 协议（`omnidrop`，`supports_web_session == true`）；若本地配置 `allow_web_sessions == false`，拒绝并返回 `TRANSFER_REJECTED_BY_POLICY`（退出码 `4`）。

| 调用形态 | 关键参数与标志 | 绑定控制 API / 事件 | 行为语义与约束 |
| --- | --- | --- | --- |
| `web [path...]`（默认创建临时会话） | `[path...]` `[--receive-only]` `[--detach]` `[-y, --yes]` `[--json]` | `runtime.attach(client_kind = cli, claims_incoming_ui)` + 路径规范化 + 可选 `transfer.create_draft(..., detach_on_disconnect?)` -> `web_session.create(..., detach_on_disconnect?)` + `events.subscribe` / `events.unsubscribe`（`web_session.updated`、`transfer.*`）+ `web_session.approve_peer` / `web_session.reject_peer` / `web_session.close` + `transfer.accept` / `transfer.reject` | **模式自动推导**：传入 `[path...]` 时创建 `mode = send_to_web` 并绑定预置草稿（所有相对路径先按 CLI 当前工作目录规范化为绝对路径）；传入 `--receive-only` 时创建 `mode = receive_from_web`（与 `[path...]` 互斥，冲突返回 `INVALID_ARGUMENT` / 退出码 `2`）；否则默认创建 `mode = bidirectional`。<br>**输出与二维码**：向 `stdout` 输出 `session_id`、`access_url`、`pairing_code`、`channel` 与 `expires_at`（TTY 在 `stderr` 渲染二维码；严禁将 `qr_payload` 写入持久化日志）。<br>**前台模式（`detach_on_disconnect = false`）**：`receive_from_web \| bidirectional` 以 `claims_incoming_ui = true` 附着（`send_to_web` 传 `false`）；监听 `pending_peer` 并交互审批接入及入站传输（`-y/--yes` 仅作用于本次前台会话，绝不改写持久化 `AutoAcceptPolicy`）；`Ctrl+C` 调用 `web_session.close` 并以退出码 `4` 退出（异常断连由宿主自动关闭会话并清理未提交草稿）。<br>**后台移交模式（`--detach`）**：仅附着于 `desktop \| daemon` 时允许（否则 `RUNTIME_DETACH_UNSUPPORTED` / 退出码 `2`），以 `claims_incoming_ui = false` 附着并传入 `detach_on_disconnect = true`，使会话及预置草稿在 `runtime.detach` 后由持久宿主继续托管，CLI 立即返回 `0`。 |
| `web list`（别名 `ls`） | `[--json]` | `web_session.list` | 列出当前活动与近期结束的网页会话摘要（非 TTY 管道输出无表头 TSV）。 |
| `web approve` | `<id>` `[--json]` | `web_session.list`、`web_session.approve_peer(session_id, pending_peer_id)` | 批准待接入浏览器访客进入 `paired`（自动触发预置草稿进入 `offering`）；内部携带 `pending_peer_id` 防过期锚点校验，锚点变化或过期返回 `STALE_OPERATION_REJECTED`（退出码 `5`）。 |
| `web reject` | `<id>` `[--json]` | `web_session.list`、`web_session.reject_peer(session_id, pending_peer_id)` | 拒绝待接入浏览器访客并断开其连接。 |
| `web close` | `<id>` `[--json]` | `web_session.close(session_id)` | 立即关闭会话、吊销一次性令牌并中止该会话上未完成的传输（幂等）。 |

### 4.3 附加命令（ADDITIONAL COMMANDS）

#### `omnidrop status`

| 标志 | 说明 |
| --- | --- |
| `--history` | 展示近期历史传输记录（支持通过 `-L, --limit <n>` 控制返回条数，正整数）。 |
| `-L, --limit <n>` | 与 `--history` 配合限制单次输出的历史传输条数。 |
| `--cancel <id>` | 取消指定未终结传输（`transfer.cancel`，含桌面端或先前 `--detach` 发起的活跃传输）；对已 `cancelled` 幂等返回 `0`，对已 `completed` 返回 `INVALID_STATE_TRANSITION`（退出码 `2`）。 |
| `--retry <id>` | 对 `failed` / `cancelled` / `expired` 的出站传输调用 `transfer.retry`，默认仅重试未完成条目并生成新的 `transfer_id`（可配合隐藏标志 `--include-completed` 重发全部条目）。 |
| `--clear` | 清理已终结传输历史记录（`transfer.clear_history` / 单条 `transfer.delete_history`），明确告知**不会删除磁盘上已保存的文件**；TTY 下要求二次确认，非交互模式须配合 `-f/--force`（否则退出码 `2`）。 |
| `-f, --force` | 与 `--clear` 配合跳过交互确认。 |
| `-w, --watch` | 持续订阅 `events.subscribe` 实时刷新运行时、适配器与传输状态变化（配合 `--json` 按行输出 NDJSON；仅只读观测，`Ctrl+C` 停止观察并返回 `4`，**不取消**被观察传输）。 |
| `--json` | 向 `stdout` 输出结构化 JSON（`-w/--watch` 时输出 NDJSON）。 |

- **绑定控制 API 与事件**：`runtime.info`、`identity.get`、`settings.get`、`adapter.list`、`transport.get_capabilities`、`discovery.list_devices`、`transfer.list`、`transfer.get`、`transfer.cancel`、`transfer.delete_history`、`transfer.clear_history`、`web_session.list`、`events.subscribe` / `events.unsubscribe`。
- **默认视图**：不带管理标志时，聚合输出当前运行时宿主信息（`owner_kind`、`pid`、`epoch`、`attached_clients`、`ipc_endpoint`）、本机身份摘要、四类协议适配器实时状态与通道能力、活跃传输列表及活跃网页会话。

#### `omnidrop config [subcommand]`

| 子命令 | 关键参数与标志 | 绑定控制 API | 行为语义与约束 |
| --- | --- | --- | --- |
| `config list`（别名 `ls`，省略子命令时默认执行） | `[--json]` | `identity.get`、`settings.get`、`adapter.list` | 列出全部生效配置键与当前值（统一覆盖本机身份、接收配置与协议适配器设置）；非 TTY 管道输出两列无表头 TSV（`key<TAB>value`）。对 `localsend` 仅展示只读 `localsend.pin_configured`，**严禁**回显明文 PIN 或哈希。 |
| `config get` | `<key>` `[--json]` | `identity.get`、`settings.get`、`adapter.list` | 读取单个配置键并输出至 `stdout`；未知键或尝试读取只写键 `localsend.pin` 返回 `INVALID_ARGUMENT`（退出码 `2`）。 |
| `config set` | `<key> [value]` `[--json]` | `identity.update_display_name`、`adapter.set_enabled`、`settings.update` | 统一更新以下三类配置：<br>1. **本机身份**：`display_name`（映射 `identity.update_display_name`）；<br>2. **接收与中继策略**：`receive_directory`（提交前按 CLI 当前工作目录规范化为绝对路径）、`auto_accept_policy`、`conflict_policy`、`discoverable`、`allow_encrypted_relay`、`relay_endpoint`、`allow_web_sessions`、`offer_timeout_seconds`、`max_auto_accept_bytes`、`keep_history_limit`（映射 `settings.update`）；<br>3. **协议适配器与只写接收 PIN**：`<protocol>.enabled`（如 `localsend.enabled`、`quick_share.enabled`、`airdrop.enabled`，经 `adapter.set_enabled` / `settings.update` 生效；尝试禁用 `omnidrop.enabled` 返回 `INVALID_ARGUMENT` / 退出码 `2`；启用 `status == unsupported` 的协议返回 `ADAPTER_UNSUPPORTED_ON_HOST` / 退出码 `2`；停用存在在途传输的适配器会中止相关传输为 `cancelled` / `TRANSFER_CANCELLED_LOCAL` 并清理未提交暂存，TTY 须二次确认）、`localsend.require_pin`（未配置 PIN 时开启返回 `INVALID_ARGUMENT` / 退出码 `2`）、`localsend.pin`（只写键：TTY 下省略 `[value]` 时在 `stderr` 提示遮蔽输入以避免暴露于进程列表，亦支持传入 `-` 从管道 `stdin` 读取单行 UTF-8 PIN；非 `supports_pin_verification` 协议返回 `ADAPTER_CAPABILITY_UNSUPPORTED` / 退出码 `2`）。 |

#### `omnidrop daemon <subcommand>`

| 子命令 | 关键参数与标志 | 绑定控制 API | 行为语义与约束 |
| --- | --- | --- | --- |
| `daemon start` | `[--foreground]` | 直接获取独占 `runtime.lock`（`owner_kind = daemon`）+ `discovery.start` | **永不附着**至已有运行时；启动无界面常驻本地运行时并开放本地 IPC 端点。默认后台化并在 IPC 就绪后返回 `0`，`--foreground` 在前台阻塞运行便于系统服务托管。若 `desktop`、`daemon` 或 `cli_ephemeral` 已持有 `runtime.lock`，直接返回 `RUNTIME_LOCK_BUSY`（退出码 `5`）。 |
| `daemon stop` | `[-f, --force]` | `runtime.info`、`transfer.list`、`web_session.list`、`runtime.shutdown(force?)` | **仅探测本地 IPC（绝不启动 `cli_ephemeral`）**：端点不可达返回 `RUNTIME_IPC_UNAVAILABLE`（退出码 `1`）；若当前宿主 `owner_kind != daemon`（如 `desktop` 或 `cli_ephemeral`），运行时拒绝越权关闭并返回 `INVALID_STATE_TRANSITION`（退出码 `2`）；若 `daemon` 存在非终态 `Transfer` 或活动 `WebSession`，TTY 提示确认后调用 `runtime.shutdown(force = true)`，非交互模式须显式传入 `-f/--force`（否则 `runtime.shutdown(force = false)` 返回 `INVALID_STATE_TRANSITION`，退出码 `2`）。成功后宿主按排空顺序释放 `runtime.lock`。 |
| `daemon status` | `[--json]` | `runtime.info` | **仅探测本地 IPC（绝不启动 `cli_ephemeral`）**：输出 `owner_kind`、`pid`、`epoch`、`started_at`、`attached_clients`、`ipc_endpoint`；无活跃运行时输出未运行摘要并返回退出码 `1`。 |

---

## 5. 双模交互、流纪律与结构化输出契约

### 5.1 交互式终端（TTY）与非 TTY 管道模式对比

| 维度 | 交互式终端（Interactive TTY） | 非 TTY（管道/重定向） / `OMNIDROP_PROMPT_DISABLED=1` / `--non-interactive` |
| --- | --- | --- |
| **颜色与进度** | 启用语义彩色状态标识（遵循 `NO_COLOR`）与 `stderr` 实时进度条/速率刷新。 | 彻底禁用 ANSI 转义色码、动态进度条与清行控制符。 |
| **缺失参数与引导** | `omnidrop send ./file.pdf` 省略 `-d/--to` 时，在 `stderr` 启动方向键设备选择列表；遇 `ADAPTER_PIN_REQUIRED` 提示遮蔽输入 PIN；`config set localsend.pin` 省略值时遮蔽读取 PIN。 | 自动禁用一切交互询问：立即以退出码 `2` 快速失败（缺失目标、名称歧义或缺少必需选项）或 `3`（缺少或无效 PIN）。 |
| **高风险 / 入站确认** | 在 `stderr` 展示完整摘要并要求显式确认（默认安全项 `N`）；醒目展示 `sas_code`、`verification_code` 与密钥指纹。 | 绝不阻塞等待终端输入：缺失 `-y/--yes`、`-f/--force` 或未完成核验锚点确认时立即返回退出码 `2`。 |
| **人类可读列表输出** | 带列标题、语义配色与自适应列宽的对齐表格及易读字节单位。 | `stdout` 被管道或重定向时，列表类输出（`device list`、`device trust --list`、`web list`、`status --history`、`config list`）自动降级为**无表头、无色彩、无列截断的制表符分隔值（TSV）**，无需 `--json` 即可直接对接管道处理。 |

### 5.2 严格流分离（Stream Discipline）

- **`stdout`（主数据流）**：仅写入命令的结构化结果或主载荷——包括设备/信任/网页会话/传输/配置列表（TTY 对齐表格或非 TTY 无表头 TSV）、单条详情、`--detach` 返回的 `transfer_id` / `session_id`、接收到的纯文本/文件路径清单、`--json` 输出的 JSON/NDJSON、以及 `-h/--help` 与 `-V/--version` 文本。任何进度刷新、等待提示、二维码、核验码、告警或错误文本**严禁污染 `stdout`**。
- **`stderr`（交互与诊断流）**：承载实时进度百分比与速率 `bytes_per_second`、方向键交互列表与确认提示、二维码、配对 `sas_code`、发送/接收端 `Transfer.verification_code`、密钥冲突指纹对比、`runtime.warning` 非致命告警与错误诊断。

### 5.3 `--json` 与 NDJSON 输出契约

1. **干净结构化 JSON**：所有带 `--json` 的非流式命令向 `stdout` 输出单一合法 JSON 值（对象或数组），字段名严格沿用 [core.md](../core.md) 与 [protocol.md](../protocol.md) 的规范 `snake_case` 字段名，不包裹多余装饰文本。
2. **流式 NDJSON**：`status -w --json`、`device list -w --json`、`send --json`（前台模式）、`receive --json`（含 `-w/--watch`）与 `web --json`（前台模式）按行向 `stdout` 输出独立合法的 JSON 对象（NDJSON），每行立即刷新缓冲，事件行保留统一事件信封 `{ epoch, seq, timestamp, event, payload }`；前台命令正常结束时输出最终终态实体摘要行。
3. **结构化错误输出**：启用 `--json` 且命令失败时，向 `stderr` 输出单一合法 JSON 错误对象 `{ error_code, message, retryable, details, exit_code }`，`stdout` 保持为空（或仅保留失败前已完整刷出的合法 NDJSON 行）。
4. **敏感凭据零泄漏**：无论采用默认输出、TSV 还是 `--json`，CLI 严禁向 `stdout`、`stderr` 或任何本地日志输出 `private_key_ref`、长期私钥、会话密钥、`session_secret_ref`、本地接收 PIN 原文/哈希、`qr_payload` 持久化日志或每纪元本地 IPC 认证令牌。

---

## 6. 语义化退出码（Semantic Exit Codes）

所有 CLI 命令共享以下稳定退出码表，完整覆盖 [protocol.md](../protocol.md) 定义的全部 65 个规范 `ErrorCode`，供脚本与自动化流水线无歧义分支：

| 退出码 | 类别 | 触发条件与映射规范错误码 |
| --- | --- | --- |
| `0` | 成功 | 命令正常完成；`--detach` 成功移交持久化运行时；幂等取消/关闭；`receive` 并发场景下要约已被桌面端正常处理。 |
| `1` | 运行时、网络、存储或协议传输失败 | `NETWORK_UNREACHABLE`、`CONNECTION_REFUSED`、`CONNECTION_RESET`、`PEER_OFFLINE`、`PEER_NOT_FOUND`、`DISCOVERY_UNAVAILABLE`、`RELAY_UNREACHABLE`、`RELAY_ROOM_NOT_FOUND`、`RELAY_ROOM_FULL`、`RELAY_ROOM_EXPIRED`、`RELAY_RATE_LIMITED`、`RELAY_PAYLOAD_LIMIT_EXCEEDED`、`STORAGE_PATH_NOT_WRITABLE`、`STORAGE_INSUFFICIENT_SPACE`、`STORAGE_IO_ERROR`、`STORAGE_ITEM_NOT_FOUND`、`PATH_TRAVERSAL_REJECTED`、`PATH_SYMLINK_REJECTED`、`PATH_INVALID_NAME`、`PROTOCOL_VERSION_UNSUPPORTED`、`PROTOCOL_MALFORMED_FRAME`、`MANIFEST_LIMIT_EXCEEDED`、`INTEGRITY_HASH_MISMATCH`、`INTEGRITY_SIZE_MISMATCH`、`TRANSFER_NOT_FOUND`、`WEB_SESSION_NOT_FOUND`、`RUNTIME_INTERRUPTED`、`RUNTIME_IPC_UNAVAILABLE`、`RUNTIME_OWNER_SHUTTING_DOWN`、`INTERNAL_ERROR`；以及 `daemon status` 检测到无运行宿主。 |
| `2` | 用法、参数、非交互缺参或能力不支持 | 命令行语法/未知标志/互斥标志冲突；非 TTY 或 `OMNIDROP_PROMPT_DISABLED=1` / `--non-interactive` 下缺少必填参数、目标名称歧义或缺少 `-y/--yes` / `-f/--force` 确认；`INVALID_ARGUMENT`、`INVALID_STATE_TRANSITION`、`CHANNEL_UNAVAILABLE`、`ADAPTER_UNSUPPORTED_ON_HOST`、`ADAPTER_DISABLED_BY_USER`、`ADAPTER_CAPABILITY_UNSUPPORTED`、`ADAPTER_BLUETOOTH_REQUIRED`、`ADAPTER_WIFI_DIRECT_UNAVAILABLE`、`ADAPTER_PROTOCOL_INCOMPATIBLE`、`RUNTIME_DETACH_UNSUPPORTED`；尝试通过 `daemon stop` 终止 `desktop` 或 `cli_ephemeral` 宿主。 |
| `3` | 认证、权限、信任、PIN 或密钥失配 | `DISCOVERY_PERMISSION_DENIED`、`TRUST_KEY_MISMATCH`、`TRUST_PEER_BLOCKED`、`AUTH_HANDSHAKE_FAILED`、`PAIRING_INVALID_PAYLOAD`、`PAIRING_CODE_EXPIRED`、`PAIRING_VERIFICATION_FAILED`、`WEB_SESSION_TOKEN_INVALID`、`WEB_SESSION_NOT_APPROVED`、`ADAPTER_PIN_REQUIRED`、`ADAPTER_PIN_INVALID`、`RELAY_DISABLED_BY_POLICY`、`RATE_LIMITED`。 |
| `4` | 取消或被拒绝 | 前台传输/监听/等待期间收到 `SIGINT` / `SIGTERM`（`Ctrl+C`）；`TRANSFER_CANCELLED_LOCAL`、`TRANSFER_CANCELLED_REMOTE`、`TRANSFER_REJECTED_BY_USER`、`TRANSFER_REJECTED_BY_POLICY`、`PAIRING_REJECTED_BY_USER`。 |
| `5` | 冲突或过期状态拒绝 | `STALE_OPERATION_REJECTED`（非并发 `receive` 自动收敛场景）、`RUNTIME_LOCK_BUSY`、`STORAGE_CONFLICT_SKIPPED`（当调用方显式将跳过同名文件视为冲突失败时；默认冲突跳过不视为致命错误）。 |
| `6` | 超时 | `TIMEOUT_HANDSHAKE`、`TIMEOUT_OFFER_EXPIRED`、`TIMEOUT_TRANSFER_IDLE`、`TIMEOUT_WEB_SESSION_EXPIRED`。 |

---

## 7. 设计取舍（Why Not）

- **为什么将命令表面收敛为 7 个顶层命令，而不是拆分为十余个平行子命令组？（Why a Lean 7-Command Surface）**  
  高频终端动作集中在收发、发现/配对、网页会话、状态查看、配置与守护管理。将配对、信任与探测归入 `device`，将协议适配器开关与只写 PIN 统一归入 `config`，将历史查看、取消与清理归入 `status`，并把低频运行时覆盖项收敛至环境变量，既大幅降低记忆与帮助阅读成本，又保持对全部 41 项控制 API 的完整覆盖。
- **为什么 `--json` 采用无参布尔开关直接输出标准 JSON/NDJSON，而不内建查询与模板微语言？（Why Clean `--json` Without Built-In Query/Template Languages）**  
  直接输出遵循领域规范字段名的干净 JSON 与流式 NDJSON，使任何外部管道工具均可零学习成本消费；省去内建过滤与模板引擎可避免标志膨胀与语法维护负担，同时非 TTY 管道下的自动无表头 TSV 已覆盖绝大多数轻量脚本提取需求。
- **为什么优先附着已有本地运行时，并在独立模式（`cli_ephemeral`）下禁止 `--detach`？（Why Attach-First and No `--detach` in Standalone Mode）**  
  同机启动第二个独立运行时会造成设备身份重复广播、端口与近场无线电竞争及暂存区恢复冲突；而在独立模式下运行时随进程退出终止，允许 `--detach` 要么导致传输瞬断，要么隐式派生孤立后台进程。坚持 Attach-First 并限定 `--detach` 仅在 `desktop | daemon` 下可用，使生命周期边界始终清晰可控。
- **为什么 `omnidrop receive -y/--yes` 绝不修改持久化 `ReceiveSettings.auto_accept_policy`？（Why `receive -y` Never Mutates Persistent `AutoAcceptPolicy`）**  
  单次命令行标志仅代表本次接收窗口的显式授权；若顺带改写持久化策略，会在命令结束后意外留下长期自动接收风险，并违背第三方协议严禁自动接收的安全基线。

---

## 8. 未决问题（Open Questions）

- **独立模式下设备发现默认等待窗口时长**：未运行 `desktop` / `daemon` 时执行 `omnidrop device list` 或按名称调用 `omnidrop send -d <name>`，临时启动 `cli_ephemeral` 后的默认局域网/近场发现等待时间（如 2 秒或 3 秒）及提前命中即返回的策略，待实机局域网与近场发现延迟基准测试后确定。
