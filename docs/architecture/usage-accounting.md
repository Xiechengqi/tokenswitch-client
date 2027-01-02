# Usage Token 口径

`tokenswitch-client` 将 usage 统一成互不重叠的 fresh input、cache read、cache creation、output 四桶，再保留兼容字段供 router/market 使用。

- `rawInputTokens`：总输入量，即 fresh + cache read + cache creation；OpenAI/Gemini 的 inclusive input 原样进入这里，Anthropic 的 exclusive input 会补回 cache 两桶。
- `inputTokens`：归一后的 fresh input；router/market 字段名不变。
- `cacheReadTokens`：命中缓存的输入 token。
- `cacheCreationTokens`：写入缓存的输入 token。
- `outputTokens`：输出 token。
- `totalTokens`：优先使用上游 `total_tokens/totalTokenCount`；缺失时按 `rawInputTokens + outputTokens` 推导。

上述 Token 桶不表示成本金额，不混入钱包或 Provider 账单。显式协商 Share v10 后另建独立 USD 等值配额 ledger，以 Router 冻结价目做精确定点换算，不重解释既有 Token 数量；有界准入、结果分类结算和对账恢复见 [双口径额度](../share/value-quotas.md)。

Anthropic 明确报告缓存创建时长时，`cacheCreationDetails={fiveMinutes,oneHour}` 保留 5m／1h 原始量，和须等于合并 cache creation。单报合并量不能补成虚构 5m；原四桶总数不双计。Router 明确协商 `cacheCreationTtlV1` 后才输出两字段，即使 USD 功能未开启也可独立协商。

Kiro `meteringEvent` 的 credits 是独立的 Provider 计量，不是 Token：

- `creditUsage`：usage log 中可选的本次 credit 合计；上游明确报告 `0` 时保留为零，旧记录或未报告时为 `null`/缺失。
- Kiro 三种 text surface 的响应 usage 还会按需保留 `credit_usage`、`credit_unit`、`credit_unit_plural`；多次有效事件按增量求和，单位标签取最后一个非空值。
- 非有限、负数、单事件或累计超过 `1_000_000_000` 的值不进入计量。
- credits 不加入 `inputTokens`、`outputTokens`、cache token、`totalTokens`、Share token 用量或 token quota。

该口径来自脱敏 fixture 和对照实现证据；真实订阅账号的多事件语义仍为 `live_pending`，在完成 live 验收前不把 credits 用作扣费或配额决策。

Codex OAuth Images 在同一 usage log 额外记录独立的输出元数据，不把图片字节换算成 Token 或费用：

- `imageCount`：语义完成并成功渲染的图片数。
- `imageBytes`：base64 解码后的图片总字节数。
- `imageFormat`：`png`、`jpeg`、`webp`；多种格式时为 `mixed`。
- `imageWidth` / `imageHeight`：可识别时的实际像素尺寸。
- `imageSize`：实际 `WIDTHxHEIGHT`，无法识别时回落到上游 size；多种尺寸时为 `mixed`。

图片元数据只在语义 completed 后写入。partial image、失败、超时或客户端取消不会被统计为成功输出；Prometheus 对应暴露 `tokenswitch_codex_images_requests_total`、`tokenswitch_codex_images_output_total` 和 `tokenswitch_codex_images_output_bytes_total`。

解析来源：

- Claude/Anthropic：支持 `message.usage`、`usage`、流式 `message_delta` 的 `usage` / `delta.usage`，并识别 `cache_read_input_tokens`、`cache_creation_input_tokens` 及 camelCase/cache alias。
- Codex/OpenAI：支持 `response.usage`、OpenAI Chat `stream_options.include_usage` 末尾 `usage`、`input_tokens_details` / `prompt_tokens_details` 下的 cached、cache creation、`cache_write_tokens` / `cached_creation_tokens` 别名；显式零值会保留。
- Gemini：支持非流式和流式 `usageMetadata`；流式场景按上游累计块覆盖，最终保留最新累计值。

