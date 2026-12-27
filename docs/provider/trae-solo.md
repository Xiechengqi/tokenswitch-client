# Trae SOLO / raw_chat 单账号反代

Trae SOLO、CN raw_chat 和 Intl raw_chat 当前开放 Anthropic Messages、OpenAI Chat Completions 和 OpenAI Responses。当前行为以第 10 节为准。后文带日期的协议记录保留了各阶段基线和 Gemini 转换测试。

> **状态：本地实现，`fixture_verified / live_pending`。** 本文是 CN SOLO、CN raw_chat、Intl raw_chat 三条单账号通道的权威合同，覆盖固定端点 OAuth/refresh、三个公开入口、流式、工具、推理、图片边界、续接与资源预算。第 1–6 节描述 SOLO 基线，第 7 节记录三通道的初始实现。仓库尚无真实 Trae 脱敏 receipt，不能据本地 fixture 声称 `live_verified`。不实现 IDE MITM、插件注入、桌面流量劫持、账号池或跨账号回退。

一个 Trae Provider Bundle 固定绑定一个同 ProviderType 的 Account：`trae_solo`、`trae_raw_chat` 或 `trae_raw_chat_intl`。初始请求、refresh、首次 eligible 401 恢复、目录与额度查询始终停留在该账号及其 auth/token generation；任何错误都不能改选账号、Provider 或 host。

## 1. 身份与固定端点

新增独立 `ProviderType::TraeSolo`（wire id `trae_solo`），不复用 Qoder 或 CodeBuddy 的凭据类型。SOLO 使用中国站点，下表列出固定的出站地址。

| Plane | Origin | Path |
| --- | --- | --- |
| OAuth | `https://api.trae.com.cn` | `/cloudide/api/v3/trae/oauth/ExchangeToken`、`/cloudide/api/v3/trae/GetUserInfo` |
| PKCE code exchange | `https://api.trae.cn` | `/trae/api/v3/oauth/ExchangeToken` |
| Agent | `https://trae-api-cn.mchost.guru` | `/api/agent/v3/llm_utils_chat`、`/api/ide/v1/get_detail_param`、有绑定验收记录时使用 `/api/remote/v1/models` |
| Billing | `https://api.trae.cn` | `/trae/api/v2/pay/ide_user_ent_usage` |
| Browser | `https://www.trae.cn` | `/authorization` |

Credential/import payload 中的 `api_host`、URL 或 Origin 不参与目的地选择；若出现非空自定义 host，导入必须拒绝或丢弃后明确提示，不能静默发送 bearer/refresh token。

账号 profile 保存稳定 UID、显示信息与一组随机生成后持久化的 machine/device identity。账号 id 从 ProviderType、UID 和固定 CN site 域分隔派生。UID、site 或 device ownership 变化推进 identity generation，旧 Provider 绑定冲突而不是自动重绑。

SOLO 数据面身份常量为：legacy refresh client id `en1oxy7wnw8j9n`、app id `6eefa01c-1036-4c7e-9ca5-d891f63bfcd8`、IDE `0.1.52` / version code `20260811`、plugin `2.3.62834`、function `solo_work_lite`。新浏览器登录使用 IDE PKCE client `ono9krqynydwx5`，与推理通道分开。默认模型只用于新建表单建议，不得替代 live model detail entitlement。

## 2. OAuth 与 refresh

浏览器授权仅发送 `http://127.0.0.1:<Server 端口>/authorize`，不得使用 localhost、其他路径或预置 query。三通道都使用 `auth_from=trae`、IDE client `ono9krqynydwx5` 和 PKCE S256；CN 浏览器／授权码兑换使用 IDE `3.4.3`，Intl 使用 `3.6.2`，不改变推理通道的版本头。256-bit 随机 `login_trace_id` 是 10 分钟 TTL、一次性的 OAuth state，并由官网以 `loginTraceID` 原样回传。Server 精确匹配 state、回调地址、发起管理员 principal；手动提交还必须匹配当前 `flowId` 与供应商类型。未知、过期、取消、重复或并发消费均拒绝，不遍历或猜测其他 pending flow。

回调读取 `authCodeInfo.AuthCode`，以仅留在服务端内存中的 verifier 调用固定授权码兑换端点；CN 为 `https://api.trae.cn/trae/api/v3/oauth/ExchangeToken`，Intl 为 `https://grow-normal.trae.ai/trae/api/v3/oauth/ExchangeToken`。请求带稳定 machine/device 与 P-256 SPKI PEM 公钥。随后在同区域固定 OAuth origin 调用 `GetUserInfo`，核对 UID、enterprise 和重新登录的目标账号。access token、refresh token 与 UID 缺一不落库；`oauthClientId` 与加密设备私钥保存到同一 Account。callback 的 host/userRegion 不选择出站目的地，授权码不做 host fallback 或自动重兑；新 PKCE flow 拒绝降级为 refresh-token 回调。

