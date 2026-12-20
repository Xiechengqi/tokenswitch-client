归档文档 · 只读 · 不代表当前实现

# DeepSeek Web Account 单账号反代

本文定义 tokenswitch-client 的 `deepseek_account` Provider 边界。它只覆盖 `chat.deepseek.com` 的 Web bearer、session 与 PoW 协议，不等同于 `api.deepseek.com` 的 `deepseek_api` API Key；Server 不实现账号池、轮询、权重、配额/冷却/并发选号或跨 Provider、Account、credential rail fallback。

## 凭据与固定身份

- 每个 DeepSeek Web Provider 必须显式绑定一个 `deepseek_account` Account 及其 `authIdentityGeneration`。Claude Messages Surface 是 Native；Codex Responses/Chat 经 Anthropic Messages 桥接到同一 Native 链（compact 拒绝为 400）；Gemini 保持 unsupported。
- 导入接受原始 Web Token、带一个 `Bearer ` 前缀的值，或仅含字符串 `value` 和可选 `__version` 的 localStorage JSON。输入上限 16 KiB，拒绝控制字符、重复字段、Cookie 和 `sk-` API Key。持久化前提取单个无空白的 Token。`tokenType` 若存在只能是 `Bearer`。
- 导入拒绝 refresh token、ID token、API key、scope、extra headers，以及 `profile`/`raw` 中递归出现的 access token、Cookie、密码、session token 或其他 credential 字段。密码登录、浏览器 Cookie、自动刷新与替代凭据恢复均不存在。
- token 只进入加密的 Account 存储；Provider 不保存副本。`deepseek_api` 的 Provider-owned key 不能创建或填充 DeepSeek Web Account，Web bearer 也不能转成 API Key。
- Account identity 或 token generation 变化后，旧 Provider/runtime/session scope 立即失效；请求必须由管理员显式重绑或继续使用相同 Account 的新代际。

## 固定协议与 session

生产 origin 固定为 `https://chat.deepseek.com`，Account、Provider 设置和请求输入不能覆盖。一次生成依次执行：

1. 创建或复用当前 scope 的 `/api/v0/chat_session/create` session；
2. 从 `/api/v0/chat/create_pow_challenge` 取得仅针对 `/api/v0/chat/completion` 的 challenge；
3. 求解 `DeepSeekHashV1` 并调用 `/api/v0/chat/completion`；
4. 以严格终态状态机投影为 Claude JSON 或 SSE。

30 分钟 session cache 最多保存 256 个 scope，并以 single-flight 创建。scope 同时包含 App、Provider id/revision、runtime fingerprint、Account id、`authIdentityGeneration`、`tokenRefreshGeneration`、Share、签名用户、客户端 session/request id 与 reviewed model；任一维度漂移都不能命中旧 session。

对于 HTTP 错误，只有“已经复用的 session”在 completion 返回 400、404 或 409 时，才可在下游提交前删除该精确 scope、用同一个 Account 新建 session 并重放一次。401、403、429、5xx、网络/协议错误、新 session 首次失败、第二次失败和任何下游业务输出后的错误均为终态。恢复路径不会读取第二个 Account、Cookie、API Key 或另一个 Provider。

## PoW、模型与响应语义

- PoW 只接受 `DeepSeekHashV1`、固定 completion target、64 位十六进制 challenge、有界 salt/signature、1–1,000,000 difficulty、30 秒过期时钟容差和最多 15 分钟未来 horizon；求解在 blocking worker 中执行。
- reviewed catalog 只发布 `deepseek-v4-flash`、`deepseek-v4-pro` 及其已审计的 thinking/search 变体。Claude Sonnet/Opus aliases 映射到该目录，未知模型 fail closed。
- `/v1/models` discovery 必须先复核当前 Provider 的显式 Account、identity generation 和非空 bearer；结果标记 `reviewed_deepseek_web_catalog` 与 `live_pending`，只表达 text、tools、thinking/search capability，不与静态、API-key 或其他账号目录合并，也不宣称动态 entitlement。
- 多轮 prompt 保留 system/user/assistant 文本、thinking、search citation、声明工具及 nonce-bound tool call/result 关系；图片输入见下文 P3。
- non-stream 与 stream 都解析 reviewed content、fragment、status 和 search-result 形态。一个响应必须有且只有一个合法 terminal；截断 EOF、坏 JSON、terminal 后数据、重复或矛盾 terminal 均失败关闭。工具请求在完整收集和校验后才向下游发布，提交后不允许透明重放。