通用 Chat 上游的流式请求统一带 `stream_options.include_usage=true`，覆盖 Claude Messages、Gemini、Codex Responses 和 Chat 直通。先从上游原始流记账，再按调用方协议输出。累计用量按字段取最新值，和结束原因同帧或单独到达都只结算一次。Chat 调用方未明确请求用量时，隐藏仅含用量的 `choices: []` 帧，保留正常结束帧。上游没有返回 Token 用量时，保留原有的缺失或中断状态。符合下列条件的请求会在本地估算 Token。

### 上游没有返回 Token 用量时

通用文本生成转发在格式转换前统计上游响应。只要上游给出任一 Token 数量，哪怕只给输入、缓存、总数或显式零值，都保留原值，不补其余字段。Codex WebSocket 按每轮实际发出的生成请求独立统计。OpenCode Zen 沿用原处理。

| 请求终态 | 估算条件 |
| --- | --- |
| 调用方停止 | 上游已成功响应，且已收到至少一个可识别的生成事件。可以只有输入 |
| 上游中断、缺少结束事件、空闲超时 | 已收到正文、思考或工具参数 |
| 流式或非流式正常完成 | 已收到正文、思考或工具参数 |
| 上游 HTTP 错误、网页、解析错误、尚无有效事件 | 不估算 |

健康检查、独立图片和视频、嵌入、计数、compact 以及市场管理的请求不参与。调用方停止后默认立即停止读取，不为估算继续生成。已有的可选 OpenAI 回执收集仍默认关闭，开启后优先采用上游用量。没有回执时只统计断开前的内容。

- 输入单次扫描发给上游的 JSON，按英文字母、数字、空白、标点和多字节文字加权，内嵌图片或文件按每份 256 Token 估算。输出按正文、思考、工具参数计量，Responses 已累计的增量和最终快照不重复相加。
- 同一服务和实际请求模型最近完成的上游用量用于校准。输入使用含缓存的总输入，输出独立计算。真实值与初估值的比例限制在 0.5 到 2 之间，首次直接采用，以后新样本权重为 25%。内存中最多保留 512 组，重启后恢复默认比例 1。只保存计数与比例，不保存正文。
- 估算写入原有输入、输出和总数字段，标记 `usageEstimated=true`，不虚构缓存命中或创建量。请求列表和详情标出约数。保留 `usageState`、`outcome`、`streamStatus`，成功但缺失用量的筛选、计数和覆盖率仍按上游证据计算。
- 统计总量、普通分享总额度、个人 Token 上限（含账号周期）使用同一条记录。重放按请求和修订去重。历史记录不回填。市场试用和付费授权、Router 确认用量、账号用量参照和真实用量均值不使用本地估算。
- 美元额度仍按原用量证据、预占和送达字节分类结算。估算时新增的输入、输出和总数不作为美元用量证据，也不改动原来的送达字节数。

会话关联：

- `sessionId` 会写入本地 usage log，并在 Router Share request log sync 时传给 router。
- 外层 `x-tokenswitch-session-id` 优先于各 surface 自身候选；候选值最长 256 字节，且只接受字母、数字、`-`、`_`、`.`、`:`。
- Claude 从 session header、JSON 字符串形式的 `metadata.user_id.session_id`、legacy `_session_` 后缀和 `metadata.session_id/sessionId` 提取。
- Codex 优先从 body `prompt_cache_key` 提取，再读取 `x-session-affinity`、`x-client-request-id`、`session_id`、`x-session-id`、`x-codex-session-id`、`x-codex-window-id` 和 metadata/session 字段。
- Kiro 找不到有效 session 时生成 request-scoped anonymous ID；同一请求的 conversation、prompt-cache namespace 和 usage correlation 复用该 ID，不同请求不会共享固定 `anonymous` scope。

Stream 状态：

- `pending`：stream 请求已开始，尚未收到上游结束。
- `streaming`：已收到首个上游 chunk。
- `completed`：上游正常结束。
- `upstream_error`：上游 stream 过程中报错。
- `interrupted`：客户端在 stream 结束前断开。
- `failed`：Images 上游显式失败、协议错误或本地渲染失败。
- `timeout`：Images 首事件或事件后空闲超时；usage `statusCode` 为 504。
- `client_cancelled`：Images 下游 Body 被取消；usage `statusCode` 为 499。

