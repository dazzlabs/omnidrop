# OmniDrop 免安装网页端客户端规范

> **状态**: Draft v0.1  
> **关联文档**: [README.md](../README.md) · [core.md](../core.md) · [adapters.md](../adapters.md) · [transport.md](../transport.md) · [protocol.md](../protocol.md) · [mobile.md](./mobile.md)

## 1. 定位与安全边界

免安装网页端面向**未安装 OmniDrop 客户端的临时对端设备**，以标准现代浏览器作为零安装访客（`DeviceKind = web_guest`），与运行着本地运行时引擎并已开启 `WebSession` 的宿主设备（桌面端或移动端）完成一次性或短时双向传输。

**协议专属边界**：所有 `WebSession` 与 `DeviceKind = web_guest` 会话及传输**恒定且仅运行在 OmniDrop 协议（`protocol = omnidrop`）之上**（`ProtocolAdapterCapabilities.supports_web_session == true`，承载通道仅限 `web_local` 或 `web_relay`，详见 [adapters.md](../adapters.md)），不暴露、也不经由任何第三方互通协议适配器（`quick_share`、`airdrop`、`localsend`）运行；会话内全部 `Transfer.protocol` 均永久锁定为 `omnidrop`。

### 核心安全与架构边界

1. **零安装、免登录**：访客扫描宿主二维码或输入访问地址/短配对码即可直接进入会话，无需下载客户端或注册账号。
2. **无长期身份持久化**：浏览器端仅在当前标签页内存中生成一次性临时密钥材料，绝不持久化长期身份私钥，绝不将 `session_secret` 写入浏览器本地持久存储、Cookie 或任何服务端日志。
3. **永不升级为长期信任（`TrustLevel` 边界）**：网页访客的 `Device.trust_level` 恒为 `untrusted`（`ChannelCapabilities.supports_persistent_trust == false`），宿主严禁将其写入 `TrustRecord` 或赋予 `trusted_only` 自动接收权限。
4. **双端同时在线实时流转**：`ChannelCapabilities.offline_tolerant == false`；所有传输均在浏览器与宿主同时在线时实时加密流转，不存在云端暂存、离线下载链接或跨会话历史留存。
5. **单访客排他绑定**：每个 `WebSession` 仅绑定 1 个 `web_guest` 端点；配对令牌在进入 `paired` 后立即作废，防止链接或二维码被第二台设备复用劫持。

### 明确非目标（Non-Goals）

- **非云端文件分享站或网盘**：不支持宿主关闭后继续下载，不提供可长期传播的公开下载链接。
- **非多访客群发房间**：一个 `WebSession` 严格 1-to-1 配对，不面向多名浏览器访客同时广播或多人互传。
- **非独立端到端发现节点，亦不参与第三方互通协议**：浏览器访客不参与局域网 mDNS 广播，不运行 `quick_share`、`airdrop` 或 `localsend` 等第三方协议适配器，也不与其他未安装客户端的浏览器独立组网，必须依附于开启了 `omnidrop` `WebSession` 的原生宿主。

---

## 2. 连接路径、回落规则与密钥隔离

免安装网页端严格运行在 OmniDrop 协议（`omnidrop`）内，遵循 [transport.md](../transport.md) 第 5 节与 [adapters.md](../adapters.md) 定义的通道优先级与零知识保障：`web_local` 优先，跨网或局域网受限时自动回落至 `web_relay`（通道回落仅发生在 `omnidrop` 协议内部，不涉及任何第三方协议）。

### 2.1 双路径接入与入口模式

依据宿主策略与网络环境，网页会话提供两类入口模式，并保持局域网优先、跨网自动回落的一致语义：

