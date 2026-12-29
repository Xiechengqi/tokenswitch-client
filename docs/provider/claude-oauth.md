# Claude OAuth 单账号反代

本文描述 tokenswitch-client 对 Claude OAuth 的生产边界、运行时约束和验收方式。目标是把一个明确绑定的 Claude OAuth 账号稳定暴露为 Anthropic Messages API，不提供账号池、负载均衡或跨账号故障转移。

## Share 搜索、续接与限流

- 受能力策略约束的 Messages 请求按顶层工具及 system 消息中内联定义的并集授权和预留。同一资源只预留一次。移除工具不会抵消同一请求中的声明。自定义工具名称不构成托管搜索授权。
- Thread 续接按 `thread.previous_message_id` 读取同一 Share、用户和绑定保存的能力记录，重新核对权限。缺少记录时需重建上下文。历史能力按并集保守预留，实际扣费仍依据用量证据。
- Haiku 5.5 支持 Claude Code 2.1.355 的 128000 Token 流式搜索子请求，其他辅助请求沿用 8192 上限。识别为原生辅助请求不授予 Share 权限。
- Fast 专用额度不足只影响本次请求。直接 429 和缓冲 JSON 中的相同拒绝向 Router 标明请求范围。已开始的 SSE 保留错误帧，不重放生成。普通模式仍可使用，真实账号和模型限流保护继续生效。

## Opus 5.6 与 Sonnet 5.6

两个精确模型 ID 为 `claude-opus-5-6` 和 `claude-sonnet-5-6`。Claude OAuth 在原始请求模型过滤后识别这两个 ID 的 `5.6` 写法、可选的 `anthropic/` 前缀和 `[1m]` 或 `[1M]` 后缀。1M beta 仍取决于最终发送模型。目录声明 1M 上下文、128K 最大输出、文本与图片输入、五档 effort。订阅权益、组织保留策略和实际价格需分别核实。当前 tariff 没有适用规则时按原有机制显示未定价。

- Messages 和 CountTokens 统一拒绝强制工具选择，移除不兼容的采样参数。原生请求省略 thinking 时保持省略。旧式正数预算 `enabled` 转为 adaptive 和 medium，`disabled` 或 `between_tools` 转为 adaptive 和 low，显式合法 effort 优先。用户的生成上限保持不变。生成请求不支持 assistant 预填或 OAuth Fast mode。
- 原生签名和 redacted 块原样保留。原生前缀保持不变时沿用上游绑定策略。重建、修复、Thread 续接且带签名历史时，未显式指定策略才补 `drop_block`。转换器区分没有产生 thinking 的配对工具轮、推理记录丢失和 ID 不匹配。空文本清理不触碰工具输入、结果和签名内容。
- 兼容转换仅对显式搜索声明生成 `web_search_20250305`，保留域名限制、粗略位置和次数。无法保留权限时拒绝。过滤后的工具集合不会重新加入搜索。严格工具和输出 schema 拒绝已知不兼容的关键字，顶层与内联严格工具合计最多 256 个。
- 原生响应保留 `schema_enforcement_failed` 与实际 usage。兼容转换等待结构化结果终态后才发布工具参数或最后一段 JSON。失败时 Responses 返回 `incomplete`，Chat 返回 `length`。未完成的调用不作为成功 Thread 保存。空 thinking 进度中的 `estimated_tokens` 不参与计费。
- 不自动切换模型。显式 `fallbacks` 需匹配所声明的 beta 和 Provider 模型策略。固定模型不接受回退，配置了过滤器时拒绝无法校验目标的 `default`。手动网络测试使用 256 个输出 token 的上限和 low effort，核对实际模型、非空文本与 `end_turn`。该测试不代表真实使用场景已验收。

分别运行 `node scripts/smoke/claude-real-receipt.mjs --operation opus_5_6` 或 `--operation sonnet_5_6` 验收私有回执。两个型号各自保持 `live_pending`。

## Fable 5.2 与 Claude Code 2.1.354

当前 wire profile 为 `claude-code-2.1.354-audited-2026-12-22`，公开 npm 原生包完整性、静态标识与只读参考捕获分别记录在 wire-profile / reference-delta 合同。能力表明确包含 `claude-fable-5-2`；模型目录不执行网络探测，也不授予账号上游 entitlement。

- 原生识别同时校验新版 JSON 编码 `metadata.user_id` 与旧 `_session_` 格式；UA 单独不能确认原生客户端。header/body 会话身份冲突拒绝。
- 已审计 preserved-thinking 模型回放签名历史时，仅在合法 thinking 模式且调用者没有显式策略时补 `prefix_mismatch_behavior=drop_block`；不伪造签名，不清空全部历史。
- Claude OAuth 的 OpenAI/Responses 适配按模型能力保留 `xhigh`、system 角色及文本/cache 分块；其他上游保留原规则。中途 system 必须能放在合法 user/assistant 边界，无法无损放置时明确拒绝。
- Thread 的实际成功 beta、工具别名和政策摘要保存在 `claude-thread-profiles.sqlite3`。它是可丢弃的协议恢复缓存，不是消息数据库；不存 token、prompt、工具参数或 thinking。默认 24h，最多 1024 项/8 MiB payload、单项 64 KiB，SQLite 文件页上限 16 MiB，I/O 在 blocking worker 完成。缓存不参与账号选择，也不纳入配置备份。
- Thread 绑定 Share、调用者、session、Provider revision/runtime、账号 durable owner/auth identity generation、上游 URL 和模型。受控同账号 token refresh 可保持命名空间；删除重建、身份/绑定变化不能继承。仅在语义成功终态后提交；未知/过期/政策冲突返回 409，需完整历史重新 `thread create`。仅内存的旧 Thread 需要重建。配置与绑定不变时，读取 2.1.321 的持久快照会恢复原始大小写并沿用已获准的 beta，成功续接后才为新消息保存新版快照。后续 CLI 补丁版本与 Thread 兼容策略分别维护。
- 本地流式错误以 `event:error` 终止，不再附加成功形态的 `message_stop`。快照提交失败不能发布成功响应，但已观察到的上游用量仍须记录。
- 搜索历史兼容仅清理失效搜索引用，保留有效结果及其他 citation。非法 schema property 名默认本地拒绝；`TOKENSWITCH_CLAUDE_SCHEMA_DESCRIPTION_FALLBACK=true` 只对非 strict 工具显式启用描述式兼容，`strict=true` 永不静默放宽。

真实验收必须单独运行 `node scripts/smoke/claude-real-receipt.mjs --operation fable_5_2`，提供 `.env.example` 中独立的 Fable 5.2 Provider/Share/model/receipt，以及真实账号、控制面和 Router Share 输入。该 operation 使用明确的 Max 20x 测试账号，不代表声明其他套餐没有权益。receipt 要覆盖工具/逐轮控制、现代 metadata、thinking binding、Thread/刷新/重启/断网/compact，旧 5.1 receipt 与单轮 ping 均不能替代。所有 fixture 仍只证明合同，真实接受性保持 live_pending。

## R5 离线协议差分（历史基线）

`assets/contract/r5-claude-oauth.json` 固定 CLIProxyAPI `681ce41b` 的 committed-source 摘要和本仓合成输入。实际转发样例覆盖 native leading/mid-conversation effort、空白 thinking、缓存 eviction/diagnostics、两轮工具别名业务数据不透明性，以及四种兼容路由的 JSON/SSE refusal；复用已有独立 CountTokens beta、限流分类、终态与取消所有权合同。此处只有 `claude.official_oauth` 是正式 Registry Profile，兼容入口覆盖不等于增加 Bundle Surface 或账号权限。

参考实现的 detached drain 只有 64 KiB 字节上限，无 deadline 的上下文可脱离取消，因此未迁入。本仓继续在完整 native message_delta/message_stop 后结束并释放真实上游 owner；不复制 TLS 指纹或改变 CLI 版本、连接池及刷新重试策略。所有真实 operation 仍各自 `live_pending`，样例不能证明厂商接受性或延迟收益。

## 混合 Provider 会话的空白 thinking 历史

Claude CLI 的会话可能先后保存 Claude、Kimi 等不同 Provider 的回复，即使后续请求仍声明同一个 Claude 模型名。其他 Provider 生成的 `{"type":"thinking","thinking":" ","signature":""}` 不能作为官方 Claude 的签名思考历史回放；`each thinking block must contain non-whitespace thinking` 是请求历史校验错误，不是网络断线或 CLI 版本门槛。