Images 为穿过 Cloudflare 保持连接，可能在最终结果前提交 SSE comment 或 JSON 空白。因此 wire HTTP status 可能保持 200，终态应以完整 payload 和 usage log 的 `statusCode`/`streamStatus` 为准。

Grok OAuth 媒体与文本共用同一终态 Usage 记录模型，但媒体没有 token 语义：

- `requestKind` 固定为 `image` 或 `video`；`operation` 区分 `image_generation`、`image_edit`、`video_generation` 和 `video_status`。
- `usageState=not_applicable` 是正常终态，不计入 missing/parse/transform error，也不把 token 兼容字段当作真实零值。
- 视频创建记录保存 `mediaTaskId` 和 submitted/status；状态查询通过 durable task binding 写入 `parentRequestId`，关联原创建请求。
- 视频参数只保留有界的 `videoDurationSeconds`、`videoResolution`、`videoAspectRatio`；错误只保留有界摘要。prompt、图片原始字节、凭据和原始私有响应 URL 不进入 Usage。
- Router Share 同步合同 v5 携带上述字段。Router 普通请求列表排除签名的 `HealthProbe`，并可按 `requestKind=text|image|video` 在数据库查询前过滤和分页。

Cursor 已于 2026-12-03 退役（`0141d00`），其 semantic retry 估算 usage 与 `cursor_tool_retry_total` 指标随之删除；历史记录保持原值。


2026-11-17 独立能力增量：Token/USD/无限额均受 Share 操作权限控制；切换额度单位不改变操作集合，也不重置历史用量。部分缺价仅标记缺价维度，已知费用继续记账；资源原生量不伪造 Token。核心 schema8 增加能力/续接/异常证据与永久能力设置回执，详见 [独立扩展能力](../share/extended-capabilities.md)。本轮已实际执行本地回归与组件/浏览器验证，原文历史仅编译记录不代表本轮验证范围；真实验收仍 live_pending。

## 使用统计中的失败与用量记录

所有统计查询都先按请求开始时间和其他条件取交集，再汇总或分页。请求列表和详情增加 `failureClass`，保留 `outcome`、`failureKind` 和 `serviceFailureReason`。成功和进行中的请求没有失败分类。内部调用只累加用量。下表按顺序匹配用户请求，每次失败只计一次。

| `failure` | 计数 | 依据 |
| --- | --- | --- |
| `service` | `serviceFailureCount` | 与首页连续故障判断共用 `traffic::classify` 的 Failure。也可直接筛选 `auth`、`quota`、`rate_limit`、`timeout`、`network`、`upstream`、`response`、`local` |
| `stopped` | `stoppedCount` | 没有明确响应错误证据的送达失败、499、取消或中断标记，排除重启写入的中断 |
| `blocked` | `blockedCount` | 明确的分享限制，也可用具体原因筛选 |
| `rejected` | `rejectedCount` | 其余请求类 4xx、内容检查、账号并发、额度准入或内存保护等 |
| `unknown` | `unknownFailureCount` | 其余失败。仅凭未选定服务、通用转发错误或尝试次数无法确定原因 |

`failure` 的允许值见 `assets/contract/web-runtime-contract.json`，非法值返回 400。五项之和等于 `failureCount`。`outcome=failed` 仍选全部失败。接口的 `successRate` 和 `usageCoverage` 保持原计算方式。页面成功率为成功数除以成功、服务问题和未查明三项之和，分母为零显示短横线。

生成请求没有有效回答时，即使调用方收到原样透传的 HTTP 200，本机也记为失败。真实请求、诊断、定时检测和添加服务检测优先使用错误对象或错误事件中明确的 `code`、`type`、`status`，不从错误文字推断原因。错误原因只记录固定标记和安全说明，不保存对方返回的原文，不改变调用方响应、路由或重试，不回填历史记录。