| 入口模式 / 连接路径 | 适用场景 | 接入地址结构 | 探测与回落语义 |
| --- | --- | --- | --- |
| **纯局域网直连（`web_local`）** | 宿主关闭中继（`allow_encrypted_relay == false`）、中继离线或显式锁定 `preferred_channel == web_local` | `https://<lan_host>:<port>/s/<session_token>#k=<session_secret>` | 浏览器直接连接宿主局域网临时端点，完全离线于公网；若与宿主不在同一局域网则无法连通，不会回落中继。 |
| **中继辅助双路径（`web_local` 优先 -> `web_relay` 回落）** | 默认开启中继（`allow_encrypted_relay == true` 且未锁定 `web_local`） | `https://omnidrop.dazzlabs.io/s/<rendezvous_token>#k=<session_secret>&pk=<host_key_fingerprint>&lan=<lan_hints>`（或等效 `pairing_code`） | 浏览器加载页面后，先使用客户端独占 Fragment 中的 `lan_hints` 短超时探测宿主 `web_local` 端点；直连成功则锁定 `web_local`（流量不出局域网），不可达或跨网时无缝回落至 `web_relay` 建立零知识加密中继流，握手成功后锁定 `WebSession.channel` 并由宿主派发 `web_session.updated`。 |

### 2.2 客户端独占密钥材料（Client-Only Secret Material）

为保证 `web_relay` 在无客户端环境下依然满足零知识与私网地址隔离原则，敏感加密材料与局域网提示必须严格隔离在客户端侧：

- **URL Fragment 传递**：在双路径与中继模式下，路由标识（`rendezvous_token`）位于路径中，而高熵一次性会话密钥材料（`session_secret`）、宿主公钥指纹（`pk`）与私网直连提示（`lan=<lan_hints>`）全部严格置于 URL Fragment（`#k=...&pk=...&lan=...`）内。依据标准浏览器语义，Fragment 永远不会随网络请求发往服务端，也不会落入代理或服务端访问日志。
- **短配对码本地协商**：当访客访问入口页手动输入 `pairing_code` 时，浏览器仅用房间路由部分定位中继会合房间，口令密钥材料仅在浏览器本地参与防字典爆破的加密认证交换与会话密钥派生，严禁以明文上报中继服务端。
- **页面加载后即刻收敛地址栏**：网页端读取 URL Fragment 中的密钥材料与 `lan_hints` 并载入内存后，应尽快清理浏览器地址栏中的敏感 Fragment（防止误复制、截屏或留存于浏览历史），且禁止将任何密钥、私网地址、文件名或文本内容写入远程日志、遥测或第三方统计。

### 2.3 接入与连接决策流程

```mermaid
flowchart TD
    Start["访客扫码 / 打开 access_url / 输入 pairing_code"] --> Parse["浏览器本地解析入口参数并提取客户端独占密钥材料与 lan_hints"]
    Parse --> ValidCheck{"令牌与密钥材料格式是否有效？"}
    ValidCheck -- "否" --> ErrInvalid["呈现无效/过期页（WEB_SESSION_TOKEN_INVALID）"]
    ValidCheck -- "是" --> EntryMode{"入口模式"}
    EntryMode -- "纯局域网入口（仅 web_local）" --> ConnLocalOnly["直连宿主局域网临时端点（web_local）"]
    ConnLocalOnly --> LocalOnlyRes{"是否可达？"}
    LocalOnlyRes -- "是" --> Handshake["执行端到端加密握手与会话密钥协商（HELLO / HELLO_ACK）"]
    LocalOnlyRes -- "否" --> ErrUnreach["提示不在同一局域网或本地端点不可达（NETWORK_UNREACHABLE）"]
    EntryMode -- "双路径入口（含 lan_hints 与中继令牌）" --> ProbeLocal["1. 优先使用 Fragment 中的 lan_hints 探测 web_local"]
    ProbeLocal --> ProbeRes{"web_local 是否可达？"}
    ProbeRes -- "是" --> LockLocal["锁定 web_local 直连通道"]
    LockLocal --> Handshake
    ProbeRes -- "否（跨网或局域网隔离）" --> ConnRelay["2. 回落至 web_relay（连接 omnidrop.dazzlabs.io 零知识中继，不发送 Fragment 密钥）"]
    EntryMode -- "手动输入 pairing_code" --> ConnRelay
    ConnRelay --> Handshake
    Handshake --> HandshakeRes{"握手与令牌校验"}
    HandshakeRes -- "房间已满/过期/令牌失效" --> ErrSession["终止连接并展示错误原因"]
    HandshakeRes -- "通过" --> WaitApprove["状态 active：向宿主提交访客标签，等待宿主决策（宿主锁定 channel 并派发 web_session.updated）"]
    WaitApprove --> HostDecision{"宿主执行 web_session.approve_peer 或 reject_peer"}
    HostDecision -- "批准（approve_peer）" --> Paired["会话进入 paired，按 WebSessionMode 渲染活动工作区"]
    HostDecision -- "拒绝（reject_peer）" --> ErrRejected["清理内存密钥并展示已拒绝页（WEB_SESSION_NOT_APPROVED）"]
    HostDecision -- "超时或宿主关闭" --> ErrExpired["清理内存密钥并展示会话已结束/过期页"]
```

