# API Key Coding Plans 与 Ollama Cloud

本文定义 tokenswitch-client 的 Provider-owned Coding Plan API Key 和 Ollama Cloud 边界。静态 Key 属于一个 Provider Bundle 的 credential generation，不创建可被推理选择的 Account；Server 不实现账号池、轮询、权重、quota/cooldown/concurrency 选号或跨 Provider、Account、region、Surface、credential rail fallback。

## 通用 Chat 上游

自定义 HTTP 和通用 API Key 使用 Chat 格式时，Claude 和 Gemini 的工具结果按原顺序紧跟工具调用，补充文字和图片随后发送。仅有工具调用的助手消息使用 `content: null`，失败结果保留失败提示，历史思考只回传无签名文本。会话信息和 Gemini 配置从原请求提取，Chat 请求省略这些 `metadata` 和独立的 Claude 计费标记。推理强度使用 `reasoning_effort`，主机为 `openrouter.ai` 时沿用 `reasoning` 对象。显式关闭思考时，Chat 和 Responses 均不补默认档位。

流式请求主动[索取用量](../architecture/usage-accounting.md)。上游在回答前以 HTTP 400 或 422 点名拒绝本次发送的 `stream_options`、`include_usage`、`reasoning_effort` 或 `cache_control` 时，服务在原重试预算内省略对应字段，最多重试两次。进程按服务、上游地址、模型和字段记忆 30 分钟。仅拒绝 `include_usage` 时保留其他流选项。未点名的错误直接返回。专用产品沿用各自的协议。

## 通用上游的图片输入