本地／SSH 本地转发可自动 GET `/authorize`，只接受对应 loopback Host。该请求仅暂存完成结果，账号仍由原管理员的 status/complete 请求持久化。远程浏览器在官网确认授权后若无法连接本机 `127.0.0.1`，将地址栏中的完整最终回调 URL 粘回当前控制台即可，不要求 SSH 转发。`POST /api/accounts/trae/login/complete` 需要 `flowId`、`callbackUrl`，可附 `providerType`；Web invoke 始终提交三者。不要粘贴最初的官网授权链接。自动回调页禁止缓存、禁止 referrer，并清除地址栏中的授权码；请求 trace 只记录路径，不记录 query。

Web 手动提交会暂停后续轮询并使旧轮询的 UI 更新失效，同时等待正在执行的轮询：若它已经完成自动回调的账号保存，直接使用该结果；否则再提交手动回调。提交失败恢复轮询，原有到期时间不延长；取消后等待中的提交不再发出网络请求。

Refresh 复用现有 managed-account singleflight、durable receipt、CAS 与 generation fencing。旋转 refresh token 必须先形成 receipt，再原子写回同一账号。只有明确的 invalid/expired grant 将账号标为 `needs_relogin`；network、408、429 与 5xx 是瞬时错误，不改变登录状态。新 token 对应 UID 改变时 fail closed。

旧账号没有 `oauthClientId` 时保留原通道 client，特别是 SOLO 的 `en1oxy7wnw8j9n`；新账号按记录的 IDE client 续期。只允许该通道原 client 或 IDE client，不接受任意 client ID。已有设备密钥的同设备重新登录复用原密钥；设备私钥从不进入公开账号视图、授权链接或 Debug 输出。CN SOLO/raw 保留既有无 proof 的 cloudide refresh 合同；仅 Intl 使用已审的 DeviceProof，不从 v3 公钥注册推断 CN refresh 支持同样字段。

## 3. 数据面合同

默认的 SOLO Agent 请求使用以下字段。

- `Authorization: Cloud-IDE-JWT {access_token}`、`X-Cloudide-Token`、`X-Ide-Token`；
- bound UID、machine/device id、`X-App-Id` 与冻结的 IDE/plugin/version 头；
- `function: "solo_work_lite"`、`stream: true`、请求模型写入 `config_name`；
- tool 的 `function.parameters` 编码为 JSON 字符串；assistant tool call 用 `function_call`；
- reasoning 映射为 `reasoning_effort_level`，仅显式 max 模式写 `is_max_mode: 1`。

Anthropic Messages 和 OpenAI Chat/Responses 输入先转为统一的 Chat 消息，再由独立 Trae driver 生成请求。上游始终流式，下游非流式由严格聚合器产生。Gemini 仅保留内部转换测试。额外 header 不能覆盖 token、UID、device、app/version 或 host 身份。

响应状态机识别 `metadata`、`output`、`token_usage`、`done`、`error`。具名 SSE 须收到唯一的 `done` 并正常读到 EOF。提前断流、解码错误、`error`、重复终态与终态后的业务数据都失败。观察到正文、推理或工具输出后，即使尚未向下游提交也不得重放。

业务码至少结构化区分：`1001` 认证、`1005` plan quota、`4008` Solo credits exhausted、`4001` 模型/版本无效、`4011` hard rate limit。只有 HTTP 401 或经 fixture 证实等价的 pre-commit `1001` 可消费一次同账号 refresh/replay 预算；其他业务码不是账号切换信号。

## 4. 目录、额度与缓存

SOLO 基础目录从固定 Agent origin 的 `/api/ide/v1/get_detail_param` 获取，按 App、Provider revision/runtime、Account、auth/token generation、device identity 与 CN site 精确作用域 single-flight 缓存。成功空结果是权威；仅 network/408/429/5xx 可读取完全相同 scope 的有界 stale；401/403、坏 JSON、未知成功结构或 generation drift fail closed。

额度只读调用固定 Billing origin 的 `/trae/api/v2/pay/ide_user_ent_usage`。输出仅保留计划名称、Solo entitlement、credits/usage、周期与到期等非敏感投影；不回传 token、UID、机器标识或原始响应，也不实现签到、积分领取或其他运营操作。

## 5. Registry 与代码落点

SOLO 基线包含一个 family/driver/空 option schema/conformance，以及 Claude、Codex 两个可调用的 managed-account profile；raw_chat 的独立注册项见第 7 节：

- family `family.trae_solo`，driver `special.trae_solo`；
- profiles `claude.trae_solo`、`codex.trae_solo`；
- endpoint policy 固定，model policy 支持 single/passthrough；
- stream/tools 为 true，images 为 false，maturity 为 Experimental；
- conformance 在离线合同完成前为 `live_pending`，之后最多升为 `fixture_verified`，没有真实 receipt 不得声明 live success。

实现分层：账号身份放在 `domain`，OAuth/refresh 放在 `clients/oauth`，缓存与 scope 放在独立 runtime 模块，三 Surface 转换和 strict terminal 放在 `proxy`；所有 Account/flow/receipt 写入由 `state.rs` 域方法封装。

## 6. 恢复与验收门禁