---

## 3. 会话生命周期与模式自适应界面

网页端状态严格映射 [core.md](../core.md) 的 `WebSessionState`（`active`、`paired`、`closed`、`expired`）与 `TransferState`。

### 3.1 会话阶段流转

1. **接入与配对阶段（`active`）**：
   - **直接入口**：扫码或点击完整 `access_url` 后自动解析并发起加密连接，向访客展示宿主名称（经清洗的 `display_name`）与“正在等待宿主确认接入”状态；
   - **手动入口**：访问根入口页（如 `omnidrop.dazzlabs.io`）时呈现极简的 `pairing_code` 输入表单；连续校验失败超过阈值时立即终止并返回 `PAIRING_VERIFICATION_FAILED`；
   - **等待批准期间**：页面提供“取消连接”按钮，并展示当前连接路径（局域网直连或加密中继）；收到宿主 `web_session.approve_peer` 后平滑过渡至活动工作区，收到 `web_session.reject_peer` 则立刻断开并提示 `WEB_SESSION_NOT_APPROVED`。

2. **活动会话阶段（`paired`）— 按 `WebSessionMode` 声明式裁剪界面**：

   网页端必须严格依据宿主创建会话时锁定的 `WebSessionMode` 渲染可用能力，不向访客展示无权操作的控件：

   | `WebSessionMode` | 页面主工作区布局 | 允许的访客操作 | 禁止展示或触发的能力 |
   | --- | --- | --- | --- |
   | **`receive_from_web`**（仅向宿主发送） | 单工作区：文件拖拽/选择投放区 + 文本/链接输入框 + 发送进度列表 | 选择或拖入文件/文件夹、输入纯文本或链接发送、查看实时进度、取消进行中的发送 | 隐藏接收下载区；不渲染宿主下发控件 |
   | **`send_to_web`**（仅从宿主接收） | 单工作区：宿主预置（`preset_transfer_id`）或实时推送的条目清单 + 接收确认与保存/复制动作 | 查看文件/文本/链接清单、确认接收整批 `Transfer`（发送 `OFFER_ACCEPT`）、校验完成后直接保存单文件或批量/逐项保存多文件、复制纯文本、安全打开链接、取消进行中的接收 | 隐藏文件上传与文本发送控件 |
   | **`bidirectional`**（双向收发） | 宽屏浏览器采用双栏（发送区 + 接收区）；窄屏移动端浏览器采用顶部双标签切换（发送 / 接收） | 同时支持上述全部发送与接收动作，实时展示双向活动 `Transfer` | 仍不提供持久历史、设置或信任升级 |

3. **会话终结阶段（`closed` / `expired`）**：
   - 以下任一条件触发会话立即进入终态：
     - 宿主调用 `web_session.close` 或访客点击“结束并断开” -> `closed`；
     - 会话达到 `max_transfers` 且对应传输均完成后自动收尾 -> `closed`（若仍有已接收条目待保存，须先完成用户下载确认或清晰提示后再收尾）；
     - 超过绝对有效期 `expires_at`、空闲超时（`TIMEOUT_TRANSFER_IDLE`）或宿主运行时异常退出 -> `expired`（`TIMEOUT_WEB_SESSION_EXPIRED`）。
   - 进入终态后，浏览器立即销毁内存中的临时会话密钥、清空待发队列，并将页面切换为明确的终态提示页（附“输入新短码重新连接”入口），严禁自动重试已作废令牌。

---

## 4. 浏览器收发体验、约束与错误处理

### 4.1 浏览器发送（Web -> Host）

- **选材方式**：
  - 点击标准文件选择器选取单个或多个文件；
  - 桌面浏览器支持拖拽单个/多个文件及文件夹至投放区（支持读取目录结构时，按规范 `/` 分隔生成 `directory` 与子 `file` 的 `relative_path`，过滤不可读特殊项并遵守路径规范化约束）；
  - 文本与链接发送区允许粘贴或输入纯文本（`ItemKind = text`）或合法安全 URI（`ItemKind = link`）并一键发送。