自定义 HTTP 和通用 API Key 使用 Chat、Messages 或 Responses 格式时，上游在回答前[明确表示模型不收图片](protocol-evidence.md#2027-01-02--不收图片的通用上游)，服务会把消息和工具结果中的图片换成一句英文说明，再发送同一请求。说明会提示模型请用户改用能看图的模型。工具调用配对和 `cache_control` 不变，工具参数与结构定义中的同名内容不受影响。

- 结果按服务、上游地址和模型记忆 30 分钟，期间直接发送替换后的正文。更换模型或地址后重新判断。与上节的字段重试共用预算，合计最多 3 次请求。整次调用只记一条用量。
- 服务配置的 `models` 或 `modelCatalog` 明确声明该模型只收文字时，首次请求就使用说明。空列表和价格字段不算声明，也不按模型名推断。
- 流式回答开始后不重试。市场调用不在服务内重试，但会记住结果供后续请求使用。Ollama、Bedrock、原生 Gemini 和专用产品沿用各自的图片规则。

## Messages 上游的新写法

通用服务或 Kimi Code 使用 Messages 格式时，上游在回答前[点名拒绝](protocol-evidence.md#messages-上游不认的新写法) `tool_reference`、`defer_loading` 或 `messages` 里的 `role: "system"`，服务会换成旧写法再发送同一请求。记忆时间、请求次数上限和用量记录与图片改写相同，`count_tokens` 同样适用。

## 输出上限

通用服务在错误里写明输出上限时，服务把请求里的输出参数降到该数字再发送同一请求。[适用的写法](protocol-evidence.md#2027-01-02--输出上限)包括点名上限、要求改用 `max_completion_tokens`，以及消息放得下但加上输出超过总窗口。前两种按上游给的结果记忆。总窗口只记窗口大小和提示长度的折算比例，之后每次按当次请求的长度计算，新对话不受之前长对话影响。记忆时间、请求次数上限和用量记录与图片改写相同。

## Claude Messages 功能声明

Claude API Key、自定义 Claude 格式及兼容服务使用 `http.anthropic_messages` 驱动时，来自 Claude Messages 和 `count_tokens` 的请求沿用调用方有效的 `anthropic-version`，缺失或无效时用 `2023-06-01`。站长配置的同名请求头优先。服务不复制调用方的工作区、客户端身份或 SDK 头。

- 按顺序合并多行 `anthropic-beta`，保留新声明，去掉空项、完全重复项和调用方登录标记 `oauth-*`。无效字符或超过 8 KiB 时舍弃整头。思考优化器产生的 `anthropic_beta` 从请求体移到头中。`count_tokens` 追加一次 `token-counting-2024-11-01`。
- 上游在回答前返回 HTTP 400，且错误消息仅为 `invalid beta flag`（忽略大小写）时，在现有重试预算内去掉自动生成的头重试一次。进程内按服务及配置版本记忆 30 分钟，最多 512 项。站长配置的头不参与降级。点名的拒绝交给客户端处理，保留错误正文与重试响应头。
- 功能声明不授予网页搜索等工具权限。工具仍按请求体和分享授权检查。OAuth、Bedrock、跨协议转换、健康检查和模型测试沿用各自的处理方式。

## 机器可读真值与漂移门禁

- 运行时真值仍是 `assets/contract/provider-registry.json` 中的 typed `codingPlan` Profile。
- `assets/contract/coding-plan-source-baseline.json` 固定本轮 OmniRoute 与 9router 的 commit 和逐文件 SHA-256，只收录用于 origin、route、catalog、quota 或 Ollama 合同的证据文件；它不读取桌面项目或 preset 仓库。
- `assets/contract/coding-plan-registry-manifest.json` 由 `scripts/audit/audit-coding-plan-registry.mjs` 生成。它逐 region × Surface 输出 fixed origin、protocol、credential slot/auth、routes、模型 capability、quota provenance、stream terminal、error policy、maturity、`fixture_verified` 与 `live_pending`。
- `node scripts/audit/audit-coding-plan-registry.mjs --check` 校验当前 Registry 与 manifest 等价；加 `--check-sources` 时还读取本地外部仓库，复核 commit 和每个 evidence file hash。外部目录缺失不影响普通离线门禁，但不能宣称完成了本轮 source drift review。
- 新条目只有在 fixed HTTPS origin、Provider-owned credential、精确 route、reviewed catalog、quota 的 supported/unavailable 语义、严格 stream terminal 与无 post-commit retry 全部可建模时，才能进入 typed Registry。通用 OpenAI-compatible upstream 不能自动升级成某个套餐。

当前 manifest 固定 10 个 Family、20 个 Profile、5 个区域标签，并要求每个 Family 恰有 Claude 与 Codex 两个 Surface：

| Family | 区域 | Claude | Codex | quota |
| --- | --- | --- | --- | --- |
| Kimi API Key | Global | Anthropic Messages | OpenAI Chat bridge | Kimi plan API |
| Zhipu GLM | China | Anthropic Messages | OpenAI Chat | Zhipu plan API |
| Zhipu GLM | Global | Anthropic Messages | OpenAI Chat | Zhipu plan API |
| Alibaba Coding Plan | China | Anthropic Messages | OpenAI Chat | unavailable |
| Alibaba Coding Plan | Global/Singapore | Anthropic Messages | OpenAI Chat | unavailable |
| MiniMax | China | Anthropic Messages | OpenAI Responses | MiniMax plan API |
| MiniMax | Global | Anthropic Messages | OpenAI Responses | MiniMax plan API |
| Volcengine Coding Plan | China/Beijing | Anthropic Messages | OpenAI Responses | Volcengine plan API |
| Xiaomi MiMo Token Plan | China | Anthropic Messages | OpenAI Responses | 个人版 Token Plan 积分 |
| Xiaomi MiMo Token Plan | Singapore | Anthropic Messages | OpenAI Responses | unavailable |

同名模型不能跨 Family、region 或 Surface 外推。manifest 只从每个 Profile 明示的模型读取 context window 与 text/image modality；没有独立字段时 tools 固定为 `not_inferred_without_explicit_model_evidence`。例如 GLM-5.3 只在有 OpenAI Coding rail evidence 的 Zhipu Codex Profiles 发布，不自动进入 Claude 或 Qoder rail。

## 模型目录来源

| 套餐 | 目录决策 |
| --- | --- |
| Kimi API Key | Claude、Codex 两个 Profile 在各自认证方式下读取固定的 `https://api.kimi.com/coding/v1/models`。只使用当前应用及凭据的响应，不复用 OAuth 账号。 |
| 智谱国内与国际 | Coding 推理路径和 Anthropic 路径没有经过独立核实的套餐模型列表，保留各站点各协议的内置范围。 |
| 百炼国内与国际、火山、小米中国与新加坡 | 专属生成主机或路径不足以证明相邻的 models 接口列出了当前套餐的权益。保留区域内置目录。 |
| MiniMax 国内与国际 | 通用平台文档的 models 清单缺少套餐边界。两种协议分别沿用内置目录。 |

Kimi 目录缓存按应用、绑定、凭据和运行指纹隔离，复用 60 秒，强制刷新合并窗口 2 秒。成功空目录、禁用项、拒绝访问、限流、异常结构或未读完的分页均不会回填内置项。仅同一目录接口首次请求返回 404、405 或 501 时可用 Registry 兼容范围。推理在最终固定端点校验后使用同一目录。内置来源显示 `registry_coding_plan` 和合同资料采集日期。真实套餐权限仍待独立验收。

AWS Bedrock 两种已保存凭据均可读取绑定区域的 `ListFoundationModels`。只列出活跃且支持文本输入和输出的基础模型。来源 `bedrock_region` 表示区域可见。账号授权、Converse 兼容性以及是否需要 inference profile 仍须单独确认，区域清单不写入公开调用策略。

## 套餐密钥指引

添加供应商时，页面说明每个套餐收哪种密钥并链接到签发位置。文案和前缀提醒只依据下列官方说明（2026-12-30 核对），提醒不拦截保存，也不参与后端校验。

| 套餐 | 官方说明 | 页面提醒 |
| --- | --- | --- |
| Kimi Code | [与开放平台的密钥不通用](https://platform.kimi.com/docs/guide/faq)，在 [Kimi Code 控制台](https://www.kimi.com/code/docs/)创建 | 只写说明 |
| 智谱、Z.ai | [标准密钥不消耗套餐额度，仍可能按量计费](https://docs.bigmodel.cn/cn/coding-plan/notice/api-key-management)。[国际站规则相同](https://docs.z.ai/devpack/notice/api-key-management)。2026-10-16 前创建的旧密钥可继续使用 | 只写说明 |
| 百炼 | [套餐密钥以 `sk-sp-` 开头，与通用密钥不互通](https://help.aliyun.com/zh/model-studio/coding-plan)。[国际站文档](https://www.alibabacloud.com/help/en/model-studio/coding-plan) | `sk-` 开头但不是 `sk-sp-` 时提醒 |
| MiniMax | [订阅密钥与按量密钥相互独立](https://platform.minimax.cn/docs/token-plan/faq)，前缀分别为 `sk-cp-` 和 `sk-api-`（[国际站文档](https://platform.minimax.io/docs/m-plan/faq)） | `sk-api-` 开头时提醒 |
| 小米 MiMo | [专属密钥以 `tp-` 或 `ttp-` 开头，与 `sk-` 按量密钥不可混用](https://mimo.mi.com/docs/zh-CN/tokenplan/Token%20Plan/quick-access) | `sk-` 开头时提醒 |
| 火山方舟 | 公开文档没有写明两种密钥是否互通 | 只写需先订阅套餐 |

火山的 AK/SK 只给用量查询签名，转发请求不使用，因此选填。两个要一起填写或都留空，已保存的可以一起清除。页面提醒用只读子用户的密钥，依据[官方建议](https://docs.volcengine.com/docs/6257/1400244)：主账号密钥拥有账号全部权限，强烈建议不使用。官方文档没有写明 `GetCodingPlanUsage` 需要哪条权限，页面不写具体策略名。

## 凭据、quota 与错误边界

- inference 和 quota credential slot 都是 `/settingsConfig/...` 下的 Provider-owned secret；Provider API 对外只暴露 presence/generation，不创建推理 Account 行。
- fixed origin 和 path 在 RuntimePlan 编译及最终出站前各校验一次；URL 不能携带 userinfo、query、fragment 或跨 origin path。
- supported quota adapter 只能访问合同内固定 HTTPS endpoint，并逐项声明 credential role。quota 缓存包含 Provider credential source 与 generation；只允许相同 scope 的 transient failure 使用有界 stale。
- 读不到用量时，额度结果带可空的 `reasonCode`，界面按它显示四种语言的原因，`reason` 只作详情。缺少选填的用量密钥、套餐不提供查询接口都不算故障，用灰字说明，不显示刷新。火山返回 `AccessDenied`（含 HTTP 403）表示密钥有效但没有权限，与密钥被拒绝分开。
- 没有稳定官方/plan quota endpoint 时，adapter 必须是 `unavailable`、endpoint 为空、credential slots 为空。Server 不读取 console Cookie、网页 session、HTML、余额 API 或另一个 plan 的 credential，也不以零值冒充已用尽/无限。
- Claude stream 必须以 `message_stop` 终止；OpenAI Chat 以 `[DONE]`，Responses 以 `response.completed`。terminal 前错误为 fatal，terminal 后数据失败关闭；typed Coding Plan 当前不在 401 或提交后重放，绝不通过另一个 Key、region、Surface 或 Provider 恢复。
- pricing/source/capturedAt 是协议与套餐证据时间，不是 live success。所有 20 个 Profile 当前仍为 `experimental`、`fixture_verified` / `live_pending`。

### 额度归属与周期

仅将同一份已校验用量中的唯一可信周窗交给 Share 周期判断。业务失败不能更新成功时间。缓存内任一窗口到期即请求刷新，短时故障只展示仍有效的旧分项，旧数据不能延长账号周期。刷新先核对凭据代次，再过滤在途期间已结束的窗口。旧回执不能覆盖更新观测。

- Kimi Coding Key 的额度接口返回 HTTP 403 且结构化错误为 `permission_denied` 时表示无额度读取权限。推理权限独立判定。401 保持认证错误。现代七日窗沿用[Kimi 的读数与时刻规则](kimi-code.md#额度与-share-周期)。
- 火山北京站 `/api/coding` 的两个绑定只签名请求 `GetCodingPlanUsage`，使用独立的 AK/SK。外层和 `Result` 均不能含明确失败信号。若声明了动作，必须与请求相同。若提供 `Result.Status`，只接受 `ok` 或 `success`，忽略大小写。`ResetTimestamp` 只接受合同中的 Unix 秒数，毫秒值不写入展示或周期。`GetAFPUsage` 属于另一产品。已有额度缓存仅在进程内，重启后重新读取，历史消费记录保持原值。
- 智谱国内、国际站分别展示 `credits` 与 `tokens`。数字与合法数字字符串采用同一校验。`unit=3` 读取小时数，只有 `number=5` 标为五小时。周窗必须有明确的周单位或七天声明。多条周窗不产生共享周重置，旧回执缺少单位时只显示原值和来源。重复窗口的数值冲突会使本次刷新失败。Share 只展示当前绑定新鲜的 GLM 窗口，沿用管理端的资源、比例和重置时间。不会上传原始套餐字段，也不会将这些窗口写成账号级调度信号。过期、重置或换钥后撤回对应读数，构造 Share 描述不会触发上游请求。
- MiniMax 两站只使用唯一的 `general` 通用桶。仅返回模型分项时显示原因及未知状态。通用桶和分项没有已核实的可加关系。周状态 1 可建立周期。状态 2 且剩余为零时显示耗尽，不能据此自动重置。状态 3 或状态 2 与正剩余冲突时省略周窗。`/coding_plan/remains` 中的 `usage_count` 表示剩余次数。周状态别名矛盾、剩余量别名矛盾，或计数与百分比在舍入后仍不一致时，省略周窗，保留独立的五小时窗。仅有时刻矛盾时仍展示用量。
- [MiMo 国内个人版协议](https://mimo.mi.com/docs/zh-CN/api/asset/credits-get)使用 `GET https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan`，仅允许该绑定自身的 `tp-` 专属 Key 通过 Bearer 发送。`total_credits` 已含补偿。已用量可以由总量和剩余量推导，两者并存时剩余量须等于 `max(0, 总量 - 已用量)`。比例上限为 100%，保留原始整数。无时区时间按 UTC，当前时刻须位于 `[start_at, end_at)`，跨期后连旧缓存也不再展示。周期按回执确定，不推断月付或周重置。新加坡及百炼两站额外额度请求为零。
- Bedrock Converse 的 `cacheDetails` 仅在全部 TTL 都是 `5m` 或 `1h`、计数合法且合计等于 `cacheWriteInputTokens` 时进入缓存成本明细。缺失、未知或冲突时只保留已观察的总数。

## Ollama Cloud

Claude 和 Codex 可使用 **Ollama API Key** 或实验性的 **Ollama Subscription**。一个 Bundle 的两个 Surface 共享凭据与账号绑定。Claude Messages、Codex Responses 和 Chat 都经 Ollama Cloud 的 `/v1/chat/completions` 转发。

- API Key 通过 Bearer 认证。订阅设备授权要求 S2 加密存储。在 Provider 页面创建并保存 Ollama Subscription，点击「绑定 Ollama 设备」和「打开 Ollama 授权页」，完成官网绑定，再回到卡片点击「验证登录」。Server 核对 `POST /api/me` 的账号 UUID 后启用模型发现和推理。设备私钥保存在 Bundle 的凭据槽，每次请求对方法及最终 URI 签名。
- 从卡片撤销授权会向 Ollama 注销该设备。再次授权时沿用同一 Bundle 已确认的账号。账号检查发现设备已在官网退出，或返回了其他账号时，转为等待授权。
- 管理端先向固定的 `https://ollama.com` 发送空请求体的 `POST /api/me`，复核当前绑定和授权后并发查询 `GET /api/usage?range=7d&group_by=model` 与 `GET /api/balance`。各请求超时 15 秒，响应大小上限为 512 KiB。七日历史要求七个完整 UTC 日及当天的部分桶连续覆盖返回区间，零请求日也需保留。完整的请求数和 token 计数应与分桶之和一致，缺失的可选计数保持未知。历史校验失败不会刷新旧快照，也不影响独立的余额响应。余额接口分别提供套餐内和购买余额，旧套餐返回会话与周窗口及重置时间。
- 同一进程内，两个 GET 接口各按已核实的账号 ID 共享每分钟 10 次的滑动窗口与 429 截止时间。不同凭据只共享请求预算。无法确定同一主体时不根据邮箱、团队或展示名合并。设备身份不符或认证拒绝时停止后续查询。Share 有余额时采用余额本身的查询时间，任一仍在显示的分项过期都会标明旧数据。
- 三部分各自保存快照。新鲜快照保留五分钟，限流及临时错误可展示同一凭据一小时内的观察值。手动刷新也遵循对应接口的 `Retry-After`。认证失败会清除快照。删除或轮换凭据后，在途的旧响应不能写入新快照。
- 管理与 Share 分别按余额有效期过滤。套餐内美元余额须在观测时和读取时均处于 `[from, until)`。旧制 session、weekly 各自在 `resets_at` 到达时撤下。过期分项在管理响应中省略。已收到余额时不会用历史 `limits` 回填，也不会把购买余额换算为使用比例。
- Share 沿用 Router 的 `ollama_cloud` 展示类型。现有 `tiers` 传递可计算的套餐用量及重置时间。购买余额在 Server 管理卡片和接口中完整展示。Server 始终按 Share 绑定的凭据推理。

本地测试覆盖请求验签、重启后使用同一设备、双轮工具调用、独立快照、凭据轮换和 Share 描述。使用 `OLLAMA_API_KEY` 可运行 `cargo test ollama_cloud_live_account_usage_from_env -- --ignored` 核对真实账号用量。再指定该账号可用的 `OLLAMA_LIVE_MODEL` 可运行 `cargo test ollama_hosted_native_live -- --ignored` 对照三个 Hosted 端点。实号设备绑定与模型权益按账号验收。

### R5 effort 兼容边界

Claude Messages、Codex Responses 与 Chat 的 Ollama Cloud 桥接统一处理显式 effort：`ultra` / `xhigh` → `max`、`minimal` → `low`、`none` / `off` / `disabled` → `none`；`low` / `medium` / `high` / `max` 保留。大小写与首尾空白可规范化，缺省或空字符串不注入 effort。未知值、类型错误及相互冲突的控制在发往上游前返回 400，显式关闭不能被当成缺省。

这些 alias 只表达请求转换，不证明 Cloud 的每个模型支持 max。官方本地 runner 的 Harmony 降档依赖模型配置与模板，本仓不凭 `gpt-oss` 字符串降低 effort，也不更换模型；上游拒绝时按既有错误合同返回，不降档重发。官方工具、length 终态与 token/cache usage 保留。三条 Cloud 入站均要求非空字符串 `finish_reason` 后的 `[DONE]`，缺失或非法终态、重复 `[DONE]` 和同批终态后数据均按失败结束；Claude 终态等到 `[DONE]` 才发布，保留其前的官方 usage。取消按既有状态码合同记录 client_cancelled 并释放上游 owner，不重放。冻结来源和合成差分见 `assets/contract/r5-ollama-cloud.json`，真实 Cloud 接受性仍 `live_pending`。

## 真实验收

每个 region × Surface 至少需要一份独立脱敏 receipt，包含 Profile id、region、model、固定 origin/path 摘要、non-stream/stream、terminal、usage/quota state、HTTP/outcome 和 credential generation 是否稳定；不能保存 Key、raw body 或用户内容。

验收还必须覆盖错误 Key、429、5xx、坏/超大/截断 stream、Provider revision 与 credential rotation，并断言另一个 region、Surface、Provider 和任何 Account 的请求数为零。quota 为 `unavailable` 的 Profile 只验收诚实状态，不得临时抓 Cookie 或借用 PAYG/控制台余额。真实输入未齐备前，manifest 与报告必须继续标记 `fixture_verified` / `live_pending`。


## R5 ST-01 静态 Profile 矩阵与 Bedrock 响应边界

`assets/contract/r5-static-profiles.json` 固定 26 个 Profile：Bedrock AK/SK 与 Bearer 各一、Nvidia/DeepSeek API 各两个 App，以及 20 个 codingPlan。审计将其与真实 Registry 的 app、origin/template、密钥槽、modelPolicy、driver、Bundle scope 和完整 codingPlan 合同交叉核对，并读取 Rust 的固定 origin 常量。旧 codingPlan 来源基线仍保留原提交，不冒称已对 R5 最新外仓重新全面审计。

两个实际 adapter 反例证明原 typed Bedrock 将 Converse JSON 原样交给 Claude，且未拒绝缺失终态/非法 usage。现将 Converse JSON 与 AWS EventStream 转为 Claude 形状，保留工具、thinking/signature、redacted thinking 与已观察 cache counters；请求中的 opaque thinking 历史及显式 thinking/top_k 保留，不替模型决定支持性。SigV4 的 date/region/service 与最终唯一 headers 保持既有合同；Bearer 与 AK/SK 独立配置，不互借、不 refresh。Claude DeepSeek API 修正为固定 `https://api.deepseek.com/anthropic/v1/messages`，Codex 保持 `/v1/chat/completions`；两者都不借 Web bearer。

合法 `model_context_window_exceeded` 原样保留；显式 stop sequences 请求对应额外响应字段，已观察 `stop_sequence` 原样返回，未观察的不猜。malformed model/tool 终态明确失败。

Bedrock streaming 校验 prelude/message CRC、帧/工具/状态顺序，必须取得 messageStop、合法 metadata usage 及完整 EOF 后才发布成功。异常不补成功，不跳损坏帧；未知内容或不完整工具参数明确失败。message_start 的零 usage 是流式占位，最终 metadata 才是已观察计数；缺失 cache 字段不编零。单帧 1 MiB、header 4 KiB、最多 128 block、单工具流参数 1 MiB，framing/header map/JSON 分配前保守预留工作集，解析/索引/输出受请求与父预算约束；帧上限不保证较小请求预算一定准入。取消释放实际 decoder/upstream owner，normalized Bytes 的预算随最后 clone/slice 释放。

本仓路径/转换/错误/资源验证与共享桥接测试不证明任何地区、模型、凭据 rail 已获厂商接受。26 个 Profile 各自真实权限、工具/媒体/usage/配额回执仍 live_pending；现有 MetadataOnly Account 不复制 Provider 私钥作为第二份推理权威。实际验证将在增强文档 §22.17 记录。