官方 Claude OAuth 的 Messages 与 CountTokens 在出站前只清理 assistant 顶层 content 数组中的无签名空白 thinking（空字符串或 Unicode 空白，签名缺失、null 或空白）。原生 CLI、SDK 与第三方客户端使用同一条规则。正常签名（包括未来未知格式）、带签名空 thinking、有效 redacted thinking、工具 ID/参数/结果及逐轮控制都保留；工具业务数据中的同名字段不递归清理。清理发生在最终 CCH 之前，不添加消息存储，不改变模型、账号、权限、beta 或 thinking 模式。

如果清理会让某条 assistant 消息完全变空，Server 在出站前返回带消息索引的 400，而不是删除整轮历史或伪造占位文本。客户端需要移除该空轮或重建会话历史。上游若仍返回空 thinking 校验错误，不得进入关闭 thinking、改写全部签名历史或工具的降级重试。SSE 的空起始块和分片仍按原生命周期处理，不把完整请求历史规则套在尚未完成的响应流上。

合成合同在 `assets/contract/claude-thinking-history.json`，只证明本地处理边界；已有会话续聊与 Opus/Fable 真实接受性仍需受控验收，不能由 fixture 提升为真实通过。

## 能力边界

- 对外入口为 Router 暴露的 Share URL 下 `POST /v1/messages` 及对应的 `count_tokens` 路径。
- Share 精确绑定一个已启用的 Claude Surface；OAuth Provider Bundle 必须绑定一个明确账号。
- 同一个 Share URL 也可承载该 Bundle 已启用的 Codex/Gemini Surface。
- 不按并发、配额、健康度或错误类型切换到其他 Claude Provider 或账号。
- 可在同一 Provider、同一账号上执行文档中列出的有限重放。

这条边界用于避免一次生成请求被两个账号同时执行、重复计费、上下文漂移，以及刷新 token 在账号之间串用。

## 入口鉴权

客户端只连接 Router Share URL，并使用 Router 用户令牌。Router 转发到 Server 时附加签名 ingress context；Server 必须同时验证 Router 身份和非空 Share 身份。

- 未签名请求返回 `401`。
- 签名有效但没有 Share 身份的 client-lane 请求返回 `403`。
- 客户端提供的 `Authorization`、`x-api-key`、Share header 或 Provider header 都不能替代签名 context，也不能改写 binding。
- `15721` 不签发或接受本地推理 token，不提供 `/r/:key` Provider 入口；该端口只承载管理 UI、控制面、健康检查和 Router 内部 ingress。

Router ingress v2 使用 `tokenswitch-router-ingress-v2` HMAC 域，并把 method、完整 path/query、实际发送 body 的 SHA-256 和每次请求唯一的 request ID 一起签入 context。Server 先验证 envelope HMAC 和 Router/installation 绑定，再按普通请求 2 MiB、媒体 32 MiB、Codex Images 48 MiB 的上限读取 body，随后验证 request binding 并登记最多 16,384 项的 replay cache；method/path/body 篡改或同 installation 下 request ID 重放均返回 `401`。replay cache 满载且没有过期项可清理时拒绝新请求，不驱逐仍在有效期内的记录。v1 只兼容到 `2026-09-08T00:00:00Z`（含边界时刻），之后 fail closed。

## Provider 与账号固定

Share 请求的选择过程如下：

1. 从已验证 ingress context 解析唯一 Share，并读取其 Claude binding。
2. 编译后的 RuntimePlan 必须与该 Surface 的已提交 revision 一致。
3. 解析 Provider Bundle 的不可变账号绑定。
4. 检查账号登录状态、配额/冷却状态和并发上限。
5. 必要时先完成该账号的 token refresh，再获取该账号的 in-flight lease 开始转发。

Share 不存在、没有 Claude binding、Surface 已禁用、账号需要重新登录、账号处于冷却或并发已满时，请求直接失败。系统不会查找第二个 Claude Provider。

首次上游 `401` 需要强制刷新时，当前 inference lease 会先释放；刷新成功后只为同一 Provider、同一账号重新获取 lease 并重放一次。这样 refresh 网络等待不占用生成并发槽，也不会借刷新机会切换身份。

Gemini 的首次 project discovery 使用独立 operation lock，不复用 token refresh 锁，也不在网络探测期间占用账号 inference lease。该隔离保证跨协议共用账号基础设施时不会因无关控制面操作阻塞 Claude 请求。

## OAuth 刷新一致性

Claude 刷新端点返回 HTTP 400、`error=invalid_grant`，并明确给出 `error_description=account_on_hold` 或 `error_uri=https://claude.ai/restricted` 时，首次失败即为该账号持久化 `needs_relogin`。重启后后台刷新和 401 强制刷新都会等待重新授权。同账号重新授权会更新代次，旧凭据的延迟错误无法写回。

Claude OAuth refresh token 可能在刷新成功时立即轮换，旧 token 随即失效。因此刷新提交遵循以下顺序：

1. 在账号单飞锁内调用 token endpoint。
2. 校验响应与账号身份，构造候选 AccountStore。
3. 原子写入完整 `accounts.json` 候选快照。
4. 写入成功后发布内存快照。
5. 如果写入失败，仍发布新的旋转 token，进入 persistence degraded，并返回 `503`。
6. 后台以 1 秒起步、最大 60 秒的指数退避重试完整账号快照。

降级状态使用带失败代次的原子状态。旧的成功重试不能清除更新一代的落盘失败，避免错误地恢复 readiness 后在进程重启时丢失最新 refresh token。

刷新 token 与 profile/quota enrichment 分离。profile 请求失败不会污染已经成功的 token 轮换提交。

OAuth endpoint fallback 只用于明确的 connect-stage 网络失败（请求尚未送达 token endpoint）或 endpoint unavailable 状态（如 404、405、410、501、502、503、504）。请求送出后的响应头/响应体读取失败不会 fallback，避免在服务端已轮换 refresh token 时用旧 token 再请求备用端点。`invalid_grant`、access denied、429 和其他确定性拒绝不会尝试第二个 token endpoint。`Retry-After-Ms`、秒格式 `Retry-After` 和 HTTP-date 均会被解析并限制在 24 小时内。

所有生产 token rotation 路径，包括请求前预刷新、`401` 强制刷新、后台 warm refresh 和控制面手动刷新，都进入同一个 detached owner 协调器。等待同一次 refresh 的请求被取消时不会取消真正持有 token rotation 的 owner。owner 有独立的 30 秒 deadline；panic、超时以及 token endpoint 已可能接收请求但 Server 未得到完整 receipt 的情况都收敛为 unknown outcome，立即隔离旧 refresh token 并要求重新登录，不会盲目重试。panic 恢复提交使用 refresh generation CAS，旧 owner 不能覆盖更新一代的成功 token 或失败隔离。进程收到退出信号后先停止接受新的 managed refresh，并最多等待 35 秒排空既有 owner。

## 手动重置

打开已保存的 Claude OAuth 供应商，在「账号运维」的「Limit Reset」卡片查看剩余次数、额度窗口、使用条件和 UTC 到期时间。右上角的刷新按钮只查询权益。持有重置机会时，点击「使用重置」会实时核对资格，即使上一次查询显示暂不可用或缓存已过期也可以重新检查。冷却、查询退避或操作保护期间须等待或核对记录。上游指定下一张可用券后才弹出确认框，标明目标账号和影响范围。未通过检查或取消确认都不会消费。所有共享该账号的供应商和 Share 都可能受到上游额度变化影响。重置机会的到期日、用量窗口的自然重置时间和订阅结束时间是三个独立概念。