- **流式加密上传与背压**：
  - 发起发送后按 [protocol.md](../protocol.md) 第 4 节发送加密 `OFFER`，等待宿主确认（`OFFER_ACCEPT`）或拒绝（`OFFER_REJECT`）；
  - 进入 `transferring` 后，严格按宿主返回的 `max_chunk_bytes` 与 `max_in_flight_chunks` 流控窗口按块流式读取本地文件并增量计算 SHA-256、逐块加密发送，**禁止**将大文件整体读入内存后再分片；
  - 实时展示整体与当前条目进度（已传字节 / 总字节、传输速率），提供“取消发送”按钮（发送 `CANCEL`，状态迁移至 `cancelled` / `TRANSFER_CANCELLED_LOCAL`）。

### 4.2 浏览器接收（Host -> Web）

- **清单展示与整批接收确认（`OFFER_ACCEPT`）**：
  - 遵循 [protocol.md](../protocol.md) 第 4 节的批级确认语义（`OFFER_ACCEPT` 按整次 `Transfer` 生效，不支持在协议层按单条目过滤）：收到宿主 `OFFER` 后，浏览器先展示条目总数（`item_count`）、总字节数（`total_bytes`）与文件/文本摘要；
  - 在 `send_to_web` 或 `bidirectional` 模式下，用户点击“接收并下载”（或单文件场景下的“下载”）即发送整批 `OFFER_ACCEPT` 开始流式解密与校验；点击“拒绝”则回复 `OFFER_REJECT(TRANSFER_REJECTED_BY_USER)`；
  - 校验通过后：若本次 `Transfer` 仅含单个文件则直接触发浏览器保存；若包含多个文件或目录，则在全部校验通过后按用户手势触发批量保存或逐项点击下载（具体批量落盘形式与第 7 节待决问题保持一致），避免静默批量弹窗被浏览器拦截。
- **完整性校验与安全交付**：
  - 接收过程实时展示进度与取消按钮（`CANCEL`），并在流式解密过程中增量核对累计字节数与 `sha256`；
  - 仅在 `verifying` 校验全部通过后才向浏览器交付最终文件并确认 `TRANSFER_FINISH_ACK`；若触发 `INTEGRITY_HASH_MISMATCH` 或 `INTEGRITY_SIZE_MISMATCH`，立即丢弃损坏缓冲，绝不触发下载保存损坏文件。
- **纯文本与链接处理**：
  - `text` 条目直接以安全纯文本卡片呈现（禁止当作可执行标记渲染），提供一键“复制”；
  - `link` 条目完整展示规范化协议与域名，仅允许用户主动点击“在新标签页打开”或“复制链接”，绝不自动重定向。

### 4.3 浏览器内存与文件体量约束

- **流式优先与内存上限保护**：接收大文件时优先采用浏览器流式写盘能力；在不支持直接流式落盘、需暂存于浏览器内存的受限环境下，浏览器端应在接收前评估可用内存安全阈值——若单个文件或批次体量明显超出浏览器稳定承载范围，须在开始传输前明确预警或阻断超限接收，并建议用户改用原生客户端或分批发送，防止标签页内存溢出崩溃。
- **中继配额约束**：经由 `web_relay` 传输时，若总大小超出中继服务限制（`RELAY_PAYLOAD_LIMIT_EXCEEDED`）或触发速率限制（`RELAY_RATE_LIMITED`），界面明确告知原因并提示“切换至与宿主同一局域网后重新扫码可获得直连体验，或拆分较小批次发送”。

### 4.4 错误码与浏览器端处理映射