仅当尚未观察到语义输出且认证失败符合第 10 节条件时，才能恢复一次。同账号并发请求复用已轮换的凭据。重试前重新校验 Provider 版本、账号实例、身份与凭据代次、站点、设备和原始请求。第二次认证失败、额度或速率限制、网络错误和身份变化均终止请求。

离线验收覆盖：官网 callback 格式白名单、PKCE state 精确绑定/TTL/一次性/并发、手动与自动回调、固定 host 与恶意 `api_host`；refresh rotating token/receipt/CAS/身份冲突；三 Surface payload；tool/reasoning；严格 `done`；EOF/error/重复 terminal；同账号单次 401；全部 generation drift；目录空/stale/fail-closed；额度脱敏。

真实验收需一份 CN Solo 脱敏 receipt，覆盖登录、refresh 轮换、model detail、quota、三 Surface 流/非流、tools、reasoning、首次与二次 401、五类业务码、截断流，以及日志、API 和持久化文件不泄露凭据。


## 7. 2026-11-06 单账号增强合同

外部协议证据冻结为 trae2api-hub `5ed619f`（1.4.3），只用于一次性源码审计。构建、测试和运行时均不读取该仓库。下列能力经 Server 独立实现，真实上游仍待验收。

| 通道 | ProviderType / Driver 后缀 | 鉴权与目录 | 工具 / 图片 |
| --- | --- | --- | --- |
| CN SOLO | `trae_solo` | 原冻结协议身份；`get_detail_param` 实时目录 | 原生结构化工具。默认拒绝图片，第 10 节说明验收条件 |
| CN raw_chat | `trae_raw_chat` | `Cloud-IDE-JWT`，UA `Trae CN/3.4.3`，版本码 `20260212`；独立 `model_list` | 可选提示词模拟；保留 image_url |
| Intl raw_chat | `trae_raw_chat_intl` | Agent `https://core-normal.traeapi.us`；Bearer、UA `TraeClient/TTNet`、版本 `3.6.2` / `20260924`、country `us` | 可选提示词模拟；保留 image_url |

raw_chat 独立 family、driver 和 Claude/Codex profile，使用 `/api/ide/v1/llm_raw_chat`，模型写 `model_name`，生成参数写 `parameters`。CN / Intl 使用不同 ProviderType 与账号 ID 域隔离，既不能替换账号站点，也不能自动从 SOLO 回退 raw_chat。两条 raw 通道采用 passthrough 模型策略，客户端必须提交精确上游模型名；CN 仍必须在该账号的 raw 目录内，精确匹配且不接受 SOLO 的 auto/模糊别名。raw 健康测试也必须在请求或 Provider 中显式配置模型名，不继承 Claude/Codex 的全局默认测试模型。Intl 没有授权目录。诊断菜单只允许选择同一账号和 App 下已通过原生探测的模型，不能借用 CN 权限。

raw OAuth client id 为 `ono9krqynydwx5`。CN OAuth 固定 `https://api.trae.com.cn`，Intl OAuth 固定 `https://grow-normal.trae.ai`，浏览器分别固定 `www.trae.cn` / `www.trae.ai`。旧 Intl 导入账号可通过 raw 的 `devicePrivateKeyPem` 选择性提供 P-256 SEC1/PKCS8 PEM 设备私钥；配置后必须正确签名，否则拒绝，不降级重试。签名为 ECDSA-SHA256 DER/base64，覆盖 METHOD、固定 PATH、client id、refresh token、毫秒整数 timestamp、随机 nonce；设备信息取同一账号的持久化 profile。设备证明 key 的变动推进身份代次；私钥按敏感字段加密落盘，公开 Account 视图同时移除敏感键并清除反射到其他文本中的原值。同 UID/enterprise/machine/device 的重新登录保留已有私钥，换设备不继承。轮换 receipt 仍先于 GetUserInfo 身份闭合持久化，单次恢复只限同账号认证失败。浏览器登录现按第 2 节的官网合同统一使用 IDE PKCE；参考 Hub 未提供对应浏览器登录闭环证据，真实浏览器授权接受性仍待验收。

raw 工具模拟默认关闭。显式 `driverOptions.traeToolSimulationEnabled=true`（或 Provider meta 同名字段）才会注入工具提示，并解析跨分片 `<|FunctionCallBegin|>…<|FunctionCallEnd|>`。Registry 的 native tools 保持 false。完整工具历史包含所有 system/developer、call ID、参数和工具结果，不自动裁剪。缺尾标记、无效 JSON、非对象参数、未知/错误工具名、必需字段缺失、required 无调用、禁止并行却返回多个调用、异常 finish 都失败；这些检查不是完整 JSON Schema validator，也不保证模型会遵从工具提示。

SOLO 和 raw 共用以下语义：