## 凭据验证与故障处理

在账号中心登录对应的 DeepSeek Web 账号后，从 chat.deepseek.com 的聊天请求复制 Authorization 值。选择现有账号的“更新凭据”保留绑定。界面提交前用新凭据创建临时会话并尝试删除，不发送聊天内容。验证失败保留原值。验证期间检查账号实例、身份和 Token 代际，拒绝过期结果。更新成功后对绑定的 Provider 发起后台测试模型请求，可能消耗上游额度。验证结果和时间显示在当前页面，刷新后重新验证。

旧版本保存的 JSON 包装值可先用“验证凭据”检查内部 Token。该操作不重写存储。出现包装提示时，用“更新凭据”重新提交。兼容导入命令允许新的离线导入，无在线验证的导入不证明上游接受凭据。

| 现象 | 处理 |
|---|---|
| `deepseek_credential_invalid`，40003 或上游 HTTP 401 | 更新对应账号的 Web Token。无需替换 Router Share Key |
| `deepseek_access_denied`，上游 HTTP 403 | 核对账号访问权限及网络出口。带 WAF 标志的响应单独处理 |
| 绑定或身份代际错误 | 核对 Provider 绑定并显式重绑 |
| 暂时无法连接 | 检查网络，保留原凭据 |

Claude 与 Codex 探针共用真实请求的模型策略及 Messages 转换。账号检测只证明可以创建会话。测试模型还要求完整的模型响应。Router 连接测试另行验证签名 Share、隧道和下游协议。

## Provider test 与验收边界

Provider test dry-run 只做本地检查：固定 origin、reviewed model、bearer-only materialization、Provider/Account binding 和 credential generation；不会联网。显式 network test 使用同一 Native session → PoW → completion → terminal 链，另设总 deadline 和 4 MiB 读取上限，结果以结构化 outcome 返回且错误脱敏。

本地 fixture 覆盖严格导入、PoW bounds、request/stream/thinking/search/tool/terminal、session scope、400/404/409 原账号单次重建、401 终止、Account generation drift、reviewed discovery 和 Native provider test。它们只能标记 `fixture_verified`。

真实验收仍需一个明确授权的 bearer fixture，分别记录以下脱敏 receipt：

- import、Provider binding、reviewed catalog 与 dry-run/network test；
- non-stream、stream、thinking、search citation、tool call/result；
- session 复用、失效 session 单次重建、401/403、429、5xx、PoW 过期/漂移与 token 撤销；
- 日志、API、错误和持久化文件不泄露 bearer、session id、PoW signature 或 prompt。

真实凭据未提供前保持 `fixture_verified` / `live_pending`，不得标记 live verified。


## R5 DS-01 PoW 取消与 CPU 工作准入（2026-11-10）

`assets/contract/r5-deepseek.json` 冻结 OmniRoute 的 committed Web/session/PoW/stream 形状及十组本仓合同。本仓通过 Claude 原生链及 Codex 桥接访问固定 chat.deepseek.com、显式导入 Web bearer；过期需重导入，不自动借密码、Cookie、API key 或其他账号。工具仍是 nonce-bound 文本模拟，不标成 native。

资源复核发现原 blocking PoW 在调用方取消后继续搜索，且没有独立并发准入。两个反例先以原搜索循环分别证明取消/已过期本地 deadline 仍返回42。现每进程最多两个 worker，最多等待100ms准入，本地工作deadline至多10秒且受challenge既有expiry/skew窗口约束；取消在worker开始、每64次hash及生成header前检查。真实blocking closure一直持permit到退出，取消await不会早释许可或排入更多CPU任务。它是协作检查，不是OS抢占或硬实时上限。

容量拒绝为明确本地503，不执行completion、不触发刷新/需重登录/冷却或换身份；已有Provider test的coarse outcome沿用upstream并附503及固定local-capacity说明。既有session generation、单次同账号重建、401终态、strict terminal/thinking/search与nonce工具注入拒绝均保留。长期session/index父预算另归CORE-02，真实PoW/token/model接受性继续live_pending，实际验证见增强文档§22.16。