| 规范错误码 | 触发场景 | 浏览器端界面行为与恢复建议 |
| --- | --- | --- |
| `WEB_SESSION_TOKEN_INVALID` | 链接或二维码无效、已被使用或已吊销 | 展示终态提示，说明连接码已失效，引导请宿主重新生成二维码或短码。 |
| `WEB_SESSION_NOT_APPROVED` | 宿主点击拒绝接入或未批准 | 立即销毁临时密钥并关闭通道，提示“宿主设备未允许此次连接”。 |
| `TIMEOUT_WEB_SESSION_EXPIRED` | 会话超出 `expires_at` 或长时间空闲自动失效 | 销毁临时密钥并切换为过期终态页，提示重新扫码或获取新短码。 |
| `RELAY_PAYLOAD_LIMIT_EXCEEDED` | 经由 `web_relay` 发送或接收超出单次体量上限 | 中止该次传输，保留活动会话，提示分批传输或在同一局域网重新连接。 |
| `RELAY_RATE_LIMITED` | 中继服务触发频控或并发配额限制 | 提示当前网络中继繁忙，建议稍后重试或改用局域网直连。 |
| `RELAY_ROOM_FULL` / `RELAY_ROOM_EXPIRED` / `RELAY_ROOM_NOT_FOUND` | 中继房间已被占用、过期或不存在 | 提示该临时入口不可用，引导请宿主创建新会话。 |
| `RELAY_UNREACHABLE` / `NETWORK_UNREACHABLE` | 当前浏览器无法连通中继或本地网络断开 | 提示检查网络连接，提供重试入口（仅对尚未作废的初始连接有效）。 |
| `TRANSFER_REJECTED_BY_USER` / `TRANSFER_REJECTED_BY_POLICY` | 宿主拒收本次传输或策略禁止 | 将本次传输标记为已拒绝，保留会话（如尚未关闭）并提示原因。 |
| `TRANSFER_CANCELLED_REMOTE` | 宿主主动取消了进行中的传输 | 立即停止读写并丢弃未完成缓冲，提示“对方已取消本次传输”。 |
| `TRANSFER_CANCELLED_LOCAL` | 访客在浏览器内主动取消传输 | 立即发送 `CANCEL`、停止读写并释放临时缓冲，标记为已取消。 |
| `TIMEOUT_TRANSFER_IDLE` / `CONNECTION_RESET` | 链路空闲超时或中途断连 | 丢弃未完成缓冲并标记传输失败；若会话仍存活则提示重新发起，若会话已断则切换终态页。 |
| `INTEGRITY_HASH_MISMATCH` / `INTEGRITY_SIZE_MISMATCH` | 文件校验失败 | 丢弃损坏数据不落盘，明确提示文件传输校验异常并建议重新发送。 |
| `PAIRING_VERIFICATION_FAILED` | 短配对码输入错误或超过尝试次数 | 提示配对码有误；若超过尝试上限房间已销毁，引导获取新短码。 |

### 4.5 标签页关闭与页面刷新拆除规则（No Silent Zombie Session）

为避免浏览器异常离开后在宿主端或中继端留下孤立“僵尸会话”：

1. **活动传输离开防护**：当存在处于 `transferring` 或 `verifying` 的活动 `Transfer` 时，若用户尝试关闭标签页、后退或刷新页面，浏览器端触发标准的离开确认拦截，提示离开将立即中断当前传输。
2. **显式卸载拆除**：一旦用户确认离开或页面触发卸载，浏览器端尽力向宿主/中继发送显式取消与关闭信号并立即清空内存中的临时密钥材料；宿主端与中继端在收到断开信号或检测到连接关闭后，立即将未完成 `Transfer` 收敛为 `cancelled` / `failed` 并清理暂存区，同时将单次绑定的 `WebSession` 推进至 `closed` / `expired`。
3. **刷新不静默续命**：页面刷新后，因会话密钥仅驻留于旧页面内存且一次性配对令牌已消费，浏览器端**严禁**将密钥缓存于本地持久存储以试图静默重连；刷新后直接呈现“连接已断开，请重新扫描宿主二维码或输入新短码”，确保每次连接都有清晰、可审计的生命周期边界。

---

## 5. 安全指示器与界面文案规范

### 5.1 常驻安全与会话指示器

活动会话页面顶部常驻简洁的状态栏，始终可见且不可被传输列表滚出视野：