- 支持 LF/CRLF/CR、多行 data、传输控制字段、碎片化 UTF-8；SOLO 接受受限的 `Processing_*` 排队通知和空工具身份占位，已确认的非空身份禁止变化。
- 历史工具结果按精确 call ID 回填 name；孤立结果、重复 ID、缺失回执或冲突名称拒绝。空结果保持为空。缺参数仅在明确空 properties 且无额外约束的零参 Schema 下补 `{}`。
- 工具调用成功终态统一为 `tool_calls`，严格等待唯一 done 后的 EOF 校验；拒绝 EOF 假成功和重复 finalize。raw 也接受显式 `data: [DONE]`，不把无终态 EOF 合成成功。
- `max_tokens` / `max_completion_tokens` / `max_output_tokens` 统一映射，冲突、非正数或超过目录上限拒绝；temperature、top_p、stop 有明确验证；n 只允许 1。三个生成入口在通用转换前验证源控制，保留显式别名并删除桥接推导的默认上限/思考档位。不支持的 reasoning 档位、max 模式与 seed（包括 0）拒绝。精确 thinking token budget 没有已审上游语义，Anthropic `thinking.budget_tokens`、`reasoning_budget_tokens` 明确拒绝，调用方应改用 effort/level。R6 起显式 `none` / disabled 会在生成前被拒绝。省略控制时使用上游默认值。
- 结构化输出没有经过审查的上游证据；显式 `json_object` / `json_schema` 请求返回参数错误。仅支持普通 text；不静默丢弃结构化约束。
- Anthropic 工具选择必须为 auto/any/none/tool。未知模式、缺名称、非法并行开关、冲突别名与不能保证的 VALIDATED 模式返回 400，不降为 auto。
- raw 图片保留 HTTP(S) URL 或合法 image MIME/base64 data URI，URL 不允许嵌入凭据，Server 不主动下载媒体。三个生成入口的消息图片与工具回执显式图片块均在转换前验证，base64 使用固定大小缓冲验证；SOLO 图片按第 10 节的验收、角色与大小约束处理。文件 ID 和非图片媒体明确拒绝。任意工具 JSON/字符串保持不透明，不递归当作媒体解释。
- Responses 在通用转换前恢复 `previous_response_id`，缓存保留完整输入消息、成功正文、工具调用及可重放推理摘要，当前 instructions 只作用于本次请求；按调用者/Share、Provider revision/runtime、账号实例和身份代次隔离。使用现有 10 分钟 TTL、2000 项/64 MiB、单项 8 MiB/200 items 上限。Share 需开启 previous-response cache；未知、过期、错作用域、被禁用的引用返回明确冲突。只在严格终态且下游协议转换成功后写缓存，不缓存中断/失败；合法 token 刷新保持同一已确认对话身份。
- 响应头、错误响应体和排队等待共用首段语义输出总期限，Transport 心跳不延长该期限。提交后每 15 秒发协议兼容心跳；心跳不推进上游 idle deadline。取消下游会释放上游响应、内存预算和在途 guard。缓存、解析、聚合、工具参数及协议转换纳入同一个 RequestMemoryBudget，耗尽返回稳定容量错误，不刷新重试。
- usage 检查非负整数和 details 范围，归一 prompt/completion/total、cached tokens、reasoning tokens，保留 cache creation 口径。额度、风控、模型错误均不消耗认证刷新预算。

管理入口同时覆盖 SOLO、CN raw_chat、Intl raw_chat，账号不能跨类型绑定；Web 功能开关说明工具模拟的性质。离线验收矩阵包括三通道 × Chat/Responses/Messages × 流/非流 × 连续两轮工具调用/回执，另验证源控制拒绝路径、工具回执图片、完整文本续接、账号删除重建隔离、国际目录不发网、慢响应头/错误体/组合排队期限、15 秒心跳与 idle、取消释放、失败不缓存、刷新设备签名与私钥加密脱敏。真实模型权限、图片理解、国际设备注册状态和真实 token 轮换仍须凭据与上游 receipt 验收，不能由 fixture 推导。

## 8. 实施与整体 review 验收（2026-11-06）

规划内的单账号增强已实施并完成整体 review。Review 修复了普通正文续接被工具专用缓存过滤、Gemini 路径与 stream query 解析、跨协议推理 usage 丢失、源参数/媒体在通用转换时被静默丢弃、错误响应体未受首段总期限约束、设备私钥未纳入加密/脱敏规则等问题；同时补齐新增 Registry 类型对应的契约测试清单。最终 Trae 发送上下文使用结构体显式传递，Clippy 无警告。

本地验证结果如下，数量为整个 Server 仓库套件的计数，不作为外部项目或真实上游的质量评分：