R5 CORE-02：session/cache index 与最多64个活动 distinct session-flight 接进程父预算，session快照共享不可变payload；256条/30分钟边界保留。失效、替换或淘汰后，仍被当前转发持有的session延续计费至最后引用；父预算/flight容量拒绝返回503，不写needsRelogin、不触发额外修复或账号切换。PoW的既有真实worker准入、取消及到期规则保持。计时的completion headers不包含session创建与PoW准备。公共本仓合同见 `assets/contract/r5-shared-core.json`；真实接受性仍live_pending。

## 2026-12-18 DeepSeek Web 协议增强（P0–P3）

基于 `deepseek-web2api-free` v4.2.0 的只读协议审计，在不改变单账号 bearer-only 固定身份、`ResidentMemoryBudget` 计费与 Claude Native Surface 边界的前提下，完成以下增强：

- **P0（SSE 与错误治理）**：`DeepSeekSseDecoder` 支持 `event: ready`（提取 `response_message_id`）、纯 `{"v":str}` token 帧、`response/fragments/-1/content` 按当前 lane 分流、fragment 切换首帧 seed，以及 200 OK 隐藏错误（`biz_code == 5`/静音 → `UserMuted` 429、`event: hint` 限流 → 429、`event: toast` → 502）与 AWS/Cloudflare WAF 识别；`completion` 请求体携带 `parent_message_id`、`ref_file_ids`、`stream` 与 `"default"` `model_type`。
- **P1（多轮链、增量 Prompt 与压缩）**：`DeepSeekSessionData` 纳入 `parent_message_id`、有界 `sent_prompt`、`uploaded_files`（按 SHA-256 去重）与 `diverged_turns` 并全部计入 `ResidentMemoryBudget`，仅在响应成功后提交；复用 session 时按前缀计算 `delta_prompt`，发散时保留链并重发完整 prompt；单次同账号重建强制清零 `parent_message_id` 并切回完整 prompt 及全量 `ref_file_ids`，同时异步最佳努力清理旧上游 session；新增 88,000 加权字符三段式 Prompt 压缩（代码围栏感知）。
- **P2（DSML + Nonce 与 `StreamSieve` 真实流式）**：工具契约升级为 DSML + CDATA + 单次请求随机 nonce（兼容半角/全角/重复竖线与 legacy `<tool>` 降级），支持 Claude `tool_choice`；流式路径接入有界（1 MiB）迭代式 `StreamSieve`，普通文本实时下发，仅缓冲疑似工具块并在整批通过 nonce/白名单校验后流式发射 `tool_use` 块，移除原 `prepared.has_tools()` 的强制全量缓冲。
- **P3（多模态图片上传）**：PoW `target_path` 白名单扩展至 `/api/v0/chat/completion` 与 `/api/v0/file/upload_file`；复用 `remote_image.rs` 的 SSRF/DNS/大小校验，将 Claude `image` block（含 `tool_result` 嵌套）归一化为稳定 SHA-256 marker，通过 multipart `/api/v0/file/upload_file` + 重复 `file_ids` 参数轮询 `/api/v0/file/fetch_files` 至 `SUCCESS`，会话内按摘要去重。Codex/Gemini Surface 仍按现有合同保持未展开。

以上变更全部由本地单元测试与回环 fixture 覆盖，无真实授权 bearer 实测前继续保持 `fixture_verified` / `live_pending`。

## 2026-12-19 Codex 桥接、session 生命周期与增量稳定性

基于 `deepseek-web2api-free` v4.3.0 的只读对照，不改变单账号 bearer-only、固定 origin 与父预算边界：