1. **宿主身份与核对信息**：展示已清洗的宿主 `display_name` 与简短安全核对摘要（如宿主密钥指纹缩略，供高敏感场景人工比对）。
2. **透明通道指示**：明确标识当前为“局域网直连”（`web_local`）或“端到端加密中继”（`web_relay`），自动回落至中继时绝不伪装成局域网直连。
3. **端到端加密与临时会话徽标**：常驻展示“端到端加密 · 临时会话”标识；点击展开一句通俗说明：“内容仅在当前浏览器与对方设备之间可见，不经过云端存储，关闭页面即失效。”
4. **会话控制**：展示剩余有效期提示（临近过期前温和提醒）及始终可达的“断开连接”按钮。

### 5.2 文案与无障碍原则

- **零内部术语**：页面文案面向首次接触的临时访客，严禁出现 `web_guest`、`web_local`、`web_relay`、`WebSessionMode`、`URL Fragment`、`AEAD`、`OFFER_ACCEPT`、`TRANSFER_CANCELLED_REMOTE` 等协议或规格内部名词。
- **短句与直接行动**：按钮与提示保持简短、动作明确（如“选择文件”、“发送文本”、“下载”、“断开连接”），仅在离开中断风险、跨网体量受限和连接过期场景下补充一句简明解释，并保留可折叠的排障代码供异常反馈使用。

---

## 6. 设计取舍（Why Not）

- **为什么不允许将 `web_guest` 升级为宿主长期 `trusted` 设备？**  
  浏览器运行环境缺乏操作系统级受保护的长期私钥存储，且常用于公用电脑、借用设备或易被清理缓存的临时窗口。严格禁止将 `web_guest` 写入 `TrustRecord` 或开启自动接收，可彻底隔离公共浏览器的凭证泄露风险。
- **为什么 `web_relay` 的会话密钥必须置于 URL Fragment 或手动短码，而不能放在 URL 路径或查询参数？**  
  URL 路径与查询参数会随请求发往服务器并被反向代理、网关和访问日志记录，一旦包含密钥就会破坏零知识中继前提。将密钥材料严格保留在浏览器本地独占的 Fragment 或本地口令协商中，确保中继服务器在协议层面物理不可见任何解密密钥。
- **为什么页面刷新后直接结束会话，而不通过浏览器本地存储实现自动恢复？**  
  若将一次性会话密钥写入浏览器持久存储以支持刷新重连，在公用设备上关闭标签页后密钥仍可能残留在磁盘中，被后续使用者恢复会话。宁可牺牲刷新重连的便利，也要保证“关页即销毁、无僵尸会话”的安全语义。
- **为什么一个 `WebSession` 不允许多个浏览器访客同时加入？**  
  多访客共享同一二维码或短码会模糊身份归属与接收审批边界，且一旦链接被旁人截屏即可在宿主不知情的情况下混入同一通道。严格 1-to-1 绑定并在配对后立即作废令牌，能以最小认知负担保证排他性。
- **为什么免安装网页端不暴露或运行第三方互通协议适配器（`quick_share`、`airdrop`、`localsend`）？**  
  标准浏览器安全沙箱缺乏原始 UDP 组播、低功耗蓝牙（BLE）广播与近场点对点无线直连等底层网络与射频控制能力，无法可靠驱动第三方局域网或近场协议栈；同时，基于 OmniDrop 协议（`omnidrop`）的 `WebSession`（`web_local` / `web_relay`）已通过扫码和浏览器链接提供了跨平台、零安装的通用直连与中继可达性，将浏览器访客严格收口在 `omnidrop` 内可维持统一的端到端加密与单次审批安全模型。

---

## 7. 已收敛的设计决议

- **`web_local` 零浏览器证书告警直连**：纯局域网入口（`web_local`）直接提供本地 HTTP 服务并仅将一次性密钥材料保留在浏览器独占的 URL Fragment（`#k=<session_secret>`，加载后立即清除地址栏 Fragment），同时响应 `Access-Control-Allow-Private-Network: true` 预检头以兼容托管 HTTPS 壳页直连，确保移动端与桌面端主流浏览器扫码后零证书告警即可完成配对与收发。
- **多文件/目录一键打包下载（ZIP STORE）**：当宿主推送 2 个及以上文件或目录时，除保留单文件独立下载外，网页端提供一键“下载全部（`.zip`）”动作，由宿主端通过无压缩（ZIP STORE）流式封装并逐项校验 SHA-256 后经单次手势下载交付；任意条目触发 `INTEGRITY_HASH_MISMATCH` 时立即中止流，绝不交付损坏归档。