| 200 响应里的错误示例 | 本机标记 | 页面分类 |
| --- | --- | --- |
| `overloaded_error`、`server_error` | `upstream_response_error` | `upstream` 对方服务出错 |
| `rate_limit_error`、`rate_limit_exceeded` | `upstream_response_rate_limit` | `rate_limit` 被限流 |
| `authentication_error`、`invalid_api_key` | `upstream_response_auth` | `auth` 密钥或登录被拒绝 |
| `insufficient_quota`、`credit_balance_exhausted` | `upstream_response_quota` | `quota` 额度已用完 |
| `new_api_error`、只有顶层 `code` 和 `msg`、空白或网页 | `upstream_response_invalid` | `response` 对方返回的内容无法识别 |

例如，单独的 `{"code":401,"msg":"…"}` 没有错误对象，仍归为 `response`。同样的数据若由 SSE 的 `event: error` 明确声明为错误，探测和请求记录都按数字 401 归为 `auth`，不根据 `msg` 的文字判断。

调用方收到错误后关闭连接时，记录可以同时包含上述五种标记之一和 `deliveryFailure`。首页连败、通知、使用统计和请求详情按响应错误归为服务问题，保留送达失败字段。流终态为 `client_cancelled`、`cancelled`、`canceled` 等主动取消时仍归为调用方停止。调用方在首段前或流尚未结束时断开，不据此判定上游返回了空响应。

已由协议处理为明确 HTTP 拒绝的响应沿用原分类，包括 Claude 非流式的 529 和 429。上述五种标记沿用同一套预占释放规则。

- 非流式请求和检测只判定非 JSON、空响应、明确的错误内容或仅含 `code`、`msg` 等元数据的响应。其他非空 JSON 对象从宽处理。404 / 405 只在正文不是 JSON 时使用此原因。
- 流式请求和检测识别 Anthropic Messages、OpenAI Responses、Chat Completions 和 Gemini 四种格式。任一格式已经开始回答，后续中断沿用原分类。向量、计数、compact 和独立图片、视频接口不参加生成响应检查。后台请求沿用原任务状态。
- 额度结算读取转发器的标记和用量证据，独立于页面失败分类。普通分享的 Token 额度按上游用量或符合上述条件的本地估算累计。美元额度在该次请求终态没有用量、资源或输出证据时立即释放空预占，保留以后补记真实用量的能力。已有用量沿用原结算规则，释放预占不代表可安全重试。

首页和服务通知按接口统计连续失败。已选定服务的终态 5xx 若归为 `unknown`，也计入三次门槛，显示「原因不明」并链接到「未查明」筛选。重启中断、调用方停止、分享限制、拒绝和内存保护不计入。成功请求或有效的成功模型检测清零。连续失败不会把「未查明」改计为「服务问题」。

`overview.serviceFailures` 按 `bundleId` 和原因合并，使用最近完成时的名称和时间，按次数、最近时间降序取前 50 组。`omittedServiceFailureCount` 是其余请求次数。此处累计整个查询范围内的服务问题，首页连续故障另有重置条件和三次门槛。

请求列表和详情用 `shareBlock.reason` 说明被挡原因，并发限制另带当时的 `limit`。本机 SQLite 用可空列 `usage_records.share_block` 保存，归档时一并保留。旧版严格读取的记录 JSON、发给 Router 的请求记录和审计事件均不增加字段。历史记录只识别个人并发、分享并发和个人额度用完的明确代码，通用 403 不按当前设置倒推。

`overview.blockedCallers` 按分享、原因和邮箱合并，取最近一次的接口和上限。接口按当前分享设置复核，只有同一原因仍成立才标记 `active`。并发类要求仍有调用权限且当前上限不高于当时，按美元额度限制的人按其当前窗口的真实用量判断。缺少历史上限或查不到用量时 `active` 为 `null`，首页不提醒，使用统计也不写「已处理」。仍受限的组排在前面，同类按最近时间降序排列。最多返回 50 组，`omittedBlockedCallerCount` 统计其余请求次数。

首页按近 24 小时的数据提醒站长处理个人额度、到期、名单、接口和并发限制。并发类同组至少出现三次才提醒。市场管理的授权和已处理的限制只在使用统计中保留记录。服务成功率和健康判断不受影响。

`missingUsageOnSuccessCount` 和 `usageState=missing_on_success` 只统计成功且用量为 `missing` 或 `parse_error` 的用户请求。无需统计用量的媒体请求不算缺失。
