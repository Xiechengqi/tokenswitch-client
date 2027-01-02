# 架构总览

> 状态：**权威文档**。本文件是 tokenswitch-client 架构叙述的唯一真值来源，Router 侧对应文档为 `tokenswitch-router/docs/architecture/overview.md`，系统文档站对应 `tokenswitch-docsify`。三者出现冲突时，涉及 Server 内部结构的以本文为准，涉及 Router 内部结构与协议线格式的以 Router 仓库 `docs/architecture/protocol.md` 为准。
>
> 最后核对：2026-12-07（Server `6206c2c`）。

## 1. 系统角色

在线市场通过已运行的 Client 反向隧道探测可用性。Client 在本进程读取 cgroup 和数据目录所在磁盘的容量，经签名控制接口向 Router 返回。

待机时间以受信 Router UTC 和本次开机的单调时钟为基准；墙钟异常暂停发送，恢复所在小时计为已用。只有回显本次小时和本代身份的响应可校时或明确撤销。资源采集核对租户 cgroup 的可见祖先，CPU 用量优先取最深层边界；磁盘按实际租户数据路径（缺省为安装用户 `$HOME/.tokenswitch-client`）确认文件系统后采样。磁盘调用设 250 毫秒等待上限，最多保留一个后台采样，待机 runtime 退出也有时限，避免不可达挂载阻塞上报或停用。托管部署支持 systemd、活动 OpenRC、约定配置目录且作为容器 PID 1 运行的 SupervisorD，nohup 降级明确提示无开机自启。

Token 路由交易系统由**三个角色**构成，运行时只有**两个进程组件**：

| 角色 | 承载组件 | 仓库 | 职责 |
| --- | --- | --- | --- |
| Client | `tokenswitch-client` | 本仓库 | 持有 Provider 账号与凭据，执行反代转发，向 Router 注册并维护隧道，管理 Share 与用量 |
| Router | `tokenswitch-router` | `/data/projects/tokenswitch-router` | 公网入口、签名校验、IngressContext 注入、SSH 反向隧道终结、区域调度 |
| Client / Share / Token Market | `tokenswitch-router`（内置） | 同上 | Share Market（拼车位挂牌、租用与授权下发）、Client Market（在线 Client 出租、开通与租约），站内 Token 市场（按模型调度与计费）及共用的准入与资金 |

> Router 同时承担路由和市场两个角色。站内 Token 市场使用现有 Share 反向隧道。Client 在市场入口剥除上游内部响应头，只把本地生成的推理错误码和受管账号的并发占用、上限送回 Router。调度提示不包含账号凭据。Client 仍在出站前核验授权和实际并发。

Client 与 Router 协商 `tokenMarketListingV1`，按启用的真实 App 绑定发布静态来源。卖家在 Router 的「Token 市场 → 挂售」指定 API、模型、额度和时段。Router 下发签名订单，Client 通过原驱动执行，回传原入口的动作与用量。

`token@<Router 规范域名>` 是按量市场保留角色。普通授权表只读，不能建立或变更挂售。Client 复核安装、Owner、账号池、绑定、卖家确认的范围、签名与截止时间。撤销不删除已有账单。

联调可运行 `scripts/smoke/share-market-golden-path.py --token-market`，使用临时数据库和回环供应商。

以下组件已下线，**不得**被描述为当前运行时组成：

- 旧独立 Token Market 集成。原注册、出售和代理接口返回 `410 Gone`。
- 任何 Tauri 桌面端或外部 Provider 仓库。Server 的 Provider 产品范围由本仓库 requirements/Registry 决定，证据边界见 [`docs/provider/protocol-evidence.md`](../provider/protocol-evidence.md)。

### 1.1 资金边界

Server 不参与资金计费：不保存余额、应付账单或结算。所有 Share 生成持久记录不含正文的用量事实，Token 模式缺价不阻断；Share v10 显式协商后可保存 Router 已确认的冻结价目，用于普通 Share 的纯 USD API 标价等值配额，不代表钱包消费或 Provider 成本，详见 [双口径额度](../share/value-quotas.md)。站内按量订单、拼车和在线 Client 租用共用 Router 的平台余额；Router 的 `disabled` / `shadow` / `enabled` 财务模式只控制新的官方渠道充值，不切换到旧的 Provider 资金轨道。`shadow` 只允许 Owner 测试充值；开放或重新开放普通用户充值须通过当前渠道及账本验收门槛。关闭充值或退回影子测试不影响既有余额的消费、转账、已发起订单的核对或成熟收益的结算，也不会恢复旧资金写入口。

Provider 的净收益完成七天沉淀后由 Router 自动计入其平台余额，可用于消费或按 Router 的规则流转；外部提现、提现地址和手动「收益转入余额」均已退役。对 Server 而言，Share Market 的租用、恢复和欠费暂停体现为 Router 经 pending Share edit 下发的 `managedGrant` `upsert`（授予/恢复）与 `revoke`（回收/暂停）；Server 落库为 `manager=routerShareMarket` 的授权并据此执行访问与限额。Client Market 通过租约状态、租户路由与工作区授权控制访问，installation 反向隧道继续承载状态核对与清理。当前资金契约以 `tokenswitch-router/docs/wallet/market-platform-wallet.md` 和 `tokenswitch-router/docs/wallet/market-earnings-automatic-credit.md` 为准；`tokenswitch-router/docs/history/market-platform-wallet-implementation.md` 只保留实施过程，不能当作当前实现。

## 2. 两条链路

Server 对外暴露单端口 `:15721`，但链路语义完全不同的两条流量**不共用入口**。

### 2.1 管理面

```
浏览器 → tokenswitch-client:15721 → 内嵌 Web UI / /api /web-api 控制面 / /health /ready /metrics
```

- 由 `src/api/` 提供，鉴权走管理员会话、API Token、邮箱验证码或 Router SSO。
- 该端口**不提供推理 API 服务**给外部买家。

管理面通过独立的 Axum 路由组对已审核的 Web JSON 读接口协商 gzip。浏览器显式接受 gzip 且响应长度已知、在 1 KiB 到 8 MiB 之间时，使用快速级别在阻塞线程池压缩。鉴权、密钥、连接配置、备份、下载、流式输出和未审核命令保留原编码，避免从压缩长度推测凭据。数据面和内部控制接口不经过该路由组。

网页每 10 秒读取的 `list_shares` 省略 `runtimeSnapshot`，详情、导出、存储和 `/api/shares` 保持原格式。分享页每 8 秒用 `get_tunnel_status` 的 `shareIds` 查询当前工作区的活动分享。每 10 秒用 `/web-api/usage/shares?recent=true` 读取近七天每个分享的最近十条摘要，展开后才单独读取分页日志。标签页隐藏时暂停这些查询，恢复可见时按各自间隔补刷。市场出租状态仍每 25 秒更新。

### 2.2 数据面

```
Code Agent CLI
  → Router Share URL（公网）
  → tokenswitch-router：验签 + 注入 IngressContext
  → SSH 反向隧道
  → tokenswitch-client：Share 绑定解析
  → Provider 账号凭据
  → 上游供应商
```

- 由 `src/proxy/` 提供，入口路由集中在 `src/api/mod.rs` 的 `inference_router()`。
- 请求身份来自 Router 注入的 IngressContext，Server 侧不接受未经 Router 签名的推理调用。

推理入口路径（以 `inference_router()` 定义为准）：`/v1/messages`、`/v1/messages/count_tokens`、`/v1/chat/completions`、`/v1/responses`、`/v1/responses/compact`、`/v1/responses/input_tokens`、`/v1/models`、`/v1/images/generations`、`/v1/images/edits`、`/v1/images/files/:token`、`/v1/videos/generations`、`/v1/videos/:request_id`、`/v1/alpha/search`、Gemini 的 `/v1beta/*`、`/gemini/v1beta/*`、`/gemini/v1/*`，以及 `/claude/*`、`/codex/*`、`/backend-api/codex/*`、无前缀与双 `/v1/v1` 等兼容别名。