- `RUST_MIN_STACK=67108864 cargo test --offline`：库测试 **4195 通过、0 失败、3 忽略**；API 集成测试 **138 通过**，Cursor fixture 与 lease payload 集成测试各 **1 通过**；binary/doc test target 均通过。另对最终发送上下文重构执行 Trae 专项，**44 通过**。
- `cargo check --offline`、`cargo clippy --offline --all-targets -- -D warnings`、`cargo build --offline` 通过；`cargo fmt --check` 和逐个列举全部 `src/**/*.rs`（含 `include!` 源文件）的 rustfmt 检查通过。
- 全部 Node 审计测试 **2135 通过**，smoke 脚本测试 **13 通过**，Phase 0 writer 证据检查及其 **6 项测试通过**；生成资产、覆盖矩阵、文档索引、依赖方向、状态写入纪律、出站 HTTP 规则与 diff whitespace 检查通过。
- Web 全套 **56 文件 / 391 测试通过**；locale 更新后的相关 **79 测试复验通过**，typecheck、build、i18n 与 dist 体积/引用审计通过。
- 本地服务 smoke 通过 health、version、Web、setup/login、API token 轮换及登录、Provider/Share 创建；使用独立临时配置，结束后清理测试进程和配置。
- `RUN_TESTS=0 RUN_REAL=0 RUN_DEPLOYMENT_TESTS=0 scripts/release-readiness.sh` 已执行，**failures=0**，按脚本合同返回 `blocked`：其内部全套测试被显式跳过，且缺少真实 Router/Provider 输入与部署验收。本节单独记录的本地测试已通过；不将该离线检查描述为发布就绪。

没有执行真实 Trae 上游请求或部署；三通道真实接受性继续为 `live_pending`。

## 9. 官网 OAuth 失败修复与整体 review（2026-11-07）

直接根因是官网在查询登录状态前，对 `auth_callback_url` 执行 `^http://127\.0\.0\.1:(\d+)/authorize$` 白名单校验。原 Server 生成的 localhost、API 路径及预置 flow/capability query 均不符合要求，国内 SOLO 与 raw 入口因此在官网直接显示连接失败。官网仍有 legacy token 分支，缺少 PKCE 不能单独解释这个立即失败。官网脚本摘要、只读参考快照与采纳范围见 `docs/provider/protocol-evidence.md` 的 Trae 证据节。

本次按第 2 节修正三通道浏览器链接，并实现服务端 PKCE 授权码兑换、设备公钥注册、精确 state/回调地址/principal/ProviderType/TTL 绑定和远程手动粘贴。旧授权链接不可复用；需部署新版本后从控制台重新发起登录。现有账号保持原签发 client 兼容；国内续期不增加缺少证据的 Intl proof 字段。

整体 review 已修复以下问题，并加入负例回归：

- 同源 307 也会造成单次授权码被 HTTP client 重发；登录专用 client 继承统一出站配置并禁止重定向，无回退或自动重兑。
- 上游兑换错误可能反射 code/verifier；对外仅保留安全的固定诊断，不返回上游正文。
- state/scope 不能通过裁剪空白变成有效值，重复参数（含空值与别名）和 legacy token 混入一律拒绝；HTTP 默认 80 端口的浏览器规范化单独处理。
- 兑换期间取消或过期时，返回结果不得落库；自动回调也不能绕过原管理员持久化步骤。
- 手动回调与旧轮询竞争可能产生“已保存但界面失败”，或重复提交已被自动回调消费的 flow；Web 现在协调两条完成路径，并保留失败重试和取消屏障。新增 4 项 Web 回归覆盖旧轮询失败、手动失败恢复、自动完成与取消中的等待提交。

本轮最终本地验收基于 `5410aa69bce22ababf6cf4fe2093f836b2c5d3a5` 叠加本次 OAuth 修复，保留已有 Responses custom 工具提交；下述计数不沿用第 8 节的旧结果：

- `RUST_MIN_STACK=67108864 cargo test --offline`：库测试 **4211 通过、0 失败、3 忽略**；API 集成测试 **138 通过**，其他两个集成目标各 **1 通过**，合计 **4351 通过**。最终全量中包含 **56 项 Trae 测试**；binary/doc test target 均通过。
- `cargo clippy --offline --all-targets -- -D warnings`、`cargo check --offline`、`cargo build --offline`、`cargo fmt --check` 与包含全部独立 include 源文件的 rustfmt 检查通过。
- 最终源码上的 `node --test scripts/audit/*.test.mjs` **2135 通过**；smoke 脚本单测 **13 通过**，Phase 0 合同及其 **6 项单测通过**。Provider 覆盖、UI 矩阵、运行时合同、生成资产、文档索引、i18n、状态写入纪律、出站 HTTP 策略、依赖方向与 diff whitespace 检查通过。
- Web 全套 **56 文件 / 395 测试通过**，typecheck 与最终 build 通过；dist 体积与资源引用检查通过。组件测试包含上文的 4 项并发回归，不声称执行了真实浏览器授权。
- 最终二进制的 `scripts/smoke/smoke-local.sh` 通过 health、version、Web（200）、setup/login、API token 轮换与登录、Provider/Share 创建；使用动态 loopback 端口与独立临时配置，脚本完成后清理进程和配置。
- 离线 `RUN_TESTS=0 RUN_REAL=0 RUN_DEPLOYMENT_TESTS=0 scripts/release-readiness.sh` 为 **failures=0、decision=blocked / blocked_inputs**；内部测试显式跳过，缺真实环境输入及部署验收，不代表发布就绪。上列本地套件已独立执行。