- **Codex Surface**：`special.deepseek_account` 的上游格式固定为 Anthropic Messages；Codex Responses 与 Chat Completions 通过 `codex_to_deepseek_anthropic` 适配器转换请求，非流式经响应转换、流式经 `StreamEventTransformer` 投影；`/responses/compact` 及其他路由在上游调用前 400。reviewed catalog 声明 text 输出与 text/image 输入，使 Codex 模型筛选保留目录项。
- **上游 session 清理**：没有客户端 session id 的请求视为一次性会话，完成或取消后最佳努力删除；被替换、过期、LRU 淘汰或失效的缓存 session 进入有界（1024）、去重、仅限已记录所属 Account 的退役队列，按 Account 每批最多 64 个调用 `/api/v0/chat_session/delete`。仍被在途请求租用（lease）的 session 不会删除。删除失败只记日志，不影响下游结果。
- **增量 Prompt 稳定**：有客户端 session 的对话使用进程密钥 HMAC 派生的稳定工具 nonce，历史 `tool_use` 以同一 nonce 的 DSML 回放；“继续工具结果”提示语作为不参与前缀比较的 suffix 发送。缓存只保存已发送正文的长度与 SHA-256 指纹，不再保存原文或受 256 KiB 上限截断；压缩在发送时对增量尾部执行。
- **空响应重试**：上游在任何正文、思考或工具输出前以合法终态结束且无内容时，在同一 Account 上新建 session（parent 置空、完整 prompt）重试一次；仍为空则 502。已向下游输出后不重放。
- **并发默认值**：DeepSeek Web Account 默认每账号 2 个在途请求，Provider/Account 设置或 `TOKENSWITCH_ACCOUNT_MAX_CONCURRENT` 显式配置仍优先。
- **模型类型**：completion 的 `model_type` 恒为 `"default"`；flash 与 pro 是同一上游模型的目录别名，差异仅在 thinking/search 开关。

以上变更由本地单元测试与回环 fixture 覆盖，保持 `fixture_verified` / `live_pending`。


## 2026-12-19 Responses 续聊、工具约束及终态提交

Codex Web 请求沿用原有签名 Share 和 Messages 桥接。当 Share 开启 `previousResponseCacheEnabled` 且请求带有已签名用户身份时，Responses 默认保存 30 分钟的进程内快照。否则不保存，显式请求保存会被拒绝。请求可设置 `store=false`，该轮仍可引用有效的父响应，但自己不产生可检索记录。服务重启后快照失效。客户端可在同一绑定下通过 `GET /v1/responses/{id}` 查询，或用 `DELETE` 删除。独立快照保留自己的完整历史，删除父响应不级联删除已有子响应。后台任务、远程压缩、独立 conversation 和 cancel 未开放。

- 作用域包含 Share 与配置版本、签名用户、Provider 与版本、运行时指纹、账号实例及凭据代际。续聊另校验实际模型。无效父响应返回 409，资源不存在或不属于调用方返回 404。
- 每轮使用独立上游会话重放历史输入和已完成的消息、工具调用。只使用本轮 instructions。图片替换为摘要标记，回放时使用所属账号的已上传文件引用。客户端元数据不写入快照。
- 最多 512 条、每个作用域 128 条、总序列化容量 32 MiB、单条 4 MiB、128 层和 1024 项。驻留字节计入进程父预算。达到容量后旧记录可能提前失效。
- Responses 默认每轮最多调用一个函数，显式并行最多 64 个。执行前核对结果 ID，输出前逐批验证 nonce、工具名、数量和显式 `strict=true` 的内联 JSON Schema。引用型 schema 暂不支持。流式失败产生 `response.failed`，不会写入成功快照。
- 图片在独立阻塞任务中验证，最多同时两个解码任务。单图最多 1600 万像素，整次请求最多 3200 万新增像素，单边最多 16384 像素。拒绝损坏文件与动画。
- 协议桥接完成后才提交可复用会话和成功状态。失败、取消仍按已产生的用量结算，未完成的上游会话退役。

本地回归使用 `RUST_MIN_STACK=67108864 cargo test --locked --lib deepseek`。安装 OpenAI Python 和 JavaScript SDK、Codex CLI、Claude Code 后运行 `scripts/smoke/deepseek-compat.sh`。该脚本只连接本地测试服务，使用合成 Share 与模拟上游。真实 Router、Web bearer、模型及历史文件可用性单独验收。


## 创建会话对照验收

仅在具备授权测试账号时，从安全的进程环境读取 `DEEPSEEK_WEB_TOKEN`。单次执行 `DEEPSEEK_SESSION_PROFILE=A cargo test --locked --lib deepseek_live_session_profile -- --ignored`。A 使用当前 Android 请求，B 只切换为 Web 请求头，C 再切换为 target_path 请求体，D 额外携带独立 PoW。每次仅测试一个配置并尝试清理临时会话。先确认凭据有效，遇到认证拒绝停止并更新凭据。记录配置、时间和脱敏结果，不记录密钥、会话 ID 或 PoW。B、C、D 仅编入测试，未在真实环境证明需要切换时保留 A。