### 2.3 Codex CLI 的 Share 模型菜单

Codex Share 的 `GET /v1/models?client_version=…` 和 `/models?client_version=…` 返回 `models[].slug`。Client 使用签名 Share 对应的 Codex Surface、账号或 Key 和有效模型策略。固定模式公布一个可执行的规范模型，透传模式从账号目录、套餐 Registry 或带凭据的 HTTP 目录选取文本模型。目录查询只读取元数据。返回前再次校验账号、Provider 和租用者权限。普通 OpenAI SDK 的无版本请求继续返回 `data[]`。

原生 Codex OAuth 使用 Client 配置的出站 Codex 身份版本查询上游目录。透传保留上游清单及 ETag，固定模式保留匹配条目的原始字段。合成清单和裁剪后的原生清单按最终响应生成 ETag。Devin 使用 Responses Lite，其余合成条目使用标准 Responses。Buddy 使用当前账号模型的上游默认推理档位，Trae 国际 raw 只发布同账号和 App 有成功生成回执的目录项。隐藏的 Web Session 仅接受无工具的文本请求，CLI 菜单为空。

上游提供完整空集时返回空菜单。Custom HTTP 仅在目录首请求返回 404、405 或 501 时使用已配置目标。签名 Share 保留上游认证失败和限流的状态码，以及可用的 `Retry-After`。不完整分页返回错误。管理员读取 HTTP 目录时，上游 Key 失效返回 502，保留管理员登录会话。混合目录保留只有 ID 的陌生文本候选，仍剔除明确不可用的模型和可识别的非对话产品。「连接」生成的 `model_catalog_url` 为 `<base>/models`，其中 `<base>` 与推理的 `base_url` 一致。Codex 追加 `?client_version=…` 后，Router 按版本选择目录缓存，忽略未知查询参数。0.175.0 的隐式 HTTPS 网关发现限读 1 MiB，大目录使用显式地址。CLI 会复用本地新鲜快照，策略变更在下一次在线刷新时可见。