最终 `src/tests/assets/web-src/src/web-dist` 与 Cargo/build 输入共 839 文件的路径及内容 SHA-256 快照在验证期间保持一致，摘要为 `c81544cd2eeafc5d3e67b677e078871dd6f974c25bbd8e9d1c8340d5c039c6dc`。整体 review 未发现本次范围内尚未修复的本地阻断项。

真实账号的官网授权、设备注册与 token 续期仍为 `live_pending`；本地 mock/HTTP 回环和静态官网合同不等同线上闭环。上述验收完成时尚未提交、推送或部署。


## R5 TR-01 三通道证据复核（2026-11-10）

`assets/contract/r5-trae.json` 冻结 Hub `5ed619f314f75e3016392370d1b766467a5e92c1` 的三份 committed source、九个 Profile 和十组既有本仓回归。SOLO、CN raw、Intl raw 保持独立账号、端点、设备与代次。已有四入口实时流式/非流式、两轮工具、reasoning/cache usage、raw 图片与 SOLO 明确拒绝、严格 done+EOF 及取消/预算合同，不向参考缓冲输出或 EOF 补 stop 退化。

官网 callback/PKCE、一次性 state、固定兑换端点、签发 client 与设备 key 归属已经实现并有负例；本轮没有重做登录或放宽 legacy token 路径。raw 文本工具仍默认关闭的显式 opt-in，Intl 不借 CN 目录或权限。此次未确认新生产 wire 缺口；统一计时归 CORE-01 独立切片。三 rail 的真实注册/登录/刷新/权限/模型与多轮接受性仍分别 live_pending，验证范围见增强文档 §22.15。


R5 公共切片：三rail在各自实际发送、headers与既有解码器产出的canonical Chat事件处观察统一计时，queue/progress不能成为首语义，恢复只观察已有同绑定分支。catalog为共享不可变payload，父预算跟随最后快照；本类最多128条/32MiB缓存、64个活动distinct catalog-flight，8分钟fresh/24小时stale保留。超本类可选缓存上限的当前结果可继续使用且仍接父预算，但不发布入cache；父预算/flight拒绝单独为503，不触发鉴权恢复或needsRelogin。见 `assets/contract/r5-shared-core.json`，没有新增真实接受性或性能成绩。


## R6：显式关闭语义、出站参数诊断与条件能力（2026-11-27）

`assets/contract/r6-trae.json` 冻结首选 Hub `f7b75787680c7aded6b277aee05ddfc7fbac4ba8` 的四份提交态源码及测试摘要。参考行式 SOLO 字节来自 mock，不是独立厂商录制；正式 forwarder 重放得到明确失败，单次生成且不换 function。缺同端点/function/客户端的独立样本前，不启用新 decoder 方言。模型组关系和 SOLO 内联图片同样保留证据门禁；既有 `solo_work_lite`、精确目录与 SOLO images=false 不变。

三条 rail 的显式关闭（`none`/`off`、false、Claude disabled）现在在生成前返回 unsupported control，避免将“省略字段”冒充上游关闭。调用方若接受上游默认，可省略该控制；省略不保证关闭。开启/档位保持既有映射，坏类型、冲突和不可用档位零生成；raw 图片与显式工具政策保持。

复用既有 `requested_reasoning_effort` / `effective_reasoning_effort`：请求值来自归一化控制，实际值取最终 prepared payload 的顶层 SOLO 或 raw parameters 字段；同身份 401 恢复保持一致。它们描述准备结果，不证明已发包或上游执行；未观察到档位保持空，不补成 disabled/default。只记录有限枚举，不泄露未知字符串或正文，不改变 Router/Web 契约。

正式路径旧实现两个反例 0/2；最终 Trae 69/69（含六项新回归），严格 all-target Clippy、cargo fmt 及所有 src/include rustfmt 通过。四入口×流/非流×三通道覆盖关闭/缺省/开启/冲突/坏类型和同身份恢复；既有终态、取消、资源 owner 与多轮工具回归一起执行。完整主仓集成和 Node 全套审计留最终公共阶段，不沿用历史数量冒充当前全套。所有真实 operation 继续 live_pending；无 UI 自动化、部署测试、真实账号操作、提交或推送。

## R7：CN 目录的 prepared lease（2026-11-27）

CN SOLO/model-detail 与 CN raw/model-list 的 prepared catalog 持有独立 epoch。目录变更、成功空集或明确失效撤销旧 epoch；A→B→A 不复活旧 prepared。相同目录重新发现共享 data/epoch，每份 snapshot 保留自己的发现时间和 TTL。fresh 为 8 分钟，既有 transient fallback 的 stale 最多按原发现时间保留 24 小时。目录解析失败撤销该 scope，不能借旧 stale 继续授权。

可选 payload 仍限 128 项 / 32 MiB、发现 flight 64；另有最多 256 个撤权 scope。弱 payload 比较不保留第二份完整目录，缓存淘汰或超上限不缓存时，活跃 prepared 仍保留撤权通道。payload 与 epoch 的父预算计费跟随各自实际 owner；稀疏索引按访问懒清，取消后释放。这里是保守逻辑计费，不是 RSS。