- 仅接受已保存的同一账号绑定、身份代次和供应商修订号。只允许当前工作区管理员操作。API Key、仅推理的 setup token 和需要重新授权的账号不可兑换。没有定时消费、达限自动消费或推理触发消费。
- 普通额度刷新并行读取 `GET /api/oauth/usage?cedar_ember=1&skip_spend=1`。单独的权益缓存有效期为 5 分钟。辅助查询失败会标记缓存并遵守 Retry-After，普通用量和推理不依赖此查询。剩余次数包含未达限但仍持有的机会。只有上游明确指定下一项、可用、无阻断、已达必要上限且处于有效期时才允许确认。
- `claude_limit_reset_status` 默认读缓存。带 `force` 和 `prepare` 的实时核对可生成两分钟内有效的一次性确认。提交 `claude_limit_reset_consume` 需携带该确认及客户端生成的操作 UUID。服务端使用同一凭据重新读取权益与 `/api/oauth/profile`，校验上游组织和已知账号身份。写入持久化意图后，向 `POST /api/organizations/{uuid}/reset_rate_limits` 发送单次请求，禁止重定向和自动重试。
- `get_claude_limit_reset_operation` 和 `list_claude_limit_reset_operations` 只读本地回执。`recheck_claude_limit_reset_operation` 重新查询当前权益，不重发请求，不会仅凭余额下降推断成功。网络中断或无法确认的响应会标为结果未知，组织保护期为 24 小时。保护期后也需人工重新发起并通过实时核对。恢复备份后沿用账号重置恢复保护。
- 订阅卡片和 Router Share 主行只读展示剩余次数和到期倒计时，例如 `Limit Reset 1 次 · 2h30m 后到期`。不同到期时间从近到远显示，最多三项。剩余次数不代表可立即使用，使用条件以账号运维中的实时核对为准。旧 Router 未宣告 `claudeLimitResetsV1` 时省略字段。传送的摘要只含分类、剩余、状态和时间，不含凭据、组织、权益标识、操作号、确认令牌或原始响应。
- 上游确认成功后刷新普通用量。只按同身份、晚于拒绝时间的对应健康窗口解除已有冷却。Fable 的独立池不能通过共享周额度恢复。Share 的计量周期联动默认关闭，详见 [账号重置周期](../share/account-reset.md#claude-oauth-手动重置与计量)。
- 当 Router 支持 `claudeLimitRecoveryV1` 时，Client 将成功回执与重置后主动查询的普通额度交叉核对。只有同一账号身份、已明确清除且使用率低于 100% 的共享窗口才会生成恢复证据。正在冷却、需要重新授权、查询失败或结果未知时不发送。证据在重置发起后 30 分钟内有效，随对应 Share 的签名同步操作发送，公开订阅摘要中不含此证据。
- 统一入口的账号级熔断由 Router 维护。收到匹配的恢复证据并提交同步后，Router 提前允许一个半开探测。成功后关闭熔断，明确失败则重新退避。「连接」模型测试直接访问 Share，验证统一入口时应在网关选择同一 Agent 和模型测试已保存的规则。旧版没有证据时按原冷却时间等待探测。

## Wire profile、控制面与模型目录

Claude OAuth wire 身份固定在脱敏合同 `assets/contract/claude-oauth-wire-profile.json`，当前 profile 为 `claude-code-2.1.354-audited-2026-12-22`。它使用 Claude Code `2.1.354`、Stainless `0.128.0`、Node `v26.12.1` 和 Axios `1.15.2`。2026-12-22 核对官方 npm Linux x64 archive integrity、binary SHA-256 和公开静态标识；请求顺序语义另由冻结的只读参考捕获测试交叉印证，不宣称完成二进制协议反编译或新的真实捕获。审计没有使用真实凭据或访问 Anthropic；合同不保存真实账号标识或原始请求正文，真实订阅账号验证仍为 pending。usage 使用 `claude-code/2.1.354`，bootstrap/inference 使用 CLI identity，profile、roles 和 token endpoint 使用 Axios identity。默认身份可用 `TOKENSWITCH_CLI_UA_VERSION` 或完整 `TOKENSWITCH_CLI_UA` 紧急覆盖；候选版本必须不低于内建 profile，合法完整 UA 优先，旧值或无效值会被拒绝并 fail closed 到固定 profile。启动日志与 profile gauge 会显示最终版本、来源和是否拒绝了旧覆盖。

`node scripts/audit/audit-claude-wire-profile.mjs` 默认离线校验合同、Rust 常量和 `.env.example` 的一致性；scheduled/人工升级审计可显式运行 `node scripts/audit/audit-claude-wire-profile.mjs --check-npm` 对比 npm `latest` dist-tag并记录 `stable`。Server 运行时不会访问 npm，也不会因审计网络不可用影响反代。`.env.example` 故意将两个 identity override 留空，避免旧部署配置永久压过更新后的内建 profile。

Billing 的 `cc_version` 使用 `<公开版本>.<三位 prompt fingerprint>`。fingerprint 在任何 system→message 迁移前从原始请求第一条真实 user text 取样，按 JavaScript UTF-16 code unit 索引 4、7、20（缺位补 `0`），拼接 salt `59cf53e54c78` 和有效 CLI version 后计算 SHA-256，取前三位 hex；2.1.354 的 `ping` 值为 `023`、`say ok` 值为 `7b7`，2.1.321 对应值为 `cf7`、`20d`，历史 2.1.280/2.1.258 的 `d7b`/`1e2` 继续保留。billing block 不带 `cache_control`，后续 identity/prompt block 继续承担缓存断点。CCH 按 `cch=00000` 占位生成，seed 为 `0x4D659218E32A3268`；签名在日期、工具别名恢复、thinking、cache-control 等 body rewrite 全部完成后计算，所有 `model` 字符串递归置空，并递归排除 `max_tokens`、`fallbacks`、`fallback_credit_token`。2.1.321 合成 golden CCH 为 `a7426`，历史 `daec4`/`8d393` 继续保留；这不是新真实捕获。紧急回滚可设置 `TOKENSWITCH_CLAUDE_CCH_POLICY=disabled`，此时 billing block 中的 CCH 成员会被移除，不会回退到旧 seed。

quota refresh 并行获取 usage、profile、bootstrap 和 `/api/oauth/claude_cli/roles`，符合条件的账号另行读取重置权益。各请求均有超时和有界响应读取。roles/profile/bootstrap 失败只影响辅助证据，不覆盖已经成功的 token 或 usage quota，也不在日志、指标或公开 API 中暴露原始 OAuth body。

Claude Max 倍率按 usage、bootstrap、profile 和 canonical cache 的固定权威顺序解析。实时 `default_claude_max_5x` / `default_claude_max_20x` 会发布 `planType`、`planLabel`、`planSource`、`planStale` 和 `planObservedAt`。缓存倍率只可在同一 Max family 内细化实时 generic `Claude Max`，最多复用 24 小时；缓存回填继承原 `planObservedAt`，不会用本次 `queriedAt` 续命。超龄倍率退出候选，存在实时 generic Max 时立即降级显示为 `Claude Max`；quota 成功但实时响应没有任何有效计划证据、兼容缓存也已超龄时，refresh 会显式清除账号持久化的旧 `subscriptionLevel`，避免账号列表永久残留 5x/20x 标签。UI 对仍在有效窗口内的缓存计划显示缓存标识，真实 5x/20x smoke gate 则只接受非 stale 证据。

Claude OAuth 编辑器、已保存发现与精确绑定的 Share 默认读取当前账号的分页目录，必要时按同一账号恢复凭据。成功空目录不会补充候选。账号拒绝、限流和残缺分页保留错误。接口未开放、配置关闭或暂时不可用时，管理端可展示带来源的建议。过期缓存只在同一身份下短时展示。

下列 Claude Code 参考模型用于补充已知能力和提供管理端建议。

- `claude-fable-5-2`
- `claude-opus-5-6`
- `claude-sonnet-5-6`
- `claude-opus-4-6`
- `claude-sonnet-4-6`
- `claude-haiku-4-5-20251001`
- `claude-fable-5-1`
- `claude-fable-5`
- `claude-opus-5`
- `claude-opus-4-8`
- `claude-sonnet-5`
- `claude-opus-5-5`
- `claude-sonnet-5-5`
- `claude-haiku-5-5`

精确绑定的 Share 要求新鲜账号目录，响应带 `source=claude_oauth_models`、`stale=false` 和目录取数时刻 `fetchedAtMs`。更新 Claude Code wire profile 时必须一起 review capture、Rust 常量、beta 矩阵、endpoint identity 和模型目录，不能只改 User-Agent 字符串。

## 请求分类、beta 与缓存

客户端分类采用 fail-closed 多信号：精确 Claude CLI User-Agent、`x-app=cli|cli-bg`、metadata/session 关系和 beta/body profile 必须共同成立，才进入 Native CLI、SDK CLI、VSCode 或 helper 最小修改路径。UA 或 billing 单信号不能伪装成 native；不确定请求按第三方 Anthropic 客户端处理。确认的 native/helper 请求不会被补入 `tools: []`、默认 `max_tokens` 或 identity block；必要的 signed-history thinking binding、schema 校验、失效搜索引用清理、credential-scoped beta 与最终 CCH 仍生效。可用 `TOKENSWITCH_CLAUDE_NATIVE_PASSTHROUGH=disabled` 强制回到第三方规范化路径。

原生推理请求通过多信号分类后，只有一个合法的 User-Agent、公开版本达到已审计的原生兼容下限 `2.1.321`、与 billing 声明相符且无管理员版本覆盖时，才沿用客户端的 CLI 和 Stainless 软件版本。否则统一使用托管软件头。平台及重试字段沿用原有白名单。普通客户端、OAuth 刷新与账号资料请求不能改变这项决策。

Haiku 5.5 的标题和网页搜索辅助请求可能省略 Claude Code beta。此时需要单条 user 消息、匹配的会话与入口、SDK 头、核心 beta 和匹配的标题 Schema 或单个网页搜索工具。仅发往官方 HTTPS 端点的常规 Messages 主请求补 `x-claude-code-request-class: main`，实际出站版本达到 2.1.345 时再补 `x-claude-1p-request-class: main`。辅助、探测、子代理和计数请求均排除。

遇到结构化 `claude_code_version_too_old` 或已知的旧版提示时，HTTP 错误和业务输出前的 SSE 错误会给出本次出站版本和来源，保留错误详情与 request ID。先检查来源，`native` 对应原生客户端，`wire_profile` 对应内置版本，其余来源对应管理员覆盖。诊断不输出完整 UA。

确认的 native 请求若在历史开头带 system/developer 文本 turn，会把可提升的文本块移到顶层 `system`，但同一原消息上的 `output_config` 等消息级字段及非文本内容块必须留在原位置；纯文本且无其他字段的原消息才可删除。混合消息拆分在最终 CCH 前完成，避免努力档位或未来扩展块因文本提升而静默丢失。该本地保真规则不表示 Anthropic 已验证接受所有未来块形状；未获支持的形状仍由上游判定。

Claude OAuth 出站 Messages/count_tokens 会在最终 CCH 之前，仅对历史 `tool_use.id` 与 `tool_result.tool_use_id` 的非空、非 `[A-Za-z0-9_-]` 字符串建立请求内确定性别名；相同原 ID 的调用和结果共用别名，已有合法 ID 保持原字节且占用其名字空间，别名碰撞顺延到未使用值。其他 `id` 字段及空值不据此改写。该局部修复针对推荐参考的 Claude 工具 ID 约束，不把外部项目的 Devin 编码/还原协议迁入本 Server；真实 OAuth 接受性仍待 receipt。

Messages beta 由确定顺序的 capability engine 生成，未知客户端 beta 不透传。2.1.280 新增的 per-turn control/timing、mid-conversation tool changes、inline tools、system clear-at、dangerous tool safeguards、thinking binding/resumption 和 prompt cache eviction 均按模型能力、正文形状或显式请求 gate；Opus 5.5 自动启用 per-turn control，timing 只在顶层/消息级 `output_config.timing` 或显式请求时启用。Opus 5.5 的 OpenAI ingress reasoning 转换也读取同一 capability registry：显式 disabled/none 会收敛为 adaptive/low，避免发送该模型拒绝的 `thinking.type=disabled`。`thinking-display-updates-2026-08-18` 只在 `thinking.display="updates"` 时加入并与 redact beta 互斥。普通工具数组不触发 advanced-tool-use；审计过的 regex/BM25 工具搜索、`defer_loading=true`、非空对象数组 `input_examples` 或非空字符串数组 `allowed_callers` 会触发该标识。检查范围限于顶层和内联工具定义及其 custom 字段。Advisor 只识别精确的 `tools[].type=advisor_20260301`。普通 OAuth Messages 不再无条件获得 fallback-credit；只有显式 beta、有效 `fallback_credit_token` 或已获准保留的 OAuth `fallbacks` 才加入。服务端不会主动开启 model fallback：数组和 `default` 分别要求客户端显式请求匹配的 server-side-fallback beta；错配和 `count_tokens` fallback 字段均在最终 CCH 前移除。`count_tokens` 使用独立小集合，不继承 generation-only beta。模型目录、发现 metadata、reasoning 转换和 beta engine 共用 versioned capability registry；未知模型不乐观注入 model-gated beta。可用 `TOKENSWITCH_CLAUDE_BETA_PROFILE=minimal` 回退到最小服务端 profile，不改变账号绑定。

常规第三方 Messages 加入 `tool-provenance-2026-10-26`。原生客户端只在明确请求时携带，辅助请求、探测及 CountTokens 排除该标识。禁用思考、已知不支持 effort 的模型和辅助请求不附加 effort beta。第三方 Messages 未指定输出上限时使用当前模型目录的值，例如 Haiku 4.5 为 64,000。内置网页搜索工具会清理空域名列表，保留非空限制。顶层 system 非文本块或已知模型不支持的对话中途系统文本会在出站前返回带位置的 400。

支持保留签名历史的模型在 Thread 创建时预留 thinking binding beta。首次请求没有签名历史时不会因此注入 thinking。后续使用创建时成功的 beta 快照，旧快照缺少必要能力时返回 409 和静态原因，调用方可用完整历史重新创建 Thread。

最终缓存检查在计费块清理与系统指令调整之后、CCH 之前执行。按 tools、system、messages、顶层自动缓存的顺序，`scope=global` 只保留在连续前缀。后续冲突断点仅移除 scope。缓存驱逐判断只读协议字段，不扫描工具参数。OpenCode 等客户端应使用独立的显式会话标识区分同首句的会话与子会话。

顶层自动缓存和 tools、system、messages 中的显式标记共用 4 个缓存断点。Thread 请求预留一个位置。最后可缓存块已有标记时合并同一位置的设置，再按上游次序规范化 TTL。`TOKENSWITCH_CLAUDE_CACHE_REWRITE=disabled` 可关闭最终的缓存规范化。Provider 的可选缓存注入也使用这套预算。

Sonnet 5.5 和 Haiku 5.5 的静态目录均提供 1M 上下文和 128K 最大输出。Haiku 5.5 的托管生成请求将 Claude Code beta 放在 prompt-caching-scope 之后。Sonnet 5.5 将关闭思考转换为 `between_tools`，与 Opus 5.5 一样，生成请求强制选择工具时返回 400。Haiku 5.5 支持 `disabled`，逐轮 timing 仅随显式 beta 发送。Chat 和 Responses 的 `json_schema` 在已核对型号上使用 `output_config.format`，未知型号的显式 `strict=true` 在转发前返回错误。

Claude OAuth 的 `count_tokens` 先校验会话，再从正文去掉 `metadata` 和生成专用字段。计数保留调用方的 system、工具、thinking、tool_choice 和 output_config。旧 `output_format` 合并到 `output_config.format`，两者显式冲突时返回 400。计数请求跳过可选的生成参数和缓存注入。原生和第三方计数共用计数 beta 集，包含 `token-counting-2024-11-01`。默认配置下，Messages 与 CountTokens 均按最终模型及显式的 `[1m]`、`-1m` 或对应 beta 判断 1M 请求。Opus 4.6 与 Sonnet 4.6 保留扩展上下文兼容，基础目录值不变。

支持对话中途更改工具的模型，会把 Responses 中途的 `additional_tools` 保留在对应 user 或工具结果后的 system 位置，避免把后来的定义挪到缓存前缀。显式清空工具和 `allowed_tools` 限制同时适用于内联定义。无法合法放置时拒绝转换。精确型号 Sonnet 5 不自动启用中途工具变更，Sonnet 5.5 保留支持。

### 可选的请求压缩

`TOKENSWITCH_CLAUDE_REQUEST_GZIP` 默认关闭。启用后，仅对发往 `https://api.anthropic.com` 的 Messages 和 CountTokens 最终正文尝试 gzip，包括流式请求。正文至少 4096 字节、没有已有编码且压缩后更小时才发送压缩结果。工作槽或内存不足时直接发送原文。HTTP 415 或明确拒绝请求编码的 400 可在原账号及共享重试预算内退回未压缩请求一次。普通错误、限流、超时及流内错误不会触发这项回退。

用 `tokenswitch_claude_request_gzip_total` 观察压缩、跳过和回退次数，用 `tokenswitch_claude_request_gzip_bytes_total` 比较参与压缩的请求体字节数，用 `tokenswitch_claude_request_gzip_seconds` 查看压缩耗时。将开关设为 `false` 即可停用。

第三方请求的默认 tool 缓存断点只落在最后一个非 deferred tool；`defer_loading=true` 与 `custom.defer_loading=true` 都不接收自动注入。若全部工具都 deferred，则不注入 tool 断点，仍可在最近 user message 注入滚动断点。客户端显式提供的 tool 缓存标记不会因本规则被改写或删除。当前 Responses `tool_search` 仍经兼容式 `tool_search` 函数桥，不等同于上游原生 tool-search；显式 `execution=server` 等非客户端执行的声明与历史调用/结果会在 Responses→Anthropic 转换前返回 400，不能伪装成客户端可执行函数。缺省 execution 的既有兼容形状和显式 `client` 保持。原生开关、模型/credential 能力与请求内固定决策须另行差分和真实接受性验证后才能开放。

请求类别 cache matrix 进一步区分 main、subagent、probe/title helper、native helper 与 `count_tokens`：main native 保留 extended profile；subagent 默认回到 5m，但 body/header 明确请求 1h 时保留；probe/helper 总是抑制 1h；`count_tokens` 不发 generation-only extended TTL。判断只扫描受支持的 cache-control 位置，不把历史正文中的任意同名字段当成 TTL 请求。

Claude OAuth 兼容转换支持 Chat 和 Responses 的 `allowed_tools`，仅向上游声明白名单内可表达的工具。空列表、缺失声明、歧义选择或无法表达的模式返回 400。Responses 历史按筛选前的完整声明解析，直接声明优先，只有唯一且类型匹配的子工具可恢复缺失的 namespace。JSON 和 SSE 响应共用筛选后的映射。此路径没有新增可创建的 Provider 或绑定。

OpenAI Chat/Responses 转 Claude 时，只有 `response_format=json_object|json_schema` 或 Responses `text.format` 会加入 Claude-scoped structured-output system instruction，并保留已有 operator instructions；普通 text 请求不改写。OpenAI Chat 流转 Anthropic 时，tool/text/reasoning block 采用严格单开块状态机，交错内容与后续 tool 在当前 tool 结束后按序释放。Claude 流转 OpenAI Chat 时，usage 从 `message_start` 与多个 `message_delta` 按字段合并；原始下游明确 `stream_options.include_usage=true` 才在 finish 后、`[DONE]` 前得到唯一 `choices: []` usage tail，显式零和 cache read/write 均保留。失败前局部 usage 仍由 server-side accumulator 写入失败记录，不重复计费。

Anthropic 输出转换到 OpenAI Chat/Responses 时，`output_tokens_details.thinking_tokens` 归一到目标 details 的 `reasoning_tokens`；只接受非负整数，显式 0 保留。若两种名称同时合法，以 Anthropic 字段为准；否则保留已有合法 `reasoning_tokens`。SSE 对稀疏 details 逐字段合并，晚到的非法计数不抹去已观察的合法计数，其他明细保留。reasoning 是总 output 的子集，不再次累加；cache read/write 和 provider metering 不变。原生 Anthropic 透传不改写字段。`pause_turn` 保持 Responses `incomplete` 且 `incomplete_details=null`，不伪装成生成已完成，也不自动继续生成。

Codex Responses 入口转到 Claude OAuth 时，省略或设为 `null` 的输出上限先按目标 Claude 模型目录填充，再计算 reasoning budget：已注册的非 Fable 模型使用目录中的 `max_output_tokens`，Fable 默认保守限制为 64,000；未知模型沿用共享转换器的 8,192。显式提供的 `max_output_tokens`、兼容别名 `max_completion_tokens` 或 `max_tokens` 保持原有转换语义；此规则不扩展到 Chat、Claude API Key 或其他 Provider。模型目录上限是静态能力证据，不代表当前订阅账号已获真实接受性验证。

helper request ID 遵循真实上游 base：`api.anthropic.com` 缺值时生成 UUID v4；自定义 base 只转发 confirmed helper 已携带的 `x-client-request-id`，不合成 first-party 指纹。上述差异由 `assets/contract/claude-reference-delta.json` 与 `scripts/audit/audit-claude-reference-delta.mjs` 定期审计；外部 checkout 仅是可选只读证据，真实账号验收继续为 `live_pending`。

## 凭据形态与可选隐私增强

Claude 凭据显式区分 `refreshable_oauth` 与 `access_only_setup_token`。OAuth exchange 只有在 scope 明确包含 `user:inference` 且不含 profile/office scope 时，才允许缺失 refresh token；该 scope 会在任何 bootstrap/profile 请求之前识别并直接跳过无权访问的 enrichment。手工 credentials import 则由 access-only 凭据拓扑标记 setup-token。setup-token 不进入 refresh，profile/quota 403 只降低 enrichment，不阻断 inference；缺失账号 UUID 时使用带域分离的 credential digest 生成不可逆内部 ID。过期后直接要求重新导入，不形成 refresh loop。可用 `TOKENSWITCH_CLAUDE_SETUP_TOKEN=disabled` 关闭 access-only exchange/import 入口，标准 refreshable OAuth 不受影响。

日期指纹规范化仍是默认关闭的证据门控隐私增强；工具名 alias 则承担默认开启的协议兼容职责：

- `TOKENSWITCH_CLAUDE_DATELINE_NORMALIZATION=enabled` 只规范 system text 和 `<system-reminder>` 内已验证的日期指纹，不修改普通用户正文、assistant 正文或 tool input/result。
- `TOKENSWITCH_CLAUDE_CUSTOM_TOOL_ALIAS` 默认开启，但只 alias 不符合 `^[A-Za-z0-9_-]{1,64}$` 的普通 custom/MCP 名称；合法自定义名称逐字节保留，Claude Code 内建名称继续使用既有 canonical case，server tool 原样保留。普通请求的映射仅用于本次转发，显式 Thread 的映射按下述规则保存。declaration、forced choice、历史 `tool_use` / `tool_reference`（含 `tool_result.content[]` 与 `tool_search_tool_result.content.tool_references[]` 中的协议引用）及 JSON/SSE 响应共用同一可逆 map；普通文本和工具 `input` 不递归改写。顶层与内联声明合计最多 512 项。Thread 快照仍受单条 64 KiB 预算限制，发送前检查。别名键保留出站大小写，大小写冲突或 wire alias 碰撞直接拒绝。事故回滚可设为 `disabled`，此时非法名称会保持原样且由上游决定是否接受。

显式 session 的 Claude Messages `thread` 续接使用本文开头说明的持久协议快照，并保留原有进程内别名缓存作为一致性校验。所有 continue 都须取得上一条成功响应的精确 beta/政策/别名快照，即使本轮带完整声明或全部名称合法也不能绕过；缺失、过期、身份变化、政策冲突或新能力不在旧 beta 集合中时，发网前返回 409 并要求完整历史重新 create，不尝试换账号或静默降级。受控同账号 token refresh 及进程重启可恢复；同 ID 删除重建账号或未经受控刷新直接更换凭据不能继承旧状态。

顶层和 `tool_result`/`tool_search_tool_result` 中的协议 `tool_reference`、`tool_choice`、工具增删及非 server 内联定义共用别名恢复，普通文本与工具 `input` 保持不透明。每条 Thread 快照最多保存 512 个别名，同时受 64 KiB 总大小限制。同一作用域的上游 message ID 若被不同的 beta、策略或别名快照重复使用，系统会保留冲突标记直到原 TTL 到期，在转发前拒绝后续续接。快照写入失败不会向调用方发布成功终态。该恢复缓存不能代替真实 Anthropic 续线程、断网或 compact 验收。

没有上游拒绝证据，因此 TLS ClientHello/header-order 模拟仍不实现；当前继续使用 rustls transport。

## 响应头容量窗口

Anthropic 的主动 `/api/oauth/usage` 响应不保证包含 Fable 独立周窗口。Server 因此在 managed Claude OAuth 的 Messages 共用响应头边界采样固定白名单：`anthropic-ratelimit-unified-{5h,7d,7d_oi}-{utilization,reset,status}`。该入口位于 JSON、SSE 和 429 分支之前；同一个上游响应只采样一次，采样或持久化失败不会改变代理响应。

- utilization 只接受有限数值 `0..1.05`，轻微超限归一为 `1`；负数、NaN、无穷和明显异常值丢弃。精确 `status=rejected` 且没有 utilization 时可合成 `100%`。
- reset 支持相对秒、epoch 秒/毫秒、RFC3339 和 HTTP-date；5h 与周窗口分别限制在 6 小时和 8 天的合理未来范围。缺 reset 的样本最多保留 1 小时。
- 样本绑定请求实际使用的 Account ID 和 `authIdentityGeneration`，按窗口单调、部分合并；旧响应、旧身份和过期样本不能覆盖当前状态。token-only refresh 保留样本，重新登录/主体变化清空样本。
- 主动 usage 中的同名 tier 始终优先；被动样本只补缺，不覆盖主动值。投影使用最新贡献样本更新 `queriedAt`。
- `7d_oi` 映射为真实数值 tier `seven_day_fable`，并公开 `scope=model_family`、`capacityPool=claude_fable_7d_oi`、`modelFamily=claude-fable-5`、`relativeWeeklyCapacity=0.5` 与 `source=anthropic_ratelimit_7d_oi`。新鲜、无冲突且明确为 Max 5x/20x 的计划在尚无真实 `7d_oi` 样本时，只通过独立 `unobservedTiers` 投影 `Fable 7d · 待观测`；它没有 utilization/reset，不得伪装为 `0%`，也不参与调度、限流、可用性或容量评分。真实样本到达后数值 tier 覆盖提示；样本到期而计划仍新鲜时回退到待观测。stale/generic Max 不生成提示，只有成功 Fable 请求或明确 Fable-only 429 的直接证据才可展示真实 tier；明确 Free/Pro/Team/Enterprise 永不展示。

普通样本保存在独立 quota observation 中，不写入代表“已耗尽并阻断”的 `capacity_pool_limits`。UI 继续复用 generation-aware `oauth-quota-updated`；首次出现、tier/reset 变化和跨入 100% 立即通知，普通百分比变化最多 30 秒通知一次。reset/TTL 到期会移除样本并通知 UI/Share 投影。Server 不会为了填充 Fable 数值主动发送推理或探测请求；数值只能来自真实 usage/响应头观测。所有行为只针对一个明确绑定账号，不引入账号池、选号或 fallback。

## 429 与响应编码

Claude OAuth 按以下顺序处理 429，同一请求不会因限流重放、切换账号、供应商或模型。

- Fast credits、组织或额外用量的明确权益拒绝只影响当前请求。
- 共享 5h 或 7d 明确 `rejected`、与使用率一致，且每个被拒窗口都带有效 reset 时，按当前身份写入账号冷却。等待时间取这些窗口和 `Retry-After` 中最晚的时间，并应用上限。
- 共享窗口均明确健康，且 Fable 请求的 `7d_oi` 为 `rejected` 时，只限制 `claude_fable_7d_oi` 独立容量池及该 Share 上的对应模型。
- 证据矛盾、缺少 reset、仅有 `Retry-After` 或其他未知 429 按当前 Share 与实际模型冷却，避免影响其他模型。独立模型的冷却仍需其对应配额证据或自然到期。
- 经过 Router 验证的 Share 请求在 429 时可返回内部分类头 `x-tokenswitch-internal-claude-limit`。共享窗口携带原始拒绝时间和按 Share、供应商、账号身份隔离的绑定摘要。模型、独立池和请求权益仅携带 `model` 或 `request`。Client 丢弃上游同名头，Router 向调用方返回响应前剥离内部头。

统一响应解码支持 gzip/x-gzip、deflate、brotli 和 zstd，支持逗号分隔或重复 `Content-Encoding` 的最多 4 层堆叠；无 header 时只对强 gzip/zstd magic 做 sniff。每层和最终 body 均受累计大小限制。成功、错误、SSE 和 `count_tokens` 共用该治理入口；解码后失效的 `Content-Encoding`/`Content-Length` 不会继续透传。普通无压缩 SSE 只预读足够判断 magic 的最多 4 字节后继续增量转发，因此仍保留首事件、idle timeout 和客户端取消语义；压缩 SSE 采用按需增量解码，传输层和逐层输出均受累计上限及请求内存预算约束。普通事件可先交付，完成终态的分块等待压缩尾部检查。未知编码、截断或超限在发送响应前返回错误，流开始后按现有失败终态处理，不公布成功快照，不透明重放。可用 `TOKENSWITCH_RESPONSE_EXTENDED_DECODING=disabled` 关闭 br/zstd/magic 扩展，gzip/x-gzip/deflate 的既有显式编码解码仍保留。

高风险行为按 wire profile 独立回滚：CCH、beta profile、native passthrough、cache rewrite、扩展响应解码、setup-token、dateline 和 tool alias 均有单独开关。Claude 429 scope classifier 不提供会重新启用“普通 429 写账号 cooldown”的 legacy 开关，因为该旧行为会在单账号场景错误阻断其他模型；必要时只能回滚完整版本。TLS/header-order 模拟因没有可重复拒绝证据而未实现，也没有伪造一个无效开关。

## 重放矩阵

| 场景 | Messages 生成 | count_tokens | Provider/账号 |
| --- | --- | --- | --- |
| 建连失败 | 最多重放 1 次 | 有界重放 | 原 Provider、原账号 |
| 401 且账号支持刷新 | 强制刷新后重放 1 次 | 强制刷新后重放 1 次 | 原 Provider、原账号 |
| HTTP 400 或流开头的 `invalid_request_error` 明确指向历史 assistant `tool_use` 的异源签名字段，或明确拒绝额外的 `tool_use.model` 字段 | 只移除被拒绝的字段并重放 1 次 | 不适用 | 原 Provider、原账号 |
| 已压缩请求收到 HTTP 415 或明确的 HTTP 400 编码拒绝 | 预算内退回原文一次 | 预算内退回原文一次 | 原 Provider、原账号 |
| CLI 版本拒绝 | 返回实际出站版本与来源 | 返回实际出站版本与来源 | 不重放 |
| header/首事件超时 | 不重放 | 有界重放 | 不跨账号 |
| 响应 body 读取失败 | 不重放 | 有界重放 | 不跨账号 |
| 429 / 529 | 不重放 | 不重放 | 原 Provider、原账号 |
| 已向下游提交 SSE 事件后的中断 | 不重放，发送终止错误帧 | 不适用 | 不跨账号 |

Messages 的建连重放只发生在请求尚未到达可产生计费副作用的阶段。任何不明确的发送或读取错误均按“可能已执行”处理。

## Anthropic 语义守卫

原生 Anthropic 响应在返回客户端前进行协议检查：

- 非流式 Messages 必须是 `type=message`，包含非空 `id` 与 `model`、assistant role、content 数组和非负 usage；SSE `message_start.message` 使用同一字段校验，缺失或空白 `model` 在成功提交前拒绝。
- 非流式 Messages 的已知 content block 还须保持载荷形状：`text.text` 与 `thinking.thinking` 为字符串（可为空），`tool_use`/`server_tool_use` 有非空 `id`、`name` 和对象型 `input`；无类型或非对象块拒绝，未来未知类型仍按兼容路径保留。流式工具块继续由起始事件与增量生命周期检查，不将完整非流块规则套在尚未结束的流式分片上。
- `count_tokens` 必须包含非负整数 `input_tokens`。
- SSE 按字节增量解析，支持任意 chunk 边界、UTF-8、LF/CRLF/CR 及混合空行分隔、comment 和多行 `data`；Claude OAuth 工具名响应恢复共用相同事件边界。
- 流必须包含一个 `message_start`；成功 `message_stop` 前还须至少有一条经校验的 `message_delta`（usage 含非负 `output_tokens`）。业务事件只能出现在 start 之后，Anthropic `error` 可直接结束失败流；仅有 start/stop 的截断流不得记为成功。
- 已知内容块增量在成功提交前还要核对载荷类型：`text_delta.text`、`thinking_delta.thinking`、`signature_delta.signature` 为字符串，`citations_delta.citation` 为对象；空字符串允许，未知未来内容块类型仍按原兼容策略处理。
- `redacted_thinking` 是独立的不透明内容块：SSE 起始块和非流式 Messages 内容都必须携带非空字符串 `data`，SSE 块不得再接普通思考 delta；代理不解析或改写有效 `data`。
- Messages JSON 与 SSE `message_delta.delta` 的显式 `stop_reason` 必须为非空字符串或 `null`，`stop_sequence` 必须为字符串或 `null`；SSE 已宣布非空终止原因后不得再出现内容块，后续同名终止原因和独立 usage 更新可保留。
- 空流、半帧、缺少终止帧、终止后的数据、事件名与 `data.type` 不一致及超过 8 MiB 的单事件都会失败。
- 8 MiB 限额按单条完整事件或尚未完成的当前事件计算；同一网络块中先有完整事件、后有超限半帧时立即拒绝半帧，多条各自合法的事件不因网络块总长度超限而误拒绝。
- 下游已经收到事件后发生协议截断时，代理补发 Anthropic 终止错误帧，不透明重放整个请求。
- 收到 `message_stop` 后代理停止读取上游，及时释放连接和账号 lease。

客户端主动断开会取消上游 body，usage 日志记录为 `client_cancelled`，但不会把 Provider 标记为网络故障。

## 可观测性

- `GET /health` 始终反映进程存活；降级时 `status=degraded`。
- `GET /ready` 在 OAuth credential persistence degraded 时返回 `503`。
- `tokenswitch_credential_persistence_degraded`：落盘降级 gauge。
- `tokenswitch_stream_client_cancelled_total{app="claude"}`：客户端取消计数。
- `tokenswitch_claude_retry_total`：按 stage/source 分类的 Claude 重放。
- `tokenswitch_proxy_semantic_guard_total`：Anthropic 文档和流语义观察结果。
- `tokenswitch_oauth_refresh_attempt_total` / `tokenswitch_oauth_refresh_unknown_outcome_total`：有界 Provider/outcome 分类的刷新结果。
- `tokenswitch_account_lease_total`：有界 Provider/result 分类的 lease 获取结果。
- `tokenswitch_account_inflight{provider_type}`：按有限 Provider 类型聚合的当前账号请求数。
- `tokenswitch_provider_outcome_total{app,provider_type,outcome}`：按有限 app、Provider 类型和结果聚合的上游终态。
- `tokenswitch_claude_roles_total`、`tokenswitch_claude_ttfb_seconds`、`tokenswitch_claude_stream_duration_seconds`、`tokenswitch_claude_semantic_failure_total`：roles enrichment 和流语义时延/终态。
- `tokenswitch_claude_wire_profile_info`：固定 wire profile、effective Claude Code version、身份来源与有界 `stale_override_rejected` 标签。
- `tokenswitch_claude_client_class_total`：按有界客户端分类和请求类型计数。
- `tokenswitch_claude_rate_limit_scope_total`：按 request、Share+model、account unified 作用域计数。
- `tokenswitch_claude_quota_header_observation_total{outcome}`：Messages 响应头 quota 样本的 absent/unmanaged/updated/unchanged/stale_identity 有界结果，不记录账号或 header 原值。
- `tokenswitch_claude_optional_rewrite_total`：只记录有界 rewrite 类型，不记录日期或工具名。
- `tokenswitch_claude_response_decoding_total{surface,result}`：按 `json`、`error`、`sse`、`count_tokens` 与有界解码结果计数，不记录编码正文或客户端值。

Prometheus 标签禁止包含账号 ID、Provider ID 或 request ID；这些实例标识只留在受访问控制且已脱敏的诊断数据中，不能进入长期时序基数。

`/ready` 失败应阻止新实例进入负载，但不强制终止当前进程；内存中的新 token 仍可用于完成已有流量和后台落盘恢复。

## 真实账号验收

真实验收分为 `oauth_inference`、`max_5x_plan`、`max_20x_plan`、`fable_5_1`、`opus_5_5`、`fable_5_2`、`sonnet_5_5`、`haiku_5_5`、`opus_5_6` 和 `sonnet_5_6` 十个互相独立的 operation。`claude-oauth-real.mjs` 仍可先做低成本 probe，但 probe 输出不能提升 live 状态：

```bash
SERVER_URL='https://server.example.com' \
TOKENSWITCH_CLIENT_TOKEN='<server-session-token>' \
TOKENSWITCH_SHARE_URL='https://share.example.com' \
ROUTER_API_TOKEN='<router-user-token>' \
CLAUDE_OAUTH_MAX_5X_TEST_ACCOUNT='<account-id-or-email>' \
CLAUDE_OAUTH_MAX_20X_TEST_ACCOUNT='<account-id-or-email>' \
node scripts/smoke/claude-oauth-real.mjs
```

可选变量：

- `TOKENSWITCH_CLAUDE_MODEL`：覆盖默认模型 `claude-sonnet-4-6`。
- `TOKENSWITCH_REAL_TIMEOUT_MS`：单请求超时，范围 1 秒到 5 分钟。
- `ROUTER_API_TOKEN_HEADER`：Router 使用非默认鉴权 header 时覆盖，默认 `Authorization`。

Share probe 通过同一个 Share URL 检查 count_tokens、非流式 Messages 和完整 SSE lifecycle。两个 Max 变量分别按 Claude OAuth 账号 ID 或 email 精确匹配 `GET /api/accounts`，再调用 `GET /api/accounts/:id/quota?refresh=true&force=true`，检查账号/配额显示名、canonical `planType` / `planLabel` 以及 source/stale/conflict evidence 的一致性。脚本不输出账号选择器、完整 email或失败响应正文。

最终验收必须为每个 operation 单独准备仓库外、权限 `0600` 的私有 receipt，并设置对应的 `TOKENSWITCH_CLAUDE_*_PROVIDER_ID`、`*_SHARE_ID`、`*_MODEL` 和 `*_REAL_RECEIPT_FILE`：

```bash
RUN_REAL=1 \
TOKENSWITCH_CLAUDE_REAL_OPERATION='oauth_inference' \
SERVER_URL='https://server.example.com' \
TOKENSWITCH_CLIENT_TOKEN='<server-session-token>' \
TOKENSWITCH_SHARE_URL='https://share.example.com' \
ROUTER_API_TOKEN='<router-user-token>' \
CLAUDE_OAUTH_TEST_ACCOUNT='<account-id-or-email>' \
TOKENSWITCH_CLAUDE_OAUTH_PROVIDER_ID='<provider-id>' \
TOKENSWITCH_CLAUDE_OAUTH_SHARE_ID='<share-id>' \
TOKENSWITCH_CLAUDE_OAUTH_MODEL='claude-sonnet-4-6' \
CLAUDE_OAUTH_INFERENCE_REAL_RECEIPT_FILE='/private/claude-oauth-inference.json' \
node scripts/smoke/claude-real-receipt.mjs --operation oauth_inference
```

其他 operation 使用 `.env.example` 中各自的 Max 5x、Max 20x、Fable 5.1、Opus 5.5、Fable 5.2、Sonnet 5.5、Haiku 5.5、Opus 5.6 和 Sonnet 5.6 变量。validator 先核对当前 Git commit、唯一 Claude OAuth Account generation、`oauth.claude_messages` Provider、明确 Share binding 和精确模型；计划 operation 还会强制刷新并绑定 fresh canonical plan projection。`oauth_inference` 因要求同账号首次 401 恢复，Max 5x/20x 与 Fable 5.1/5.2 因要求套餐或刷新证据，均只接受控制面明确投影为 `refreshable_oauth` 且持有 refresh token 的 Account；验收开始和结束都复核，缺能力字段或凭据丢失即失败。Opus 5.5、Sonnet 5.5 和 Haiku 5.5 可分别使用 `access_only_setup_token` 验收，各自需要精确模型和独立回执。Fable 5.1/5.2 分别要求精确模型及独立 receipt，使用明确的 Max 20x 测试账号；不能由普通模型、另一个 Fable 版本或仅有计划解析结果替代，也不据此判定其他套餐没有模型权益。

Share 控制面投影的 `bindings` 已包含 `share.app` 主条目，不把主字段再当作额外绑定。每项 validator 均要求 Claude App 在原始 `bindings` 中恰好一条匹配所选 Provider，并核对主字段与其对应的唯一条目一致；Share 还须明确 `enabled=true/status=active`。重复、冲突或停用时在模型目录请求前失败关闭。此项只约束验收证据，不改变生产 Share 路由，也不使控制面多次读取成为原子快照。

每项 validator 还要求控制面按真实 `ProviderView` 明确给出顶层 `revision` 与 runtime `providerRevision`：两者均为非负安全整数且相等；Share `configRevision` 也必须明确为非负安全整数，runtime `runtimeFingerprint` 必须是非空白字符串。旧 mock 的虚构顶层 `providerRevision`、缺失或冲突的真实两份 revision 不能补齐 receipt 作用域；字段不完整时在模型目录请求前拒绝。此检查只保证本地证据作用域的字段完整性，不证明厂商接受性或跨 API 原子快照。

各项 receipt 的 `recordedAt` 均须在最终接受时仍处于 24 小时窗口；Max 5x、Max 20x、Fable 5.1/5.2 的 canonical plan `observedAt` 还须处于 15 分钟窗口。validator 在末次 Account/Provider/Share 复核后，以同一时刻再次检查两类证据，期间过期即拒绝。Opus 5.5、Sonnet 5.5、Haiku 5.5 和普通 OAuth inference 无需检查套餐采样时间。这只是私有验收时效规则，不改变生产 Claude wire，也不是跨 API 原子快照。

私有 receipt 在任何控制面请求前由只读描述符限量读取；读取前后还比较同一文件的 dev/inode、链接数、大小、权限及纳秒级 mtime/ctime。普通等长原位改写即使发生在首次读取后、EOF 检查前，也会失败关闭。这是文件快照稳定性门槛，不保证元数据可复原的并发对手面前具有原子视图，也不证明部署 commit 与本地 HEAD 一致。

最终接受前还会重新解析配置的 receipt 路径，并与读取时保存的文件指纹比较 dev/inode、链接数、大小、权限及纳秒级 mtime/ctime。若控制面校验期间路径换成另一文件，或原文件被等长原位改写并留下元数据变化，验收失败关闭。这不是跨 API 与文件系统的原子事务；恶意元数据复原及最终检查后的变化仍需由受控私有文件位置和运行环境防护。

最终文件复核还会通过 `O_NOFOLLOW` 只读描述符重新读取至多 1 MiB 的完整 receipt 原始字节及 EOF，并与最初验收的字节逐一比较；读前、读后及配置路径的文件身份也继续复核。各 operation 的对抗 fixture 在控制面请求期间等长改写文件、让末次元数据读取返回旧值时，旧流程会错误接受，现在全部脱敏拒绝。元数据伪装只用于验证内容不能由元数据替代，并不表示普通用户能恢复真实 `ctime`；末次检查后的并发变化及跨 API 原子性仍不由此保证，离线 fixture 也不能提升真实 Anthropic 接受性。

各项模型目录验收都以 `app=claude`、`expectedShareId` 与 `expectedProviderId` 请求签名 Router ingress 的 `/v1/models`。Server 先按实际签名 Share 选择 Provider，再拒绝与所选 operation 预期不符的目录；普通 `providerId` 查询参数不承担选择作用。此门槛只证明目录路由绑定，静态 Claude 模型目录命中不等于订阅 entitlement，也不使目录与后续请求成为原子快照。

私有 validator 要求两次目录来源均为 `claude_oauth_models`，`stale=false`，取数时刻在最近 120 秒内，允许最多 60 秒正向时钟偏差。两次读取须保持同一取数时刻和相同目录内容。完整目录中的模型 ID 必须非空、无首尾空白且唯一，选定 ID 恰好出现一次。摘要按 ID 排序，纯重排可接受，模型增删或能力变化拒绝验收。目录摘要不写入 schema-v1 receipt。目录稳定性无法单独证明真实调用权益。

十个 operation 分别判断输入并维持独立 receipt。输入不全时 validator 输出 `blocked_inputs/live_pending`；fixture 模式只能验证合同并输出 `contract_verified/live_pending`。任何一个 operation 的通过都不能提升其他项，也绝不能把 SKIP、fixture 或 probe 结果记为真实通过。

## 非目标与剩余外部风险

- 不实现多账号调度、权重、健康故障转移或 quota spillover。
- 不保证上游账号本身的订阅状态、风控状态或区域可用性。
- 本地测试不能证明真实 Anthropic OAuth endpoint、真实模型权限和长时间流在生产网络中可用；这些只能由上面的 external gate 给出证据。
- persistence degraded 期间若宿主机在重试成功前崩溃，旋转后的 token 仍可能丢失；readiness 和告警用于缩短这一风险窗口，无法替代可靠磁盘。

## 流式 message_delta 的结构边界（2026-10-10）

Claude OAuth 流只有在 `message_start`、至少一条含对象 `delta` 且 usage 合法的 `message_delta`、`message_stop` 满足既有顺序时才可记为完成。缺 `delta` 或其值为 `null`、字符串、数组均在检查阶段失败；空对象 `{}` 仍兼容已有 usage-only 形状。此处仅加固本地成功门槛，不改变出站请求或推断真实厂商支持范围；各项 operation receipt 与续线程/beta 验收仍待独立证据。

## SSE 本地协议错误的回显边界（2026-10-10）

流式检查器拒绝事件名与 `data.type` 不一致、未知事件先于 `message_start`、内容块 delta 类型不兼容等畸形流时，本地 502 诊断不回显上游提供的未知事件名或类型。已知协议类型仍用于定位结构错误；正常上游 `error` 事件按原语义处理。此项只防止本地协议诊断成为上游文本回显通道，不修改 Claude OAuth 出站 wire 或各项真实验收状态。

## SSE 检查器失败状态锁存（2026-10-10）

一次 `push` 或 `finish` 已因协议或容量错误失败后，同一 `AnthropicSseInspector` 不得再被迟到事件修复为成功；成功终态后又发现冲突帧，也不得让 `finish` 洗白该错误。第一次错误保留原分类，后续调用返回固定本地错误且不再暴露成功终态或 message ID。正常消息、上游 `error` 事件和出站 Claude OAuth 请求不变。该离线状态机约束不构成真实订阅账号验收，各项 operation receipt 与续线程/beta 仍待证。

## 终止原因的类型与后续内容栅栏（2026-10-10）

流式 `message_delta.delta.stop_reason` 显式为非空字符串时，检查器记住其值；随后任何 `content_block_start/delta/stop` 都作为本地协议错误拒绝，第二个不同终止原因也拒绝。缺省或 `null` 不打开此栅栏，保留 usage-only delta 后继续内容的既有兼容；`stop_sequence` 只校验字符串或 `null`，不据离线 fixture 限定厂商停止原因枚举。非流式 Messages JSON 共用字段类型校验。Claude OAuth HTTP 回环确认迟到内容不能记为成功或 completed 用量；此项不改变出站请求、CL-N7/CL-N8 或各项真实 receipt 的 `live_pending` 状态。

## 本地转发时间观察（2026-10-27）

Claude OAuth 的 Messages、Chat、Responses、Gemini 流/非流和独立 `count_tokens` 路径接入共享 request/attempt 观察器。HTTP 从转发入口开始，API 收包和鉴权不在该时段；既有 `first_token_ms`、deadline、用量、重试和提交判定保持。准入、发出、headers、首语义内容、body handoff、终态和末次已核算 request owner 释放分别观测，取消到释放也独立计时。HTTP body handoff 只表示框架交出正文，不代表 socket 写成功或客户端已消费。

首语义内容排除空 block、ping、签名、usage 与停止原因；有效零 `count_tokens` 仍算结果。`max_tokens`、`pause_turn`、`schema_enforcement_failed` 和 `model_context_window_exceeded` 将当前 attempt 观察为 incomplete。指标标签使用固定 Provider/surface/phase/result，不含账号、模型、会话、正文或工具参数。JSON 生成响应复用既有语义/usage 解析结果；非权威观察失败不新增响应拒绝。此观察器不构成厂商接受性或性能提升证据，十项真实 operation 继续分别保持 `live_pending`。

## 2026-11-27 R6 Advisor 归属研究结论

R6F-CL-01 按计划的“无法证明约束时保留当前透传”退出。推荐 CLIProxyAPI 47f18e4d 的 owner store 是网关凭据迁移策略：只识别明确 server Advisor 块；未知首次保留，上游接受后登记，已知 foreign 才删。它不能单独证明厂商密文绑定规则，也不能证明普通 client tool 名 advisor 属于此机制。Server 保留精确 advisor_20260301 beta、CountTokens 独立集合、opaque 历史和最终 CCH 顺序，不引入猜测归属或删块逻辑。

若未来独立证据确认 owner 约束，同 owner 保留；已知 foreign 应在发网前给出可恢复冲突，unknown 不猜、不删。最多记录受产品/Profile、Provider/runtime、Account durable owner/身份代次、Share/调用者/session 约束的 ID 摘要，沿既有父预算；不得存正文/密文，不能因 token 字符串刷新就判换 owner。CountTokens 成功不能登记推理归属。当前尚未实现这份候选设计。

既有 Thread 省略历史会按绑定及协议元数据隔离；客户端完整历史没有独立 Advisor provenance 记录，不能宣称被同一机制全面保护。JSON/SSE/CountTokens、工具续轮、显式重绑与重启未知来源的真实接受性各自 live_pending。冻结来源、三状态设计和本轮已有测试验证见 assets/contract/r6-claude.json 与增强总账§24.5。