Client 直接返回的合成 CLI 菜单沿用 [Codex 本机 Shell 默认值](../provider/codex-oauth.md#codex-cli-本机-shell)。缺少工具声明时允许本机命令，明确关闭时使用短说明并禁用命令。未声明的窗口按 272000 计算，直通 HTTP 的未知输入类型按图文处理。已声明的限制优先，管理员页面和普通 SDK 列表不补这些默认值。Devin 的说明、Zen 菜单与原生 OAuth 转发各自保持原协议。

合成菜单先计算所有模型使用短说明时的 JSON 字节数，再用剩余空间按顺序给可用工具的模型补完整说明。CLI 直接请求的预算是 7 MiB，签名控制面 `/_share-router/model-catalog` 的预算是 1.5 MiB。短说明的目录本身超过预算时仍保留全部行。直连 Client 且接受 gzip 的 CLI 请求返回压缩正文，原文与 gzip 共用按未压缩内容和模型策略计算的弱 ETag。两种响应和 304 均带 `Vary: Accept-Encoding`。

Router 命中缓存时直接返回控制面目录，单份读取上限为 2 MiB。网页也从这份目录读取窗口和输入类型。合成条目缺少有效窗口时只补 `max_context_window: 272000`。Codex 用它自动压缩对话，并在上下文超限时将用量标满。网页只读 `context_window` 或 `contextWindow`，不会把这个默认值当作真实窗口。已知窗口时保留原值。控制面不补默认图片能力，原生 Codex 目录和 Zen 菜单保持原有行为。

### 接口与模型

「能用哪些模型」有四种选择。「不限模型」按工具指定的模型请求。「只允许选中的模型」拒绝其他请求，「不允许选中的模型」只拒绝所选模型。「都换成同一个模型」统一使用指定模型。前三种沿用 `passthrough`，仅中间两种写入 `requestFilter`。最后一种沿用 `single`。服务可选范围由注册表决定。

旧记录没有名单或名单为空时显示「不限模型」。在编辑中选择限制后必须至少选一个模型，删完或清空不会自动放开。搜索和输入使用同一个框，可以勾选、手动添加或粘贴逗号和换行分隔的 ID。能匹配候选的文字只用于搜索，精确匹配时按回车选中。没有匹配时，直接保存会包含提示中待添加的合法 ID。若目录加载后出现匹配，提示消失，搜索词不参与保存。模型 ID 区分大小写，最多 100 个不同 ID，每个最多 256 字节。

选择「所有接口一样」时只编辑一次。切到「每个接口分别设」会复制当前设置，合并不同设置时由用户选择来源接口。Router 的分享弹窗内嵌同一组接口行，通过已授权的 Client 会话读取和保存绑定服务的设置。行上的开关在 Router 管理当前分享的开放状态，在 Client 管理服务接口的启用状态。

Client 对已鉴权请求使用原始模型 ID，包括 Gemini 路径和 Responses WebSocket 的当前会话模型，然后进行配额准入、模型映射和上游调用。匹配失败返回 `provider_requested_model_filtered`。Share 模型目录使用同一规则，管理目录可检索用于修改名单的模型。被排除的健康检查模型会在编辑器提示，检查执行前也会被拦住。

模型限制返回 HTTP 403 或 Responses WebSocket 错误事件，保留 `scope=provider` 和 `upstreamSent=false`。调用方可以看到被拒模型，允许名单最多提示五项。请求记录保留清理过的 `requestedModel` 和执行限制的 `bundleId`，包括被挡的计数请求和独立的 WebSocket 轮次。未发往上游时留空 Provider ID，避免进入按 Provider 统计的健康指标。Router 同步沿用结算视图和现有 `requestedModel` 字段。使用统计根据原错误码归为 `blocked` 下的 `model_not_allowed`。失败原因每组最多展示三个有名字的模型，缺失模型的旧记录单列在最后。

判断是否已处理时核对全部受影响的接口和模型。接口当前不限模型时，即使旧记录缺少模型名也视为已放开。只要有模型仍被挡，该组就仍受限。若没有明确被挡的模型，但找不到绑定或服务，或仍有限制的接口有记录缺少模型名，失败原因保留该组且不标「已处理」。确认全部放开后才标「已处理」。首页按分享合并提醒，只统计近 24 小时内被模型限制挡住至少三次且确认仍受限的使用者，最多显示两个模型名。

绑定已发布 Share 的名单变更使用 Router 能力 `shareProviderModelFilterV1`。Client 先向 Router 预留受影响的 Share，收到确认后才在本机保存并发布 descriptor。Router 拒绝、连接失败或预留超时时，本机没有保存，编辑器保留输入。旧版 Router 需要升级才能发布带名单的绑定。已有市场租约的有效模型范围受保护。Router 中的历史 Share 限制由 Owner 预览并确认迁移。

模型名单的 `reserve`、`pending` 和 `confirm` 请求在签名和发送前递归排序 payload 的对象键，保留数组顺序。服务修改、分享绑定变更或导入收到预留回执后，Client 在本机提交，成功发布分享后立即在后台对账。备份恢复会清空协商过的 Router 能力，有预留回执时先在后台重新协商，再发布和对账。保存响应无需等待确认。普通保存和没有预留回执的首次发布不触发这次对账。

Client 按引用变更锁、Provider 写锁的顺序获取锁，在锁内查询回执并用本机生效的名单确认。后台对账最多等锁一秒。若 Router 已发布的名单与本机不一致，Client 释放写锁后重新发布对应分享，再取锁核对一次。预留响应丢失、锁忙或确认失败时，后续心跳仍会根据 Router 的待处理标记重试。

## 3. 代码分层

Client 身份恢复与市场离线下架遵循 [专项契约](client-identity-recovery.md)。普通离线回收保留公钥对应的原 installationId 和域名预留；Server 不因注册返回不同 UUID 静默替换已知身份。控制隧道就绪后再恢复 Share 及其后台元数据同步。Owner 市场下架不依赖原机在线，租约、清理和本机解锁分别协调，供应商账号及加密根密钥不参与身份修复。

本地初始化使用持久 `initializedAtMs`，Router 域名冲突不重开 bootstrap、不撤销既有本地登录资格；在租 Owner 的管理限制继续优先。Router 注册、Client/Share transport 与描述 ACK 分别判定，模型健康刷新经待同步队列等待当前身份及完整 spec 的活跃 actor。`blockedReasonCode` 与 connectivity 分阶段诊断直接解释恢复原因，避免把身份修复问题显示为未初始化或持续普通重连。

`src/lib.rs` 声明的顶层模块：

| 模块 | `.rs` 数 | 职责 |
| --- | --- | --- |
| `api/` | 60 | HTTP 路由、控制面、Web UI 资产、终端会话、请求/响应类型 |
| `proxy/` | 203 | 推理转发热路径：协议适配、流式改写、重试与降级、用量计量 |
| `domain/` | 89 | 业务模型与不变量：providers / accounts / sharing / usage / router / settings |
| `clients/` | 44 | 出站客户端：OAuth 设备流与刷新、Router 客户端、隧道、DeepSeek PoW |
| `repository/` | 27 | providers / accounts / shares / usage 的 SQLite 事务型权威库与 JSON→SQLite 迁移边界 |
| `state/` | 23 | 从 `state.rs` 拆出的后台调度器、in-flight 准入跟踪与账号/额度等状态编排 |
| `infra/` | 11 | 基础设施：存储、凭据加解密、HTTP 客户端、备份、时间、公网 IP、网络身份 |
| `logging/` | 4 | 日志初始化、审计、捕获缓冲 |
| `self_update/` | 5 | 版本探测、升级、重启 |
| 顶层 `.rs` | 15 | `state.rs`、`admin.rs`、`setup.rs`、`cli.rs`、`metrics.rs`、`client_tunnel_provision.rs`、`market_lease.rs`、`provider_identity.rs` 等 |

顶层文件（共约 46.8k 行）中 `state.rs` 单文件约 38.9k 行，仍是全仓最大的单点；其余依次为 `client_tunnel_provision.rs`（约 1.4k）、`admin.rs`（约 1.2k）、`metrics.rs`（约 1.1k）、`market_lease.rs`（约 0.9k）、`setup.rs`（约 0.8k）。

### 3.1 api/

- 平铺模块：`accounts` `providers` `shares` `router` `usage` `settings` `events` `backup` `self_update` `session` `logs` `models` `debug` `error` `request_audit` `provider_health_scheduler` `subscription_quota` `market_workspace` `server_store`。
- 子目录：`control/`（Router 控制面与 `/_share-router/*` 探针）、`providers/`（Provider 模型目录）、`invoke/`（`/web-api/invoke/*` 兼容派发）、`web/`（内嵌资产、运行时上下文、覆盖率视图）、`terminal/`（运维终端会话）、`types/`（对外类型）。
- 路由定义集中在 `app_router()`，是接口的唯一权威来源。

#### 安装级供应商模型目录

Router 通过签名的 [`GET /_share-router/supplier-models`](router-contract.md#4-_share-router-探针) 读取本地目录。网页与模型目录已有的完整结果按来源保存，查询只做本地合并，也可使用内置参考列表。缓存文件 `supplier-models.json` 限 3 MiB，原子替换，损坏时忽略。内容相同的被动观察不重复落盘。

进程启动 10 分钟后开始低速补齐，每次选一个账号，间隔至少一分钟。每个供应商和站点在发起请求前持久化刷新时间，24 小时内最多主动取一次。失败保留旧目录并标记过期，连续失败按 1、2、4、7 天退避。Claude 和 OpenAI 订阅仅使用既有观察及静态列表。禁用、待重新登录、冷却或租约锁定时不主动访问。

#### 初始化和本机凭据

`ServerConfig::is_initialized` 独立于本机密码。新安装持久化 `initializedAtMs`，旧节点可通过安装回执、已有凭据或注册身份恢复已初始化状态。隧道恢复还检查 Owner、Router 地址和子域名。CLI 和 Web 引导均不设置密码或发放登录凭据。Client 没有本机密码，也不在自身页面接收邮箱验证码：Owner 在 Router 登录页用邮箱验证码或 Router 密码登录，Router 签发一次性票据换取 Client 窗口会话（内存保存，重启失效）。首次登录同时确认归属，要求 10 分钟内的新登录。旧版留下的密码哈希在加载时丢弃，已初始化配置固定写入 `!`，防止回滚后出现首次设密。旧的密码与邮箱登录接口返回 410 `client_sign_in_moved`。

未启用密码时，运行时的密码哈希为空。保存到安装配置时写入不可验证的 `!` 标记，防止回滚到旧二进制文件后重新开放匿名设密。密码登录会话文件在启动时按凭据可用性和出租状态检查。支持 Router 登录时，安装完成回执 v3 签署版本号、`setupId` 和登录方式 `loginMethods`。仅旧 Router 明确返回字段不兼容的 422 时依次回退至 v2 和固定全掩码的 v1。回执不含密码。安装脚本从 `init --install-summary` 获取公网地址和登录配置，从 `config installation-status` 读取通知提交状态。

已初始化的本机页面可查看和复制 Client URL，打开后跳转到 Router 登录。仅直连未登录请求的 `/web-api/context` 返回 `auth.publicConnection`，只含公开网址和 `connected / connecting / stopped / failed` 状态。经 Router 验签的请求没有该字段。供应商启用分享并同步后，使用「连接」查看应用地址、复制配置、查询模型或发起真实测试。Router 通过同源接口按需返回 Key，查看、复制、刷新模型和测试均复用当前会话。使用 Client 窗口会话时，Router 通过隧道核验当前会话并返回仅可直连当前 Share 的专用 Key。重置个人 API Key 会使已复制的专用 Key 失效。分享链接仅定位卡片。租户及本地访问通过链接前往 Router，以自己的身份连接。

#### 关闭、卸载与平台下架

Client Web「设置」按 `/web-api/context` 返回的 `canManageProcess` 显示关闭和卸载。只有经 Router 签名转发、邮箱与 Owner 一致的会话有此权限，租户、API Token 及其登录产生的会话均无此权限。请求由 Router 在当前子域名上处理并检查当前归属和租约，要求 Router 与控制隧道在线。直连本机没有登录会话，不提供此入口。建议先升级 Router，再升级 Client。

执行前检查未结束的 Client 或 Share 租约、待结算事项、备份恢复、升级和并发操作。关闭前先停止挂售。卸载前可通过 `POST /web-api/owner/backup` 下载可迁移的工作区 ZIP，压缩前文件总量上限为 128 MiB。备份可能含供应商凭据和 `accounts.key`，请单独妥善保存。导出排除 `server.json`、安装私钥、隧道配置及登录会话。

- **关闭** 会先写入 `shutdown-latch.json`，停止接收新请求、结束终端会话并退出。Client 仅对实际托管当前进程的 systemd 或 OpenRC 服务尝试禁用自启。停用标记存在时，服务再次启动会直接退出。数据和子域名保留。在主机运行 `tokenswitch-client resume` 可恢复。若同时停止了对外连接，该命令也会登记连接恢复请求。`resume --no-start` 清除关闭标记并登记所需的恢复请求，不启动进程。
- **对外连接** 由直连管理员 API 停止。停止时写入本次停止标识并断开网页和所有分享连接。主机命令 `tokenswitch-client resume` 原子写入仅限本次停止的 `public-connection-resume.json`。启动时检查一次，运行期间只在已停止时每 2 秒检查。进程在申领锁内核对标识，复用连接管理流程恢复网页和所有仍开启的分享，然后删除请求。备份不包含请求文件，恢复时保留目标机的停止选择和本地标识。
- **卸载** 需要输入当前子域名确认。Client 在响应前持久化 `.tokenswitch-uninstall.json`，停止服务请求并等待数据库和后台写入任务退出，清理完成后回报结果并退出进程。卸载把主机还原到未安装状态：先清理应用持有的本地配置、密钥、业务数据、日志和备份，回报结果后删除 `/usr/local/bin` 下的程序（含回滚和暂存副本）、systemd／OpenRC 服务定义，最后删除数据目录本身。从其他路径启动的程序不删除。服务定义删除失败或运行在容器中时，保留空的 `.tokenswitch-client.lock` 和不含身份信息的 `.tokenswitch-uninstalled`，防止被重新拉起；此时成功执行新的 `init` 后才能重新启用，`resume` 不能恢复已卸载的数据。
- **下架** 可在卸载时勾选，也可单独从 Router 发起。默认卸载保留 Router 的身份记录和子域名。本人在线下架会请求本机清理。离线下架或 Router 所有者下架他人 Client 时，Router 释放域名并隔离旧公钥，本机保留数据。旧身份收到 `403 client_delisted` 后停止隧道和自动注册，保留本机设置，只有工作区无租约和待交接事项时才解除挂售锁。

远程卸载依赖 Linux 的 `/proc/self/fd` 和挂载信息。预检和执行都校验数据目录及子项，遇到未知文件、符号链接、嵌套挂载或自定义外部图片存储时拒绝自动清理。执行中断时保留待清理标记，下次启动优先重试，完成前不提供服务。公网页面可在隧道断开后向 Router 查询独立回执。本机直连在服务退出后无法继续查询，需在 Router 核实结果。仅收到受理响应或连接断开均不能确认清理完成。

### 3.2 proxy/

平铺文件按供应商与关注点划分，主要有 `forwarder.rs`（转发主循环）、`adapters.rs`/`transforms.rs`/`stream_transforms.rs`（协议改写）、`streaming.rs`、`retry_policy.rs`、`request_governance.rs`、`usage.rs`，以及供应商专属的 `claude_oauth.rs` `codex_models.rs` `codex_request_policy.rs` `copilot_model_map.rs` `copilot_optimizer.rs` `grok.rs` `kimi.rs`/`kimi_runtime.rs` `kiro.rs` `qoder.rs`/`qoder_runtime.rs` `deepseek.rs` 等；子目录 `providers/`、`execution/`、`forwarder/`、`kiro/`、`deepseek/`、`qoder/`、`trae/`、`codebuddy/`、`opencode_zen/`、`web_session/`、`codex_instructions/` 等。

Cursor 已于 `0141d00` 退役，`proxy/cursor/` 及其 h2 session、Responses continuation 和 Agent tool driver 一并删除；旧 Cursor 记录只读保留，迁移到 Grok Build。`proxy/tool_schema.rs` 现只修复 Codex Responses 拒绝的 JSON Schema 子集，不放宽有效约束。

### 3.3 domain/

| 子域 | 关键文件 |
| --- | --- |
| `providers/` | `store.rs`/`store_v2.rs`（S1/S2 存储格式）、`credentials.rs`、`registry.rs`、`matrix.rs`、`model_routing.rs`、`storage_migration.rs` |
| `accounts/` | `store.rs`、`oauth.rs`、`login.rs`、`claude_subscription.rs`、`grok_subscription.rs`、`capability_evidence.rs`、`subscription_expiry.rs` |
| `sharing/` | `shares.rs`、`invariants.rs`、`retired_fields.rs`、`router_contract.rs`、`share_router_domain.rs`、`credential_source.rs`、`token_period.rs`、`legacy_token_market_migration.rs` |
| `usage/` | `store.rs`、`query.rs` |
| `router/` | `namespace.rs` |
| `settings/` | `config.rs`、`ui_settings.rs` |

Provider 展示身份由 Registry + 本地 presentation 契约派生，作为协商后的
`appProviders.*[].providerIdentity` 同步到 Router；与 App 协议、执行/健康指纹及租约
不可变快照隔离。两产品独立消费版本化的同源图标数据，不共享或复制 UI 组件。
详见 [供应商展示契约](../provider/presentation.md)。

### 3.4 clients/

- `oauth/`：Claude、Codex、Copilot、Grok、Kimi、Kiro、Amazon Q、Qoder、CodeBuddy 和 Trae 的设备流、JWKS、刷新、模型目录与配额查询。
- `router/`：`client.rs`、`tunnel.rs`、`ingress.rs`、`control_store.rs`、`email_auth.rs`。
- `deepseek/`：含 `pow.rs`。
- 顶层：`coding_plan_quota.rs`、`ollama_cloud.rs`。

## 4. 强约束

Server 启动以本地持久状态就绪为监听边界，Router 注册和隧道恢复随后在后台执行。已提交的 SQLite v14 实例在启动时校验权威标记、核心摘要并恢复未完成请求，历史全检在就绪后分段执行。运行时按需读取报表、额度和健康证据，近期详情缓存受条数、字节与进程保留预算约束。启动与升级恢复的顺序、兼容要求和观测字段见 [启动恢复与历史用量](startup-recovery.md)。

以下规则来自根目录 [`AGENTS.md`](../../AGENTS.md)，在此复述以便架构读者一次看全；两处冲突时以 `AGENTS.md` 为准。

### 4.1 依赖方向

- `domain` **不得**依赖 `api`、`clients`、`proxy`。
- `proxy` **不得**依赖 `api/http` 或 `clients`。
- 转发热路径需要触发出站 OAuth / Router 客户端时，必须经由 `state.rs` 或控制面编排方法封装状态读写、锁与持久化策略。

### 4.2 状态写入

- 新代码禁止在 `state.rs` 之外对 `ServerStateInner` 的存储字段 `.write().await` 后直接改数据；必须走 `ServerStateInner` 的域方法。
- 跨存储写操作按字段声明顺序取锁：
  `config → providers → accounts → usage → shares → ui_settings → sessions → oauth_logins`。
- shares 写路径已收敛到 `mutate_shares_immediate` / `try_mutate_shares_immediate` / `mutate_shares_debounced` / `mutate_share` / `replace_shares` / `validate_share_invocation`；调用方不得再感知立即保存或 debounce 落盘细节。
- Share 用户配置通过 `userGrantEdits` 增量提交，并与显式 `userUsageEdits` 在同一 quota mutation 中完整校验、原子提交；未修改用户不推进 revision。Router 同步 RPC 与异步队列共用 `editContext`，成功回执和 Share 一同持久化，重试不得重复执行用量校准。Provider Bundle 编辑器冻结 Share 基线版本，未编辑到期项时保留原始绝对到期时间。
- Custom Provider Bundle 的协议/认证绑定修改走 `POST /api/provider-bundles/:id/rebind-custom` 或同义 Web invoke 的 preview/apply；完整草稿、Provider 版本与关联 Share 配置版本绑定到预览令牌。普通保存与显式重绑定共用候选校验和 Provider 提交协调器，多 App 原子提交；单 Provider 重绑定不能绕过 Bundle 边界。停用 App 不要求凭据或运行时。Web 编辑器在供应商已保存、分享保存失败时保留两个阶段各自的基线；网络写入结果不确定时先只读回查，不自动重复写入。
- Custom 的 `credentialSourceScope=surface` 只决定凭据独立存储，不禁止验证同源分享。分享域按有效服务/租户地址、认证载体、唯一主凭据和具名附加认证头判断同源；与转发共用唯一凭据解析规则，不按 App、Bundle ID、裸域名或无标签密钥集合猜测。仅规范化当前协议的终端版本后缀与尾斜杠；含查询、fragment、userinfo 或编码路径的模糊地址不参与复用。只读 `GET /api/provider-bundles/:id/share-preflight` 和 `get_provider_bundle_share_preflight` 不返回密钥或容量指纹，写路径仍在引用锁下重新验证。凭据变更沿用提交协调器刷新 HMAC 容量池，保留用量和用户授权；旧单 App 隔离池在完整性修复时重派生。显式重绑定也不得悄悄更换已被 Share 引用的兼容 Provider 类型；只改协议而不改有效凭据来源时容量池保持稳定。无法复用的单 App 隔离回退使用实际启用绑定，不取任意首项。


Buddy 的固定模型表单通过受认证的 `fetch_buddy_account_models` Web invoke 获取当前所选账号目录，支持尚未保存的新增和编辑草稿。预览作用域与 Provider 运行时作用域隔离，复用有界目录缓存和受审解析器；它不创建 Provider，也不保存模型选择。

Buddy Driver revision 3 仅从精确账号、站点和受审 CLI 通道目录读取模型的 `supportsImages`。图片输入在 Claude / Chat / Responses / Gemini 转换前校验原生结构，在 canonical Chat 边界按实际模型授权并校验数量、base64、MIME 与内嵌大小；auto 同时匹配图片、工具和推理需求，固定模型不兼容时拒绝。图片和 HTTPS URL 原样转发，不增加 Server 图片下载或生成能力。公开和管理目录及模型选择器使用同一能力投影，原请求体、内存、绑定、恢复和严格流终态边界继续适用。

Buddy 生成线格式集中在 `proxy/buddy_wire.rs`，保留 CLI 2.142.0 的受审请求行为；目录和认证使用各自边界。runtime 只合并结果完整、ID 唯一的相邻纯工具声明；完整结果被指令隔开时拒绝，不重排指令或吞掉结果。实时目录内部保存有界排除 reason 并计入常驻内存，管理发现只附排除数量，生成拒绝带固定原因，不放宽模型准入。上游默认推理档位选择与字段编码独立，未证实的新身份、编码或模型不自动启用。

CodeBuddy 和 WorkBuddy 的[模型发现](../provider/codebuddy-oauth.md#账号模型发现与调用准入)在账号预览中展示主目录和同账号只读对照。生成身份、模型兼容契约和能力检查共同决定可调用项。预览可以撤销同一账号快照的旧转发目录，无法为 Provider 授权。Share 只发布符合绑定策略的可调用模型。

CodeBuddy / WorkBuddy Bundle 的可选 `buddyLoginSite` 是新登录／导入的管理偏好，只接受 `cn` / `intl`，随现有多 Surface 原子保存和 revision 校验落盘；旧请求省略时保留原值。反代仍使用绑定账号 profile 的实际站点，偏好不参与 runtime fingerprint 或账号身份。Web 依次使用保存偏好、精确匹配产品/账号/身份世代的 `ManagedAuthAccount.buddy.site`、国际站作为默认值，派生默认不写草稿；绑定账号实际站点单独只读显示，未知不猜测。登录与导入互斥，进行中的操作固定启动时站点。

AuthCenter 的入口元数据与组件统一在类型化注册表中维护，并按 `/api/accounts/capabilities` 过滤；UI 矩阵审计对照 Rust 的托管账号 ownership 检查遗漏，既有 `trae_solo` 缺口以 `known_gap` 在 Web runtime contract 中登记，不能伪称已支持。CodeBuddy / WorkBuddy 使用各自入口和同一套已有认证组件；此处的站点选择仅在当前页面按产品隔离保留，账号行读取实际 `buddy.site`，账号管理不直接改写 Provider 绑定。成功导入即刷新共享视图，表单异步结果仍受原操作 scope 约束。

认证的完整草稿预检为 `POST /api/provider-bundles/validate-draft` / `validate_provider_bundle_draft`，要求管理员会话和 Provider 契约，使用与保存相同的候选校验；`shareEnabled` 表示待开启分享的意图，不允许绕过已存在的 Share 引用。该操作没有持久化或上游调用，不验证真实上游接受性，也不代替 apply 的版本/引用锁校验。Provider 修改只重新检查受影响 Share 的 Custom 来源约束，无关历史异常不阻塞其他 Provider。冲突细节使用固定 reason 和 App/Share 标识及无密钥认证描述；前端仅对真正的 revision/preview conflict 提示刷新。

保存前的连接检测为 `POST /api/provider-bundles/check-draft` / `check_provider_bundle_draft`，权限与上述预检相同。它用同一套候选校验在内存中编译草稿，再对每个启用的接口（或指定的一个 App）执行 `probe=models`（读取上游模型列表）或 `probe=request`（发送一条真实测试消息，可能计费）。未重新输入的密钥沿用已保存的值，响应不包含密钥。检测不写 Provider、Share、用量或健康记录，也不更新已保存 Provider 的运行状态；结果仅说明当时的上游响应，不能代替 apply 的版本/引用锁校验。没有模型列表的上游返回 `unsupported`，不等于连接失败。

#### 互换地址

站长从服务卡片进入「换供应商」。仅管理会话可调用 `preview_bundle_switch` 和 `apply_bundle_switch`，租客工作区没有这两个命令。两次请求都指定两项服务及其版本、当前地址 ID 和配置版本。确认后任一服务或地址有变化，必须重新预览。每个地址只可指向一个服务。接手服务没有地址时直接移交，原服务随后可以重新建地址。

地址保留子域名、启用和公开状态、授权名单、总额度、个人额度及用量、并发、到期日和只给自己用的设置。服务保留账号、密钥、模型和接口开关。交换全部接口、主接口、容量池、账号信息和供应商专属设置，重建运行时快照。每个受影响接口追加一条 `bundle_switch` 历史。地址原有的接口限制取与接手服务接口的交集，再按服务开关决定能否调用。原先没有限制时使用接手服务开放的接口。原限制即使覆盖了新服务的全部接口也不会变为不限。地址在版本、服务和容量池仍匹配时换回，可恢复上次收窄的接口选择和移交前的账号开关。个人工具授权依赖接口变更历史，切换后需重新确认，换回时也一样。

预览按当前可调用的接口和授权检查使用者，排除已经失效或额度用尽的授权。近七天成功请求按邮箱去重，站长本人另列。公开地址也计入近期实际使用且仍可访问的名单外用户。停用接口按近期是否有人使用分组，对方地址没有其他使用者时只提示这一点。模型判断使用请求名单和可确认的目录，跳过缺失、过期或截断的观测。统一转到固定模型时不以请求名判断不兼容。用量历史保留请求实际经过的服务，按人统计沿用地址和用户身份。

执行前核对市场状态。挂售、出租、市场授权或待结算、退役或归档、接手账号不可用、没有可用接口、按账号重置的额度跨容量池、无法计量的美元额度和引用冲突均会阻止切换。涉及已发布的模型名单时先走 Router 预留。请求准入与互换共用生命周期锁，默认有在途请求时仅返回数量，网页每两秒重试，最多一分钟。等候十秒后，站长可以在看到中断风险后选择「不等了，直接换」。执行命令的可选参数 `force: true` 只跳过空闲检查，仍持有准入锁并复核其他条件。已发送请求保留原执行对象、地址及用户记账身份，不向新服务重放。重试或长连接下一轮发现供应商变化时按现有冲突处理，可能需要重试或重连。两边在一次分享持久化成功后一起发布。Router 使用已有批量同步和失败重试，延迟或失败不会撤销本机保存。换回仍须预览并确认。

### 4.3 UI 独立性

Custom 认证推荐由 Registry 的 `defaultProtocol` / `defaultAuthSchemes` 权威声明，前端仅在新建或明确选择推荐时解析；保存的是具体 `customBinding`，编辑已保存记录时固定保留，不在运行时跟随新默认值切换。高级兼容设置默认折叠，普通密钥输入统一称为 API Key。纯 domain 的 `static_auth_carrier` 同时服务转发、分享同源校验及脱敏诊断，既有 v1 source digest 和容量池算法不变。

**服务名称**。同一工作区内，服务按编号区分，可以重名。首页、分享、账号、诊断、通知和使用统计显示当前服务名。统计只在返回结果时按编号取名，已删除的服务沿用请求记录中的名字。统计中的分享名与分享卡片一致，优先显示当前绑定的服务名。服务已删除时用分享自身的名称，分享已删除时用请求记录中的分享名。租客只读取当前租约工作区的数据。预设服务单独改名时，Web 的 `upsert_provider_bundle` 只提交编号、预期版本和名称。提交协调器校验版本并同时更新所有接口的名称和版本，不重写账号绑定、模型策略或分享设置。显示版本用于刷新快照，独立于运行时和健康指纹。

对外名称由 Rust 注册表决定。预设服务使用品牌名，自定义 HTTP 服务沿用用户填写的名称，无法识别的旧记录保留原名。新建分享默认使用对外名称。发给 Router 的服务信息、请求日志、健康结果、额度刷新结果和模型列表均使用对外名称。历史分享的独立名称和原始请求记录不回写。

新建自定义服务（`family.custom_http`）时，三个接口默认共用「不限模型」，不筛选请求模型。可按接口单独设置。选「都换成同一个模型」时必须自行选择或填写模型。编辑、复制和导入沿用原设置，旧记录缺字段时仍按注册表读取。

只有成功读到非空上游列表后，才提示沿用工具选择的接口缺少常用模型或固定模型未列出。提示不阻止保存。新建时，若默认测试模型未列出，保存会为该接口填入检测选出的模型，保留手填值。固定模式的健康检查最终发往固定模型，修改测试模型无法代替修正缺失的固定模型。

新建 GitHub Copilot 和 Kiro 服务时，按接口设置模型，默认不筛选请求。GitHub Copilot 的 Claude 和 Codex 都是「不限模型」。Kiro 的 Claude 不限模型，Codex 固定用 `claude-sonnet-4-8`，因为账号可能不支持 Codex 请求的模型。沿用工具选择时会转换模型名，绑定账号没有对应模型就返回错误。切回固定时预填原来的模型。编辑、复制和导入保留原设置。

这两类服务的健康检查和「模型调用」共用测试模型。新建时，Claude 默认用 `claude-haiku-4.5`，GitHub Copilot 的 Codex 默认用 `gpt-5-mini`。固定接口直接使用固定模型。自动选的测试模型不会写进连接说明。测试模型也需要账号授权。真实账号尚未验证。

Custom 新建显示名默认 `Custom Provider`，使用中性的滑杆图标，新建和编辑页面均不提供“快捷预设”。启用 App 与协议/认证默认值仍以 Registry 为准，接口启用、上游协议、高级认证兼容设置和模型策略通过各自的表单明确配置，不通过连接模板批量覆盖。Registry 中的 Custom recipe 仅保留为兼容声明和覆盖证据，不作为 UI 操作入口；`claude_auth` 等协议能力不受影响。既有名称、图标、绑定、模型策略与凭据不做自动迁移，缺失 Custom 图标仅在展示层使用默认图标。

Web UI 只以本仓库产品需求、Server API 和 `assets/contract/web-runtime-contract.json` 为实现依据；禁止从 tokenswitch 或其他外部项目批量复制组件、样式、locale 与页面结构。

### 4.4 自动模型健康检查

Server 与 Router 的代表接口监测固定使用 **Codex → Claude → Gemini**，仅跳过未启用、无有效绑定或不支持可执行探针的 App；不按最近成功、失败、限流或额度切换接口。Share 按自己的启用范围选择一个代表 App。存在活跃 Share 的 Bundle 按这些 Share 的代表目标调度；没有活跃 Share 的 Bundle 则选一个 Bundle 代表 App，普通独立 Provider 仍按自身探测能力检查。

Router 主调度 UTC 半小时槽，Server 本地 scheduler 兜底：同一 App/Provider 最近 45 分钟已有相同 health fingerprint 的 Router cycle 结果时不主动探测。两者使用同一 Provider 执行锁；本地先检查时，Router 可复用同 UTC 半小时、同 health fingerprint 的原始 scheduled 结果，保留原测试时间、状态和重试次数，持久化后才通知 Router。手动测试和后续确认不替换已固定的周期结果；等待执行的本地目标和 Router batch 在持锁后重新核对当前选择。既有同接口重试和瞬态失败确认仍可能消耗额外请求，单代表接口不等于强制每槽一次网络调用。

真实流量即健康证据：Router 在当前 UTC 半小时槽内已观察到该 Share 任一到达上游的成功请求（不限 App、模型、账号或任务类型；模型目录、健康端点、count_tokens 等本地应答除外）时，直接把该槽记为请求验证成功并跳过探测。Server 本地兜底同理：最近 45 分钟内，该 App/Provider 直接服务过、或绑定它的任一活跃 Share（不限 App 与 Provider）经过过一次到达上游的成功请求时，不主动探测。成功指非健康检查请求（用户请求与内部补充请求均可）以 2xx 完成、流正常结束（`completed` 或非流式）、未被中断、取消或交付失败；不比对 health fingerprint 或模型。

本机每半小时完成代表接口检测及必要的复查后，按首页近 24 小时的统计查找连续失败至少 3 次、末次失败已过 10 分钟的接口。每个符合条件的接口用自己的健康检查模型发一次请求，可能消耗额度。其他接口近期成功不会阻止这次检测。本轮已经测过的代表接口不重复测。只检测已启用、支持检测的接口，跳过需要重新登录、账号额度受限、OpenCode Zen、已退役和已归档的服务。沿用接口执行锁、后台资源限制和最多 3 个并发，不重试、不追加确认。保存检测设置只刷新代表接口。

恢复检测成功后，本机在 `provider-health.json` 的 `streakRecoveries` 中单独保存成功快照。首页和异常通知按接口、配置版本和运行时指纹核对，较新的成功证据清除该接口的连续失败。复测失败保留原次数和原因，不触发新通知。恢复检测不覆盖分享的健康快照，不写分享检查记录，也不通知 Router，不参与周期结果复用、信誉和调度。单独限流不触发异常通知，额度用完按通知设置处理。已通知的服务在异常全部消失、对应接口有新的成功证据后按原规则通知恢复。恢复通知发出后一小时内再次异常，等满一小时仍异常才再次提醒。

旧 `testApp` 字段只保留 wire/storage 兼容，不再允许人工指定自动检查接口；Web UI 只读显示自动结果，无探针时显示不支持。旧接口的 Bundle 测试模型不自动迁到新的代表 App；模型优先级为本 App override → 属于本 App 的 Bundle override → 本 App Server 默认值。每 App 的 `modelProbe` 仍服务手动诊断，手动连接测试可逐接口执行，不改变自动调度策略。历史其他接口记录保持真实，不删除或重写为新策略的结果。代表性探测不证明其他未测接口可用；本策略减少重复探测，不消除上游免费模型的全局限流。

手动验证与周期统计分层：受认证的 `/_share-router/share-runtime` 根响应可额外返回 `manualModelHealth`（最新真实手动结果及有效期内最新非正常结果，最多两条）和 Server 当前 `modelHealthDegradedThresholdMs`。证据来自当前代表 App、Provider、测试模型及 health fingerprint 完全匹配的已接受 `tokenswitch-manual` 检查日志，有效期 65 分钟；保留原始检查状态和耗时，不用调度的容错可用状态替代，也不传出错误正文或账号。Router 用它更新独立 `liveModelHealthStatus` 卡片投影，不改写周期槽、热力图、信誉、service readiness、调度或结算。最新非正常结果随同交付，避免断线期间多次成功点击掩盖先前失败。该扩展仅在控制响应根对象，不改变 descriptor 签名或旧契约结构，支持新旧版本交错升级。

检查结果、调度资格和隧道连通性是独立信号。Share runtime 保留真实的 Healthy／Degraded／Unhealthy 观测；即使首个瞬态失败仍暂时允许调度，HTTP 429 也不能显示为成功。Router 以当前代表 App 和当前配置的固定周期证据统一卡片颜色：检查异常先黄，最近三次全失败红，证据缺失或过期灰，恢复需逐步排出最近失败；不据此改动 Server 的瞬态容错或市场资金结算。

Web 的 `get_provider_health` 只在 `unhealthy` 时返回 `failure_reason`，其他状态为 `null`。它优先按错误码解释，无法识别时用 HTTP 状态码兜底，不解析错误文字。此字段只用于展示，不写入快照，不参与可用性判断、复查或 Router 上报。

首页优先提示账号需重新登录和真实请求连续失败。有检测权限且接口支持检测时，每行连续失败提示都可点「重新检测」，用该行接口的已保存配置执行手动模型检测。各行独立显示进度和失败原因，成功后提示恢复，同时刷新首页用量和接口健康状态。其余服务可从卡片查看检测原因、时间和建议，或用已保存的配置运行一次模型检测。检测结束或取消时，页面立即重新读取对应接口的健康状态。诊断按所选接口展示上次检测，只有所有者能在这里查看已脱敏的历史错误。

首页「异常」按服务去重，包含需要重新登录、已启用接口的真实请求连续失败，以及支持检测且已确认异常的服务。待复查、响应较慢、待检测、已退役和已归档的服务不计入。设置中的「连接状态」只检查与 Router 的连接，「N 项需要处理」按 Router、客户端隧道和每个有问题的分享分别计数，包含已到期和额度用完的分享。启用中的分享只有独立隧道已连上且无错误才计入已连接数。没有运行记录时显示「未连接」，续期重试时仍需关注。普通暂停单列，完整性校验失败或同步出错的暂停仍计入问题。服务异常数取自首页，可点「查看」筛选。

### 4.5 Antigravity OAuth 退役

Server 对历史 Antigravity 类型保留退役响应。启动与备份恢复先清理 Share 引用，再清理供应商及账号凭据。多绑定 Share 保留可用接口并通过既有 descriptor 同步。单绑定 Share 通过已持久化的删除操作通知 Router。有 Market 权益或终止确认待处理的记录继续由现有结算路径管理，清理任务等待这些引用解除。[迁移与历史数据](../provider/antigravity-oauth.md)

### 自动升级与在途请求

自动检查沿用现有下载、校验和备份流程。完成后，安装目录对应的状态根目录中，`upgrade-state.json` 以 `restartPending` 和 `autoStagedAt` 标记自动暂存。后台固定这次提交，连续空闲 10 秒后重启，最迟在暂存完成 6 小时后尝试重启。即使到期，也要在命令锁内核对任务、运行状态、租约、策略和原有重启条件。关闭自动升级会保留暂存。重新开启或进程重启后沿用原期限，重新观察空闲。人工暂存和没有时间标记的旧任务由人处理。手动升级和委托升级沿用原有重启选项。

HTTP 请求从推理准入计到响应体释放。WebSocket 建连后仍持有内存许可，只有实际处理的轮次计入在途数。通过签名 POST 提交的轮次沿用 HTTP 计数。最后一次请求结束时记录单调时间，短请求也会重置空闲计时。到期重启仍沿用 40 秒停机等待。

升级前的程序启动独立助手。新助手根据启动进度等待并预留回滚时间。重新启动的程序与任务目标提交匹配时，任务恢复成功，清除旧失败原因和待重启标记。

重启助手确认恢复成功后，把启动失败的提交（`failed`）或主动退回前的提交（`rolledBack`）及时间原子写入同目录的 `upgrade-skip.json`。自动检查只跳过匹配的提交。下载和校验失败可重试。手动装回该提交并通过健康和版本检查后清除记录。记录不可读时告警并忽略。

`get_admin_version_info` 可返回请求总数 `activeRequests` 和 `autoUpgrade`。等待时给出提交和截止时间，跳过时给出提交、原因和记录时间。租客沿用当前租约的精简响应，不返回请求明细、任务日志或进程信息。

### 统一资源管理

`src/infra/resources/` 负责容量探测、运行压力采样、准入和缓存预算。启动时按可用 CPU、物理内存、cgroup 及运维上限确定工作线程与队列容量。运行期间采样内存余量和 PSI，资源收紧时先减少新增工作，保留已接纳请求的许可直至响应体、升级连接或阻塞任务结束。登录按原有 Argon2 参数预留工作空间，签名控制读有独立名额。共享保留字节和单请求内存预算用于限制持有的数据，两者都无法覆盖完整进程 RSS。

请求体、流事件、SQLite 查询与缓存、历史预热、价格快照、SSH、后台探测和确认批次使用同一套预算。部署脚本处理平台安装和服务管理。[资源预算与 Alpine 验证](../guide/alpine-128.md)记录低容量下的行为和验收条件。

## 5. 相关文档

- 协议与 Router 契约：[`router-contract.md`](router-contract.md)
- 本地持久化与数据布局：[`storage.md`](storage.md)
- 用量计量：[`usage-accounting.md`](usage-accounting.md)
- Share 访问模型：[`../share/access-policy.md`](../share/access-policy.md)
- 文档索引：[`../README.md`](../README.md)


WorkBuddy 中国站个人账号的每日签到由账号控制面持有，供应商配置页独立设置。首次保存有效绑定和迁移无显式策略的旧绑定时默认开启，默认起始时间为北京时间 09:00。保留显式关闭和自定义时间。最后一个启用的绑定移除或原生授权失效时暂停自动提交，待确认的提交可在凭据有效时只读核对。供应商管理接口将重新授权与控制台会话失效分开，原账号重新授权须匹配产品、站点、UID、企业身份及当前账号版本。账号存储中的 `buddyCheckins` 随 JSON / SQLite 原子持久化；`state/account_checkin.rs` 封装身份/生命周期围栏、状态先查、持久化意图、单账号任务和重试调度，外部签到 HTTP 仅在 `clients/oauth/codebuddy/checkin.rs`。所有 App / Provider / Share 共用账号结果，推理路径和 Router 不执行签到。确认后仅更新实际资源包并复用现有账号 metadata / Router 同步，不更改官方用量、分享额度和推理冷却。具体合同见 [WorkBuddy OAuth](../provider/workbuddy-oauth.md#中国站个人账号每日签到)。


WorkBuddy 与 CodeBuddy 每天按账号 ID 和调度时区的日期生成 0–600 秒的随机延迟，叠加在设置的签到时间上。临近午夜时按当天剩余秒数缩短范围。后台与管理界面共用同一计划时间，重启不改变当日偏移。手动签到和重试不增加延迟。

国际个人账号共用账号级调度，CodeBuddy 与 WorkBuddy 按各自登录身份隔离绑定、刷新、计费来源和回执。[CodeBuddy 国际个人账号](../provider/codebuddy-oauth.md#国际个人账号的签到权益)在首次有效绑定或迁移无显式策略的旧绑定时默认开启签到，起始时间为每天 09:00，保留显式关闭和自定义时间。后台初次获取时区只查询状态。原登录域明确返回签到状态后优先使用有效活动时区，仅缺少时区时可按北京时间调度，独立保存调度来源。每次提交前复核未签状态、资格、绑定和调度来源。时区异常或来源变更时暂停提交。国际 WorkBuddy 默认关闭，仍须提供有效活动时区才能开启定时签到。

成长任务、旅行、活跃和抽奖仅限 WorkBuddy 中国站个人账号。首次有效绑定或迁移未保存活动策略的账号时，默认开启活跃日历同步、昨日补签和 7、14、28 天独立奖励兑换。后台遵守保留卡数，每天最多自动用卡一张，逐次核对官方资格。计费签到和活动策略分别保存。已有活动策略优先，备份恢复后活动自动化暂停。

“成长任务”和“猫猫旅行”共用首次领取策略。开启后，后台先接取尚未接取的 `single` 新手任务并回查进度，`auto` 和 `beginner` 跳过接取。接取和领取分别记录操作编号。首次领养需要官方确认新手任务已完成、尚未拥有 Buddy 且本人已同意协议。手动同步可只读对照官网任务状态。本人确认协议和领取共用一次操作编号，分别在提交前检查当前授权。后台只向固定成长域提交，回查拥有状态后关闭一次性授权，保留旅行策略。

### R5 公共计时和驻留所有权

统一 `TimingSlot` 在 Registry 已解析的执行 driver 边界准入全部 29 个 ProviderType；两个隐藏网页 driver 分别使用固定 `grok_web_session` / `perplexity_web_session`，共 31 个有限标签。一次 request 的 Provider/surface 固定，既有恢复各自开始 attempt。首语义排除 role-only、空 delta、keepalive/usage；HTTP 只记 body handoff。DeepSeek completion 的 headers 等待不包含 session 创建与 PoW；网页完整缓冲后才观察语义，未改成 token 流式。没有单请求预算的 driver 只附生命周期 token，实际传输及响应 Bytes 的 clone/slice 延续最后 owner；既有预算回调保留。

DeepSeek session 与 Trae catalog 使用共享不可变 payload，索引、payload 和 64 个独立活动 single-flight 都接进程父账本。DeepSeek 保留 256条/30分钟；Trae 保留128条、32 MiB缓存、8分钟fresh/24小时stale，超本类缓存上限时可返回仍计费的当前结果而不发布。替换、淘汰、失效与缓存析构不提前释放仍被调用方持有的对象；容量错误为503，不能触发登录失效或跨scope恢复。

网页 runtime 在发网前为每个配置scope预留受限 session/auth 槽（最多1024 scope，session id≤512字节）；401/403失效标记不因TTL、容量或降低父限额而消失，仅凭据/配置scope代际变化或删除收回。无生产task写入。旧八类与Kimi/Copilot既有预算不重建。上述为逻辑估算和所有权边界，不是RSS全覆盖或性能收益；合同见 `assets/contract/r5-shared-core.json`，真实operation仍live_pending。

## 在线 Client 租约的管理接口审计

`market_lease::Workspace` 在 installation 目录锁内恢复操作日志，以进程重启清空上一工作区的缓存、连接和后台任务。认证层先校验 Router ingress，再按 Axum 匹配的路由模板、命令名、租约域名和本地 grant 校验角色。以下分类覆盖已上架或租期内的 Web/API 入口；新增路由需要显式进入对应清单。

| 入口 | 租期内允许的身份及范围 |
|---|---|
| `/_ctl/market/{check,command,status}` | 仅带 installation 控制密钥 HMAC、有效时间和一次性 nonce 的 Router。命令必须满足持久化序号和租约状态。 |
| `/_ctl/market/{upgrade,upgrade-status}` | 带 installation HMAC。租期内按有效 grant、租约 ID 和买家身份授权，只能查询同一租约的任务。空闲时仍按 owner 委托校验。 |
| `/_ctl/` 中的 Share 管理回执 | 已签名控制通道，固定的 Share 设置、配额、核验与撤权处理程序；租期结束后可完成对账。 |
| `/web-api/market/{workspace,token,backups}`、备份恢复 | 当前租户可操作当前工作区。通过租户域名和 Router 买家账号验证身份。备份按文件白名单导出和校验恢复，排除 installation 身份和日志。 |
| 账号与 Provider、Share、用量、Web invoke | `api/market_workspace.rs` 的 `tenant_path` 与 `workspace_command` 列出允许的路由模板和命令。需要租户域名和与授权一致的已验证身份。 |
| 推理和 Share 内部观测 | 仅当前租约域名下已签名的 Share 路由。回环推理另外检查真实连接对端、租户 Bearer 令牌和 `X-Workspace-Share`。 |
| 安装身份、Router 绑定、Web Terminal | 租期内关闭物理控制台与本机管理。开租结束已有 PTY，租户也无法使用 Web Terminal。 |
| `/web-api/market/upgrade-policy` 与受控运维命令 | 租户在本租约目录保存自动升级策略，可重启、升级和回滚至支持独占管理的版本。操作回执按租约保存。 |
| 静态 Web、版本、健康与登录引导 | 可以启动页面和认证流程。其余管理请求按默认拒绝处理。 |

owner 的操作系统 root 权限仍能直接读盘。买家在结账时确认该边界。Router 确认交还后，owner 重新在 Router 登录即可进入控制台。控制消息、报价和退租线格式见 Router 的 docs/architecture/protocol.md。

### 上架检查与每小时出口复查

Router 仍向 `POST /_ctl/market/check` 发送仅含 `challenge` 的请求。Client 先向 Router 回调出口 challenge（限时 4 秒），成功后同时采集硬件信息、检测 OpenAI 和 Claude。每家从发起请求到读完响应体最多 3 秒。整个处理过程限时 8 秒，给 Router 的 10 秒超时留出余量。Client 不另设定时任务。

成功回应在原有字段外增加 `aiReach`，例如 `{"openai":"unknown","claude":"blocked"}`。每家只返回下表中的三种状态。旧版 Client 缺少该字段时，两家均按 `unknown` 处理。

| 状态 | OpenAI | Claude |
| --- | --- | --- |
| `ok` | HTTP 401 且 `error.type` 为 `invalid_request_error` | HTTP 401 且 `error.type` 为 `authentication_error` |
| `blocked` | HTTP 403 且 `error.code` 为 `unsupported_country_region_territory` | HTTP 403 且 `error.type` 为 `forbidden`、`error.message` 为 `Request not allowed` |
| `unknown` | 其余响应或检测失败 | 其余响应或检测失败 |

Client 通过 `outbound_client_builder()` 沿用模型请求的出站代理，分别向 `https://api.openai.com/v1/models` 和 `https://api.anthropic.com/v1/models` 发送匿名 GET。请求不携带账号、Cookie 或 API Key，不跟随重定向，每个响应体最多读取 16 KiB，不记录响应体。连接失败、超时、验证页、超长响应、429 和 5xx 只影响对应服务的结果。检测结果不影响出口回调、硬件结果或上架，也不保证具体账号可用。