CN 发送前及实际 `mark_sent` 前复核 lease。已发请求继续遵守既有身份、终态、取消与 usage 规则。Intl 没有认证目录，使用单独计费的语法快照和明确模型，不参与 CN epoch，也不继承 CN 权限。固定 Provider/账号/rail/设备及同账号恢复保持原合同。

旧正式路径反例 2 通过 / 4 失败；最终新专项 12/12、Trae 回归 81/81（重叠），严格 all-target Clippy、fmt/include、Phase0 六项和后端审计 2216 项通过。green1 的两个资源 fixture 缺 `display_config`，被目录解析器过滤，排除为产品失败；补全后重新构建验证。输入/二进制/日志摘要和准确 scope 见 `assets/contract/r7-trae.json` 与增强计划 §26.5。R6 的新 SOLO 方言、function 组和受限图片仍按原证据门禁保留；没有 UI 自动化、部署或真实账号操作。

## 10. 单账号反代增强与验收（2026-12-12）

三个公开入口是 Chat Completions、Responses 和 Anthropic Messages。三种 ProviderType 继续各自绑定一个同类型账号。没有启用新的 Gemini 入口。下面的约定取代早期章节中有关工具增量、错误重试、SOLO 图片和模型分组的旧描述。

### 请求、恢复和输出

| 情况 | 当前行为 |
| --- | --- |
| HTTP 401 或业务 1001 | 没有优先级更高的拒绝且尚无语义输出时，最多恢复一次。目录和推理共用次数。仅重发同一账号实例、身份代次、模型、function、参数和流格式的请求。并发拒绝复用已轮换的凭据。 |
| 4001、4023 | 返回 400。 |
| 1005、4008、4011 | 返回 429。 |
| 4015、4019 | 返回 403。 |
| 3003 或未识别的业务错误 | 返回 502。 |
| 裸 408、429、5xx | 保留暂时性分类。普通目录可以在原有效期限制内使用旧快照。带扩展能力的目录禁用旧快照兜底。 |
| 已输出内容后失败 | 终止该请求。Responses 的失败事件沿用已发出的 ID、模型和连续序号，失败结果不写入续接缓存。非流式聚合也不会在看到语义输出后重新生成。 |

错误仅检查协议封装里的有限层级。业务拒绝优先于外层 HTTP 状态，禁止据此重放、要求重新登录或沿用旧目录。客户端只收到有限的状态与错误码，不回显上游错误正文。凭据交换仍先持久化轮换结果，再核实用户身份。额度查询按相同的拒绝分类与代次检查恢复。

三条线路收到显式 `finish_reason` 时，仅按 `stop`、`length`、`tool_calls` 处理普通停止、截断和工具结束。中止或未知原因直接失败，保留已经校验的用量，不发布成功续接，也不重发。缺省结束原因仍按对应线路的终态和 EOF 规则判断。

正文和推理仍按增量发出。SOLO 原生调用和显式开启的 raw 工具模拟都按索引聚合并校验 ID、参数对象、工具选择、数量和终止原因。只有唯一终态与 EOF 均通过后才公开完整工具调用，单个合并后的工具帧最多 2 MiB。若上游给出冲突的结束原因，或 raw 直接发出原生工具对象或非空数组，请求失败。调用方仍需验证参数和执行权限。Responses 的历史恢复使用请求对应的工具映射，保留 namespace 与 custom 类型。账号显示名和邮箱变化不会切断同一稳定身份的续接。

Chat 的流式用量仅在请求指定 `stream_options.include_usage=true` 且观察到用量时返回，位于结束原因和 `[DONE]` 之间，`choices=[]`。内部计量不依赖该开关。Responses 在没有用量时返回 `usage: null`。支持输出事件、终态事件及终态前的独立用量更新，缓存和推理明细按累计值合并。终态之后的业务数据、负数、非整数或超过父项的细分计数均失败。

模型目录声明 `light`、`extra_high` 时，外部 `low`、`xhigh` 映射回对应原生枚举。目录显式关闭思考，或所列可选档位不包含请求值时拒绝请求。目录未给出档位列表时沿用该通道原有的兼容规则。客户端省略控制时不发送档位。Intl 没有已审查的授权目录，继续要求精确上游模型名。

### SOLO 验收记录与能力边界

默认仅使用 `solo_work_lite` 和具名 SSE。扩展能力需要受信任的部署管理员提供本机探针产生的记录。记录的信任边界是进程配置，摘要用于核对内容和版本，没有厂商签名。请勿接受调用方、Provider 表单或目录返回的记录。进程环境变量 `TOKENSWITCH_TRAE_SOLO_RECEIPTS` 是 JSON 数组，默认空，最多 128 条、64 KiB。每条记录绑定账号 ID、稳定身份、身份代次、端点、客户端版本、模型、function 和目录行摘要，有效期 24 小时。重复、过期、目录变更或身份不符的记录不能授权扩展能力。目录与在途请求另受实例、凭据代次和 R7 撤权检查保护。

- 每条记录可独立附加 `omitConfigNamePairSha256` 和 `stableSessionPairSha256`。前者仅适用于 `solo_agent_remote`，要求同一模型与目录行仅改变 `config_name` 有无的配对结果。后者要求两轮同会话与跨用户对照结果。值为管理员保存的脱敏配对记录的 64 位十六进制 SHA-256 摘要。现有自动探针不产生这两项证明。缺少对应证明时保留 `config_name`，也不发送派生会话 ID。
- 启用稳定会话后，以当前运行作用域、模型、函数、Share、用户和调用方会话共同派生标识。任一必要字段缺失时省略该标识。两种 raw_chat 的工具历史也要求显式开启工具模拟，单纯的用户图片无需开启。
- 有 agent 记录时才查询同账号 `GET /api/remote/v1/models?functions=solo_agent_remote`。仅接纳当前目录中匹配记录的可用模型。已有 work 模型优先，不按静态名单路由，推理端点仍是 `llm_utils_chat`。数据面拒绝时不试其他分组。
- 行式 SOLO 按单个 `data:` 行解码，允许按任意字节分片，必须恰好收到一个 `[DONE]` 并正常读到 EOF。未验证时保留具名 SSE，两个解码器不会在生产请求中互相重试。
- 仅通过视觉挑战且无目录否决的模型允许用户消息携带内嵌 PNG、JPEG、WebP 或 GIF。最多 8 张，单张解码上限 5 MiB，合计 10 MiB。校验 Base64、文件签名、角色与转换前后的顺序，仍受请求体和内存预算约束。禁止远程图片、工具回执图片及其他角色图片。raw 的既有图片策略独立。Registry 保守默认值保持关闭，模型列表通过 `channelAcceptsImages`、`images`、`inlineUserImagesOnly` 展示实际范围。

### 在线验收方法

真实上游仍为 `live_pending`。以下两项只在操作者显式提供测试输入时运行，会消耗模型额度。常规测试不读取现有账号文件。

1. 国内 SOLO 探针使用 `TOKENSWITCH_TRAE_PROBE_REAL=1`、`TOKENSWITCH_TRAE_PROBE_MODEL` 和仅供测试进程使用的 `TOKENSWITCH_TRAE_PROBE_ACCOUNT`。账号 JSON 需包含 `providerType=trae_solo`、`id`、`authIdentityGeneration`、`accessToken` 和 `profile`。其中 `profile` 须包含 `uid`、`machineId`、`deviceId` 和该账号已有的 `enterpriseId`（如有）。通过受控环境注入，避免把凭据写进命令历史。可设置 `TOKENSWITCH_TRAE_PROBE_IMAGES=1` 验证随机色块顺序。执行 `cargo test --locked --lib trae_live_solo_evidence_probe -- --ignored --nocapture`。探针使用固定端点、禁重定向和一次生成，对同一份响应离线检查两种格式，只有唯一解码结果通过随机挑战才输出记录。仅将脱敏记录数组交给服务进程。每个账号与模型只保留一条有效记录。更新进程环境并重启服务后生效，清空该变量并重启即可恢复默认能力。文本探针不会启用图片。
2. 独立的客户端验收需要三条专用 Share，启用 Responses 缓存及两条 raw 通道的工具模拟。设置 `RUN_REAL=1` 和 `TOKENSWITCH_TRAE_ACCEPTANCE`，后者为以三个 ProviderType 为键的 JSON 对象。每个值提供 `baseUrl`、`token`、`model`，地址为不含 `/v1` 的 HTTPS 或本机回环 Share 前缀。执行 `node scripts/smoke/trae-real.mjs`。18 个组合各做两轮模拟工具回执和一次最终回答，全部完成共 54 次请求。只回传随机测试值，不执行模型产生的命令。缺少开关或输入时以 2 退出。成功仅说明指定 Share 的客户端合同通过，账号绑定、真实续期、上游首段时延和发布验收另行核实。

### 本轮离线回归与整体复核

在 Server 工作树的隔离快照上运行 Trae 专项，101 项通过，真实账号探针 1 项按设计跳过。可使用 `RUST_MIN_STACK=67108864 cargo test --locked --lib -- trae` 和 `node --test scripts/smoke/trae-real.test.mjs` 复验。后者用模拟响应检查全部 54 次请求、失败时停止和错误响应取消。

- 旧实现的两个反例分别是业务拒绝被 HTTP 401 掩盖、工具标识在完整终态前发出。修复后两项均通过。另覆盖显式结束原因冲突及 raw 意外收到原生工具对象或数组。
- 同账号的并发拒绝、账号删除重建、目录失效、响应中途失败均有回归。对于命名空间内的自定义工具，Responses 流式与非流式测试均核对了显式历史和缓存续接生成的上游消息。
- 合成验收记录仅注入隔离的测试进程。三个公开入口各以流式和非流式请求经过本地 HTTP 上游，检查模型分组、内嵌图片及行式解码。真实服务的默认设置保持不变。
