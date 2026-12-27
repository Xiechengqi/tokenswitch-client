# tokenswitch-client 订阅账号反代对比与增强计划

## 当前增强计划

**2026-12-27 · 第三轮实施与复查。** 原 `client-enhance.md` 已[迁至本页](../README.md#旧路径映射)。本轮以 Server `2498a331ebe0` 为调研基线，核对 29 个可新建订阅 Family、58 个 App 绑定及相关对照入口。按产品逐项实施后，集中复核共享转换、授权与计量。保留[第二轮](#第二轮实施与复查)和[第一轮](#上轮实施与复查)的交付记录。

**主要变化。** Copilot 不能再通过直接配置更新绕过预算校验。Kiro 只列图片的模型不再接收文本。Trae 中止不会被交付为成功。四类 OAuth 在 120 秒短令牌样本中，连续检查各只发出一次刷新请求。以下结论来自本地模拟、解析和状态测试，无法据此推断线上发生频率或实际扣费。

[实施结果](#第三轮实施结果) · [整体复查与验证](#第三轮整体复查) · [实施顺序](#第三轮实施队列) · [模型准入](#模型与请求的最终准入) · [消息转换](#多轮消息和流式转换) · [结束与计量](#生成结束和用量回执) · [凭据与限流](#凭据刷新和限流时刻) · [额度](#用量历史和套餐周期) · [范围与版本](#第三轮范围与参考版本) · [复验方法](#第三轮交付和复验)

### 第三轮实施结果

| 产品 | 已落地的处理与复验入口 |
| --- | --- |
| GitHub Copilot | [请求预备](../../src/proxy/adapters.rs)和最终发送都检查正整数、目录上限与 Responses 别名一致性。上限 128 的样例允许顶层 128，越限、零、负数、小数或别名矛盾均本地拒绝。缺少动态授权依据的三个预算字段在[直接配置更新](../../src/state.rs)中一律拒绝，嵌套业务参数保持原样。[出站次数测试](../../src/proxy/forwarder/copilot_native_tests.rs) |
| Kiro | [输入准入](../../src/proxy/providers/kiro/mod.rs)要求显式集合包含文本，图片另验。仅图片、空集合和重复行交集不含文本时不发送，未声明类型保持兼容。[请求回环](../../src/proxy/forwarder/kiro_reliability_tests.rs) |
| Amazon Q | [Q](../../src/clients/oauth/amazon_q_runtime.rs)和 [Kiro](../../src/clients/oauth/kiro_runtime.rs)分别检查分页。只沿已知 `nextToken` 读取，错误、未知或互相矛盾的续页声明不能更新授权。[目录恢复](../../src/clients/oauth/amazon_q_runtime/r7_tests.rs)与[两个 App 的显式和默认选择](../../src/proxy/forwarder/kiro_r7_tests.rs)分别验证 |
| OpenCode Zen | [目录与缓存](../../src/proxy/opencode_zen/catalog.rs)同时判断模型和所选端点。明确否决、非零价、残缺报价或非文本能力均不可用。排队后和实际发出前复查，磁盘快照升到 v5，v4 需重新获取。续轮沿用首轮的协议，具体兼容条件见[整体复查](#第三轮整体复查) |
| Kimi Code | [K3 补全](../../src/proxy/kimi.rs)仅在连续的 assistant 消息内查找推理，先匹配调用 ID。混合新旧 ID 或归属冲突时仅用本条可见文本或占位。新用户、指令或工具结果截断回填。[Chat 和 Messages 回环](../../src/proxy/forwarder/kimi_r7_tests.rs)保留原轮推理，后轮不串用 |
| Trae Solo、Raw 国内、Raw 国际 | [解码器](../../src/proxy/trae.rs)按本产品的 `stop`、`length`、`tool_calls` 处理已知结束。明确中止或未知原因以失败结束，不提交残留工具或续接记录。[流式和整包回环](../../src/proxy/forwarder/trae_r6_tests.rs)核对已观测的 5 个 token 和一次生成 |
| Qoder | [解码器](../../src/proxy/qoder.rs)接受 Chat 结束后的一条纯用量和一次内层或外层 `[DONE]`，等 EOF 验证完毕才提交。核对身份、已有计数、别名和合计，拒绝迟到正文、工具和重复结束。所有二段切分正例均通过，5 + 1 只计 6，缺失用量保持未知。[回环](../../src/proxy/forwarder/qoder_http_tests.rs)及[尾部限制](qoder-cosy.md) |
| CodeBuddy、WorkBuddy | [两种身份](../../src/proxy/codebuddy.rs)对 `abort`、`aborted`、`network_error`、`error` 保持失败，允许接收有界纯用量。未知原因停止读取。保留 120 毫秒、4 事件、16 块和 64 KiB 上限。[Share 回环](../../src/proxy/forwarder/codebuddy_http_tests.rs)检查流式、整包和缓存分项 |
| Muse Code | [订阅回执](../../src/proxy/muse.rs)按原始响应 ID 校验，终态前暂存，成功校验后最多写一次。取消、失败、串号和旧账号代次均不写。尾读沿用 250 毫秒、32 KiB、64 块、最多 8 个读取者。[签名 Share](../../src/api/muse_share_tests.rs)验证 Codex、Claude 和 Gemini 的公开正文与账号更新 |
| Claude、Codex、Grok、Kimi Code 刷新 | [刷新判断](../../src/domain/accounts/oauth.rs)只采信当前访问令牌对应的有效寿命。提前量为寿命的一半且至多 180 秒。无匹配回执保留原策略。Claude 的并发与后续检查共刷新一次。Codex、Grok、Kimi Code 各执行一次初始刷新和两次按需检查，均只有一次 POST。[Claude 并发、持久化与强制刷新](../../src/state.rs)和[其他三种回环](../../src/proxy/forwarder.rs) |
| Grok 限流 | [分维度读头](../../src/proxy/grok.rs)，同名多值和两种拼法取有效最小剩余量、最晚有效重置。原冲突样例两种顺序都等待 300 秒，显式 `Retry-After=3` 均优先等待 3 秒。冲突只按维度[计数](../../src/metrics.rs) |
| Kimi 套餐 Key、Kimi Code | [用量和周期](../../src/domain/providers/coding_plan/kimi.rs)要求现代周窗自身读数合法才采纳时刻。坏行不覆盖独立五小时窗，保留历史仅含时刻的格式。外层失败不产生新观测。[Share 持久化回归](../../src/domain/sharing/shares.rs)检查损坏读数不会误重置 |
| MiniMax 国内、国际 | [周窗](../../src/domain/providers/coding_plan.rs)检查同义字段、周状态与计数，按报告精度容许舍入。`/coding_plan/remains` 的 `usage_count` 按剩余次数处理。状态或用量矛盾仅隔离周窗，时间矛盾只撤下时刻。保留耗尽、不可用、双零占位与独立五小时桶。[两站样例](../../src/clients/coding_plan_quota.rs) |
| Ollama 设备、Cloud Key | [七日历史](../../src/clients/ollama_cloud.rs)须为连续七个完整 UTC 日与当天部分桶。覆盖跨月、闰日和午夜，完整可加的请求与 token 数核对合计，缺值保持未知。两种认证分别验证异常历史与有效余额互不影响 |
| Gemini | [来源判断](../../src/proxy/adapters.rs)仅对 Google 官方 HTTPS 端点的 Gemini Key 启用增量。三个[流式出口](../../src/proxy/stream_transforms.rs)按字节切分后分别得到 `哈哈`、`gogoal`、`ABCA`。未知网关保留累计兼容。[Messages 整包往返](../../src/proxy/transforms.rs)保留已知服务工具块和各自签名，流式普通函数不借用相邻签名。原生入口保持直通 |
| Codex 图片桥接 | [传输夹具](../../src/proxy/forwarder/codex_chat_bridge.rs)验证私有事件过滤、图片成功和失败、可见索引、无编号输入与单份用量。本地 SSE 和 JSON 帧解析均接受 `0,4,5,…,12`。保留上游编号与恢复游标，未发现需要重新编号的本地依据 |
| Devin | [目录选择](../../src/domain/devin/catalog.rs)优先精确 UID 和既有 `swe-2` 默认。缺默认时只允许唯一普通组自动入选。多个普通组或仅有特殊档要求显式选择，目录行次序不决定服务等级 |
| Muse Web | [当前视频任务](../../src/clients/muse_web/browser.py)识别明确耗尽后附带改用图片的建议，排除进度、否定、API 和图片限额及恢复成功。[中英文纯文本](../../tests/muse_media_diagnosis.py)与[任务存储](../../src/repository/muse_jobs.rs)分开验证 |
| MiMo 国内、火山引擎 | [额度响应解析](../../src/domain/providers/coding_plan.rs)拒绝明确业务失败。火山额外校验动作和结果状态，延续秒级时间与独立 AK/SK。MiMo 保持专属凭据、积分守恒和业务期间。没有增加探测请求 |
| GLM 两站、百炼两站、MiMo 新加坡 | [GLM 两站](../../src/clients/coding_plan_quota.rs)复验失败与重复周窗。[百炼区域目录与新加坡凭据](../../src/domain/providers/registry.rs)保持隔离。十种套餐共 20 个 App Profile，继续使用[两轮工具回归](../../src/proxy/provider_ops.rs)。无查询依据的 6 个 Profile 保持零查询，历史账号和其他对照组沿用原边界 |

### 第三轮实施队列

下表及随后各专题保留**修复前的基线观测、对照项目和原验收条件**。同行各产品从左到右分别实施和复查。共享函数先用其他产品的现有行为作对照。P1 已有可复现的放行、语义或状态差异，P2 需先确认上游字段或下游兼容约定，P3 只补保持现状的回归。

| 次序 | 产品 | 合入前必须看见的结果 |
| --- | --- | --- |
| 01 · P1 | Copilot → Kiro → Amazon Q → OpenCode Zen | 不合规请求触发的上游生成次数为零。失败或不完整目录不延长有效期，合法空目录能撤权 |
| 02 · P1 | Kimi Code → Trae Solo → Trae Raw 国内 → Trae Raw 国际 | 新一轮缺失推理时不携带上轮推理。中止不能产出成功终态或可执行工具 |
| 03 · P1 | Qoder → CodeBuddy → WorkBuddy → Muse Code | 正文只交付一次，结束后的用量可独立处理。失败仍失败，冲突回执不能更新其他响应或账号 |
| 04 · P1 | Claude → Grok → Kimi 套餐与 OAuth 的周期读取 → MiniMax 两站 → Ollama 设备与 Cloud Key | 短令牌不会随每次检查轮换。互换别名的值不会改变等待时间。异常数据不创建周期、不刷新历史 |
| 05 · P2 | Gemini 增量与工具 → Codex 图片桥接 → Devin → Muse Web → MiMo 国内 → 火山引擎 | 先固定各协议实际支持的形态，再处理重复文本、事件序号、默认型号、任务终态和业务失败 |
| 06 · P3 | GLM 两站 → 百炼两站 → MiMo 新加坡 → 对照组 | 区域和凭据隔离，保持已有可查询范围，归档项目不恢复 |

**读法。** “回环”记录本机模拟 HTTP 的实际请求或返回值。“函数”使用隔离副本的真实解析器、转换器或状态函数，结论限于该层。“源码”标明复核到的代码分支。外仓文件名后标注行号，行内外仓路径相对 `/data/projects/proxy`，Server 链接定位到本轮实施后的对应代码。复验修复前的行为时请使用基线 `2498a331ebe0`。外仓只用于研究协议，采用某项行为前仍需本产品证据。

### 模型与请求的最终准入

#### 01a · GitHub Copilot 的直接更新（`github_copilot`）

- **参照。** `CLIProxyAPI/internal/auth/copilot/catalog.go:85` 按模型提取能力，`magpie/internal/gateway/copilot_interactions.go:58` 单独处理 Interactions。目录中的上限与一个端点是否接受动态更新要分别核实。继续保留 Interactions 专属项的诊断边界。
- **回环。** [请求上限](../../src/proxy/adapters.rs#L4011)读取顶层，[直接更新](../../src/state.rs#L2647)已检查工具与推理档，缺少同等的输出预算检查。原生 Responses 目录 `capabilities.limits.max_output_tokens=128`，分别设置 `max_output_tokens`、`max_completion_tokens`、`max_tokens` 为 129。顶层三次均被本地拒绝。移到 `input[1]` 的 `type=configuration_update`，三次各发出一次，原字段保留在请求中。上游是否执行该控制仍待证。
- **落地与验收。** 在[最终出站校验](../../src/proxy/forwarder.rs#L4715)复用同一上限，按时间顺序检查每条直接更新。无动态控制证据的字段在本地拒绝。已证实支持的字段只接受无冲突的正整数，128 通过，129、负数、小数、先越限后合法均零出站。工具参数和业务 JSON 内同名字段原样保留。两次请求之间撤权后复查预备请求。

#### 01b · Kiro 的输入类型与目录完整性（`kiro_oauth`）

- **参照。** `Kiro/kiro.rs/src/kiro/model/available_models.rs:24` 主要处理型号与上限，`src/anthropic/converter.rs:1231` 能编码文本和图片。编码能力无法证明该行授权。Server [目录解析](../../src/clients/oauth/kiro_runtime.rs#L901)、[型号描述](../../src/clients/oauth/kiro_runtime.rs#L1026)已经保留输入类型，[发送前判断](../../src/proxy/providers/kiro/mod.rs#L405)只用它拦截不支持的图片，遗漏了文本。
- **回环。** Claude Messages 指定 `claude-sonnet-5.5`，正文 `hello`，预算 100，上限 128。`supportedInputTypes` 分别为 `[]`、`["IMAGE"]`、`["TEXT"]`，均发出一次生成并收到模拟 200。另一组有效行分别附 `errors:[{code:403}]`、`hasMore:true`、`nextPageToken:"tail"` 仍各发一次，`success:false` 正确拦截。
- **落地与验收。** [合并重复行](../../src/clients/oauth/kiro_runtime.rs#L1147)时继续对类型取交集，区分缺字段、显式空、明确集合和非法值。文本、图文及工具结果按实际编码列出所需类型，所有必需类型都应在声明的支持集合中。空列表和仅图片拒绝上述文本，明确文本通过，缺字段保持已有兼容策略。显式型号、默认型号、重复行、预备后换号均测。分页采用下项同类反例，Kiro 独立实现。

#### 01c · Amazon Q 的部分成功（`amazon_q_oauth`）

- **回环。** [Q 目录](../../src/clients/oauth/amazon_q_runtime.rs#L619)给有效行 `m` 和默认 `m`，分别加上前述错误数组、`hasMore` 或 `nextPageToken`，均得到 1 行且带新鲜时间。`success:false` 返回零行且无新鲜时间。只测了目录。[Q 已有文本准入](../../src/proxy/providers/kiro/mod.rs#L360)继续保留。`Codex/codex2api/proxy/kiro_upstream.go:71` 走 `KIRO_CLI`，本地无专门的 Q CLI 对照。
- **落地与验收。** 参考[公共目录的失败判断](../../src/domain/providers/model_catalog.rs#L10)，各自保留已支持的 `nextToken` 契约。拒绝明确失败、未识别的续页声明和游标冲突，禁止猜下一页地址。先完整取齐再替换快照。测第二页报错、重复游标、成功空表、恢复和旧身份迟到，核对新鲜时间、默认行及两种 App 的生成次数。

#### 01d · OpenCode Zen 所选端点的价格与否决（`opencode_zen`）

- **函数。** `OpenCode/zen-gate/internal/lane/catalog.go:54,329` 侧重免费 ID 与模态。Server [目录](../../src/proxy/opencode_zen/catalog.rs#L774)已查模型级价格和文本能力。[所选端点](../../src/proxy/opencode_zen/catalog.rs#L856)设为 `api.chat-completions`，地址为 `https://opencode.ai/inference/openai/v1`。模型零价时，该端点分别带 `enabled:false`、`status:"denied"`、`error:{code:403}` 或 `cost.text` 输入价 1、输出价 0，`test-free` 仍列出。`task:"embedding"` 已正确排除。
- **落地与验收。** 在[端点选择](../../src/proxy/opencode_zen/catalog.rs#L917)内先查明确否决、价格冲突和非零成本，再确认已有免费依据。不同端点不能拼出免费资格，禁止另探协议。对无端点价格的原合法样本保留回归。验证列表、显式调用、撤权和旧缓存重启，若 v4 快照缺少重判字段则升版并失效，不能以旧授权发出首包。

### 多轮消息和流式转换

#### 02a · Kimi Code 的推理归属

**`kimi_code` · P1 · 函数。** `CLIProxyAPI/internal/runtime/executor/kimi_thinking_replay.go:174` 恢复 Messages 前先匹配非思考内容。Server 的 [K3 Chat 补全](../../src/proxy/kimi.rs#L543)在遍历中跳过所有非 assistant 消息，最近推理跨 user 保留。Codex 发 `user → assistant(reasoning_content=first-turn-only) → user → assistant(checking, tool_calls=[new]) → tool(new)`，第二条 assistant 被补上 `first-turn-only`。这会把一轮的推理关联到另一轮工具。前轮推理仍应留在原位置。

**实施。** 新 user 或系统指令开启新边界，优先保留本条有效推理，匹配同一轮工具调用，无法归属时走既有兼容占位。保留现有同轮相邻 assistant 场景。测同名不同 ID、复用 ID、并行结果倒序、无工具、显式关闭和第二轮已有推理。分别检查 Chat 与 Messages 的最终出站体，禁止全局缓存推理。`cli2api/internal/providers/kimi/catalog.go` 仅辅助核对目录，不放宽 K3 档位。

#### 05a · Gemini 的重复文本与签名载体

**入口。** [Gemini 准入](../../src/domain/providers/gemini_ingress.rs#L24)覆盖 `gemini_api_key`、`custom_http` 和支持该 App 的 Muse Code。`google_oauth` 仅兼容历史数据。这里分别验证 Gemini 作为上游的转换和作为下游的原生请求，不能把 Muse 的原生入口计入 Google OAuth。`Gemini/gemini-web2api/internal/server/handlers.go:51` 面向网页，`new-api/relay/channel/gemini/relay-gemini-native.go:57` 涉及原生嵌入，均不能证明文本流采用何种分片。

| 对照与函数结果 | P2 改造与验收 |
| --- | --- |
| `CLIProxyAPI/internal/translator/gemini/claude/gemini_claude_response.go:692` 逐段交付 `partText`。Server [Messages 文本转换](../../src/proxy/stream_transforms.rs#L2570)按[前缀推断累计](../../src/proxy/stream_transforms.rs#L3133)，[Chat 与 Responses](../../src/proxy/stream_transforms.rs#L3161)复用该转换。相同 responseId、候选 0、第二帧 STOP，连续两段 `哈 / 哈` 三个出口都只交付 `哈`，`go / goal` 得 `goal`，`ABC / A` 得 `ABC`，`abc / def` 正确拼成 `abcdef` | 同一对字符串可以表达两种语义。先用协议夹具区分增量和累计来源，在公共转换入口按来源选择，另测[思考片段](../../src/proxy/stream_transforms.rs#L2710)。增量应得到 `哈哈`、`gogoal`、`ABCA`，累计 `a / ab` 只得 `ab`。测多候选、同帧多 part、工具前后和 UTF-8 切分。未知来源保留兼容行为 |
| `CLIProxyAPI/internal/translator/gemini/openai/responses/signature_carrier_test.go:182` 区分服务端工具与普通函数。[整包转 Messages](../../src/proxy/transforms.rs#L7375)给 `toolCall(s1) → functionCall(id=a) → toolResponse(s2)`，两侧带签名的原始块均保留，中间普通工具没有借用这两个签名 | 核对目标协议能否表达原始块及签名归属。补整包与流式等价、未知块、同名多调用及下一轮回传。只改有证据的转换路径，原生块逐项保真。当前未复现普通函数错绑签名 |

#### 05b · Codex 图片桥接的下游事件号

**`openai_oauth` · P2 · 函数。** ProviderType 为 `codex_oauth`。`CLIProxyAPI/sdk/api/handlers/openai/openai_responses_handlers.go:300` 和同目录 `openai_responses_websocket_forward.go:339` 在过滤时处理序号，`Codex/codex2api/proxy/continue_thinking.go:158` 对合并后的流重新编号。Server [过滤私有工具](../../src/proxy/forwarder/codex_chat_bridge.rs#L521)后[插入合成事件](../../src/proxy/forwarder/codex_chat_bridge.rs#L805)。输入 `sequence_number` 为 0 至 4，依次为创建、私有工具开始、参数片段、工具完成、响应完成。以假图片结果完成最后一步，客户端可见序号为 `0,4,5,…,12`。未请求图片，未证实序号间隙会引起客户端失败。

**实施。** 先用客户端解析夹具验证是否要求连续。如果要求连续，仅在[发生改写的桥接流](../../src/proxy/forwarder/codex_chat_bridge.rs#L654)分配下游序号，独立保存上游恢复游标。验 SSE 和 WebSocket 同样的可见顺序、item 索引、隐藏事件、取消、拒绝与图片失败。不得泄漏私有函数或二次计量。直通流和原本无序号的事件保持原义。

#### 05c · Devin 的自动选型

**`devin_oauth` · P2 · 函数。** `CLIProxyAPI/internal/runtime/executor/helps/devin_models.go:107` 有显式默认和精确 UID 处理。Server [auto 选择](../../src/domain/devin/catalog.rs#L182)优先 `swe-2`，缺失时使用有序表首项。在合成目录 `[a-high-fast,b-low]` 选中 `a-high-fast`，将 fast 换成 priority 仍选前者。名称排序会决定变体，未证实该变体有额外费用。

**实施。** 保留显式 UID、关闭推理和已证实的默认。缺默认时只选有目录依据的普通变体，无法确定则要求显式型号。测试行顺序互换、仅有特殊档、别名冲突、缺档及目录刷新。禁止通过拼接后缀制造 UID，记录最终 UID 对应的档位，避免暗中改变服务等级。

### 生成结束和用量回执

#### 02b · Trae 三条线路的中止

**函数。** `Trae/trae2api-hub/trae_proxy.py:7152,7192,7218` 处理业务错误、结束原因和统计，也会补默认 stop，无法单凭它确认所有成功枚举。Server [选择 Solo 与 Raw 解码器](../../src/proxy/forwarder.rs#L26589)，[解析 done](../../src/proxy/trae.rs#L1268)后[组装结果](../../src/proxy/trae.rs#L1037)，[整包转换](../../src/proxy/forwarder.rs#L26858)遇到未识别原因会落入[默认完成](../../src/proxy/transforms.rs#L5673)。

| 线路 | 已观察到的行为和独立验收 |
| --- | --- |
| `trae_solo` | 普通解码器输入 `event: output` 携带 `{"response":"hello"}`，随后 `event: done` 给 `finish_reason`。`abort`、`aborted`、`unknown` 都转成 Messages 的 `end_turn` 和 Responses 的 `completed`。`network_error` 正确失败，`length` 为 `max_tokens / incomplete`，无调用却报 `tool_calls` 被拒。补 Solo 专属行模式 |
| `trae_raw_chat` | Raw 解码器无工具时 `aborted`、`unknown` 也输出 `completed`，`network_error` 为 `failed`。补原生与模拟工具、截断参数、重复 done、已有正文后的中止 |
| `trae_raw_chat_intl` | 源码共用 Raw 解码器，未实测本站返回枚举。按国际站独立的模型目录、域和凭据重放，空目录及未收录显式型号不得借用国内资格 |

**实施。** P1 在 Trae 自身区分已知成功、长度截断、明确中止、未知原因和缺失结束。未知非空原因按协议异常处理，避免无声成功。Buddy 的中止枚举只用于构造反例。失败时禁止执行残留工具、写成功上下文或再次发送生成请求。整包与实时流都检查唯一结束和已消费用量，避免改变其他 Chat 上游的缺省逻辑。

#### 03a · Qoder 的业务结束与传输结束

**`qoder_cosy` · P1 · 函数。** `Qoder/qoder2api-hub/qoder_proxy.py:6418–6427` 在缓冲工具内容时暂存用量，允许先放行 finish 再输出 usage。Server [内层结束识别](../../src/proxy/qoder.rs#L2220)一旦看到 `finish_reason`，[解码器](../../src/proxy/qoder.rs#L889)会把后续事件当成[迟到数据](../../src/proxy/qoder.rs#L715)或[第二终态](../../src/proxy/qoder.rs#L950)。用业务码 200 包裹 Chat 片段，先发正文 `A`，结束原因 `stop`，用量帧 `choices=[]` 且输入 5、输出 1、合计 6。逐字节枚举每个二段切分点，包含首尾空段。

| 正文后的顺序 | 基线成功切分数 | 验收结果 |
| --- | --- | --- |
| usage → finish → EOF | 382 / 382 | 保留总量 6 |
| finish 与 usage 同帧 → EOF | 325 / 325 | 保留总量 6 |
| finish → usage → EOF | 0 / 382 | 允许纯用量，合计只记 6 |
| finish → 外层 `[DONE]` | 0 / 264 | 允许一次结束标记，终态只发一次 |
| finish → EOF | 250 / 250 | 保持成功，用量缺失不补零 |

**实施。** 结束后关闭正文与工具通道，只允许有界的纯用量和一次传输结束。再补 finish → usage → `[DONE]`、空注释、同块与跨块、重复或冲突用量、迟到正文、工具、第二个 finish、重复 `[DONE]` 和尾部超时。保留现有伪造业务数据拒绝与无结束截断判断。对流式和整包同时断言响应、最终用量、结算次数和未触发重试。

#### 03b · CodeBuddy 与 WorkBuddy 的失败计量

**`codebuddy_oauth`、`workbuddy_oauth` · P1 · 函数。** `CodeBuddy/workbuddy2api-hub/backend/wb_classic_chat.py:24,678,827` 把 `abort`、`aborted`、`network_error`、`error` 归为异常结束并处理用量。Server [结束判断](../../src/proxy/codebuddy.rs#L1213)均拒绝，但[是否读取用量](../../src/proxy/codebuddy.rs#L851)另看[公共失败列表](../../src/proxy/transforms.rs#L5653)。异常帧后加 `choices=[]`、用量 3 + 2 和 `[DONE]`。同块与分块结果相同，`abort` 和 `aborted` 的用量缺失，`network_error` 和 `error` 都记录 5。未知原因 `unexpected` 也没有触发读取。

**实施。** 按产品分别确认枚举，统一“拒绝原因”和[可收取失败用量的原因](../../src/proxy/codebuddy.rs#L934)。四种确认过的异常均应失败且只记 5。未知原因、后续业务内容或重复回执不得放宽。[读取限制](../../src/proxy/forwarder.rs#L25270)保留 120 ms、4 事件、16 块、64 KiB 和取消即停。两种身份分别测国内、国际、11140 生成受限和 11133 无权限，禁止跨身份补发。

**其他对照。** `cli2api/internal/providers/workbuddy/sse.go:94` 要求结束标记，`CodeBuddy/codebuddy2openai/converter.py:482` 可补 stop，均不足以放宽 Server 的异常判定。`CodeBuddy/workbuddy-switch/crates/wb-switch-core/src/modules/official_usage.rs:7` 提示明细 3000 条满页时 total 也会截断，日后核账需验证时间推进与去重。`CodeBuddy/WorkBuddy-Daily/workbuddy_intl_login.py:9` 仅作登录对照，`CodeBuddy/codebuddy-intl-cpa/workbuddy/account_warning.go:29` 用于比对受限提示。此次不引入额外凭据或明细拉取。

#### 03c · Muse Code 的回执归属

**`muse_oauth` · P1 · 函数。** `CLIProxyAPI/internal/runtime/executor/meta_executor.go:152` 和 `internal/auth/meta/meta.go` 可核对设备身份换订阅密钥。Server 自行处理[失败判定](../../src/proxy/muse.rs#L433)及[迟到回执](../../src/proxy/muse.rs#L558)。给 `response.subscription_usage` 和周用量 79%，附加字符串 `error:"problem"`、`success:false`、`status:"cancelled"` 或 `response_id:"another"`，函数均返回可用回执。对象型 error 与 `type:"response.failed"` 被拦截。该函数没有预期响应 ID 入参，实验止于解析，未写入账号。

**实施。** 在[正常流](../../src/proxy/muse.rs#L754)与尾部共用失败判断。把当前响应标识和账号代次传到更新处，标识同时存在时必须一致，缺省标识仅接受原连接内符合已知形态的回执。明确失败、串号、换号或新生成均不写，已成功的正文仍交付。三个 App 分别测终态前后、注释、空占位、重复、逐字节切分与取消。保留 250 ms、32 KiB、64 块、8 个读取者和最多一次更新。

#### 05d · Muse Web 的复合提示

**`muse_web` · P2 · 纯文本。** `Muse/muse2api/engine.py:2127,2145` 匹配较宽。Server [提示判断](../../src/clients/muse_web/browser.py#L216)与[当前轮汇总](../../src/clients/muse_web/browser.py#L319)已排除进度和其他资源。给当前轮 `Video limit reached. Would you like to try an image?` 或“本周视频生成额度已耗尽，是否改为图片？”，即使同时给 `video_weekly_budget_exhausted` 属性也未分类。单句 `Weekly video allowance depleted` 缺属性时也未命中。

**实施。** 先确定当前任务与最近稳定回复，再按分句识别视频耗尽和替代建议。可靠的视频属性只补当前任务，显式否定、仍在生成和已恢复优先排除。用[纯文本夹具](../../tests/muse_media_diagnosis.py)测试中英提示、引用旧对话、API 额度、仅图片耗尽、成功后繁忙，随后验[任务存储](../../src/repository/muse_jobs.rs)单次终结、重开和无重复提交。无需浏览器。

### 凭据刷新和限流时刻

#### 04a · Claude 刚刷新便再次到期

**`claude_oauth` · P1 · 回环。** `CLIProxyAPI/sdk/cliproxy/auth/credential_refresh_policy.go:66,174` 发现上次刷新落在提前窗口内时，按剩余寿命的一半安排下一次检查并限制上下界。Server [提前 180 秒](../../src/domain/accounts/oauth.rs#L1080)加上[原生刷新判断](../../src/clients/oauth/refresh.rs#L213)，会令刚获发的短令牌立即满足刷新条件。

从过期账号开始，模拟令牌端点每次都返回全新的访问令牌和刷新令牌。相隔约 25 ms 连续调用三次 [refresh_managed_account_if_needed](../../src/state.rs#L15450)。`expires_in=120` 实际 POST **3 次**，代次从 1 到 4，`expires_in=3600` 只 POST **1 次**，代次到 2。另对 Claude、Codex、Grok、Kimi Code 的判断函数分别测试，180 秒立即需要刷新，181 秒隔一秒需要刷新，无刷新令牌时均不主动刷新。初查时后三种只测判断函数。实施时已补齐这三种账号的刷新回环。

**实施。** 先在 Claude 的[后台检查](../../src/state/background.rs#L1417)与按需检查统一非强制刷新时刻。建议按最近一次成功刷新后的剩余寿命，将提前量限制在寿命的一半以内且最多 180 秒。使用可控时钟验证 120 秒样本在 60 秒前只请求一次，长寿命保持原提前量。保持过期、401 单次强制恢复和不可刷新分支独立。测并发[锁内重读](../../src/state.rs#L15983)、轮换后落盘、重启、换号、失败退避和旧代次迟到。其他三种逐个复现实发后再决定是否复用。

#### 04b · Grok 的限流别名冲突

**`grok_oauth` · P1 · 函数。** `Grok/grok2api/backend/internal/infra/provider/cli/responses_compaction_test.go:138` 区分团队、模型及禁止重试。`sub2api/backend/internal/service/openai_gateway_grok.go:1726` 比较耗尽窗口的重置时刻。Server [剩余量别名读取](../../src/proxy/grok.rs#L5094)与[429 等待计算](../../src/proxy/grok.rs#L5146)取首个可解析值。给请求重置 300 秒、token 剩余 25 且重置 5 秒、`Retry-After=-1`。`x-ratelimit-remaining-requests` 和 `x-rate-limit-remaining-requests` 依次给 1、0 时等 5 秒，交换两个值后等 300 秒。`Retry-After=3` 两次均等 3 秒。

**实施。** 逐维收集同名重复值与两种别名。建议冲突中存在有效零时按该维可能耗尽处理，取有界的较晚有效重置，上例两次均为 300 秒。保留合法显式 Retry-After 优先、零值最短等待和账号冷却范围。测非法值、同值重复、同一时刻反复读取、两维耗尽、容量错误、已输出后禁止重试。只统计冲突维度，禁止新增生成探测。

### 用量历史和套餐周期

#### 04c · Kimi 共有周窗

**`kimi_coding_api_key` 与 `kimi_code` · P1 · 函数。** `cli2api/internal/providers/kimi/quota.go:89` 先取得合法比例再构造窗口。Server [先收集重置时间](../../src/domain/providers/coding_plan/kimi.rs#L119)，[发布周窗](../../src/domain/providers/coding_plan/kimi.rs#L226)时有效消费值并非必要条件。[OAuth 周期](../../src/domain/sharing/quota_cycle_source.rs#L457)与 Key 都受影响。固定 `usages.limit_5h.used_ratio=0.3`，将 `limit_7d.reset_time` 设成观测时间加 60 秒。

| 七日窗输入 | 基线显示窗口数 | Key 与 OAuth 本次取得的周期 | 建议 |
| --- | --- | --- | --- |
| `used_ratio=0.25` | 2 | 均为 60 秒后 | 保留 |
| `used_ratio=1.2` | 1 | 均为 60 秒后 | 显式坏值不发布周周期，保留五小时窗 |
| 未给 `used_ratio` | 1 | 均为 60 秒后 | 对现代比例行要求合法读数，独立保留[仅含时刻的历史格式](../../src/domain/sharing/quota_cycle_source.rs#L809) |
| `used_ratio=0.25` 且 `resetTime` 另报 90 秒后 | 2 | 均无 | 保留可见用量，继续拒绝歧义时刻 |

**实施。** 同一来源先验证字段，再合并独立的用量与周期。补合法重复、同窗一好一坏、0 与 1、过期及上周迟到。同步断言管理读取、Share 额度、持久化与重启后下一次重置时刻。认证方式和目录权限各自独立，禁止跨凭据复用快照。

#### 04d · MiniMax 周状态与计数

**`minimax_cn`、`minimax_global` · P1 · 函数。** 桌面上游 `src-tauri/src/services/coding_plan.rs:792` 区分周状态 1、2、3，`9router/open-sse/services/usage/minimax.js:162,217` 另列模型桶。Server 保留唯一 general，但[周状态](../../src/domain/providers/coding_plan.rs#L1005)与[用量计算](../../src/domain/providers/coding_plan.rs#L1246)对别名取首项，优先百分比。基准输入只含一个 general，五小时剩余 60%，下划线字段给周状态 1、剩余 100%、截止 60 秒后。分别加 `currentWeeklyStatus=3`、`weeklyEndTime` 为 90 秒后、`currentWeeklyRemainingPercent=0`，或同时给 `current_weekly_total_count=100` 和 `current_weekly_usage_count=0`，四组均显示周已用 0% 并发布 60 秒后的周期。按当前计数分支，最后一组的 usage_count 解释为剩余次数。

**实施。** 两站分别验证同义字段是否一致。状态冲突或剩余量冲突隔离周窗，只有时间冲突则保留周用量并撤下重置。核清计数字段语义和百分比舍入精度，确认前有冲突的计数不得产生新周期。覆盖 status 2 耗尽、3 不适用、无周桶、重复 general 及合法五小时桶。继续禁止用模型桶累加或补默认周期。

#### 04e · Ollama 的七日历史

**`ollama_device`、`ollama_cloud` · P1 · 函数。** `Ollama/ollama/docs/api/cloud-usage.mdx:72` 规定 7 天为 7 个 UTC 完整日加当天部分，零用量日也要返回，区间左闭右开。`docs/api/balance.mdx` 单列余额。`Ollama/ollacloud/internal/server/routes.go` 与 CLIProxyAPI 通用转发可核对鉴权，`sub2api/backend/internal/service/ollama_cloud_usage.go` 另用网页会话，`9router/open-sse/services/usage/misc.js` 有旧 limits 路径。历史以官方接口为准。

Server [固定请求](../../src/clients/ollama_cloud.rs#L157)为 `range=7d&group_by=model`，[解析](../../src/clients/ollama_cloud.rs#L649)只做部分结构及单桶时间检查。合成 12 月 1 日 00:00 至 8 日 09:00 UTC 的 8 桶，每桶一次、总计 8、末桶 partial，正例通过。依次只改一处，乱序、重叠、缺一天、range 改为 30d、首桶也设 partial、空数组、总计改 2、首桶越界、附加非空 error **九组也全部通过**。

**实施。** 按请求范围验粒度、桶数、UTC 边界、首尾覆盖、连续和末桶标记。仅对完整且可加的指标校验合计，缺字段保持未知。补跨月、闰日、午夜、零请求日及分组缺失。两种凭据分别验历史异常不延长旧观测，不影响独立余额、月额度、旧版 session 和 weekly。管理端及 Share 一致，禁止追加网页凭据。

#### 05e 与 06 · 其余七个静态套餐

[十个套餐](../../assets/contract/coding-plan-registry-manifest.json)共有 20 个 App Profile，14 个已有专属查询，6 个保持不可查。加上前述 Kimi Key、MiniMax 两站即为全部十种。Claude 走 Messages，Codex 的协议按下表与[区域合同](../../src/domain/providers/registry.rs#L1829)分别验证。Kimi Key 走 Chat，MiniMax 走 Responses。

| Family 与 Codex 入口 | 参考和 Server 对照 | 实施与验收 |
| --- | --- | --- |
| `xiaomi_mimo_token_plan` · Responses | 桌面上游 `src-tauri/src/services/coding_plan.rs:1064` 对照积分。给[国内解析器](../../src/domain/providers/coding_plan.rs#L778)合法 `token_plan`、有效期间和 60 / 100 积分，分别加顶层 `errors:[{code:403}]` 或 `code:403` 仍接受，`success:false` 已拒绝 | P2 核实业务失败形态。明确失败不得刷新观测。复验专属 Key、跨期、积分守恒和迟到，不生成周窗 |
| `volcengine_coding_plan` · Responses | `magpie/internal/provider/volcengine_usage.go:415` 读取 `GetCodingPlanUsage` 的秒级时刻。[火山解析器](../../src/domain/providers/coding_plan.rs#L1133)对合法 `Result.QuotaUsage` 附加上面三种信号均接受，[专门检查](../../src/domain/providers/coding_plan.rs#L1388)另识别官方错误 | P2 先用该动作的成功与失败样本核实字段含义，验证外层失败不能被内层有效行掩盖。保留专用 AK/SK、时间单位、旧读数与零 AFP 请求 |
| `zhipu_glm_cn`、`zhipu_glm_global` · Chat | `9router/open-sse/services/usage/glm.js:53` 对照重置值。[GLM 解析器](../../src/domain/providers/coding_plan.rs#L835)对合法 `data.limits` 附上述三种信号均拒绝 | P3 两站各测外层、data 层、重复周窗和数字字符串。保留正确负例，业务码语义不跨厂商套用 |
| `xiaomi_mimo_token_plan_sgp` · Responses | `9router/open-sse/providers/registry/xiaomi-mimo.js:24` 为普通 API，缺本站套餐读数依据 | P3 保留新加坡生成域及模型，专属额度、国区凭据读取和跨站请求均为零 |
| `bailian_coding_plan_cn`、`bailian_coding_plan_global` · Chat | `9router/open-sse/providers/registry/{alicode,alicode-intl}.js:17` 分站。`Qwen/Qwen2API/README.md:19` 为网页线路 | P3 分别核对 `coding.dashscope.aliyuncs.com` 与 `coding-intl.dashscope.aliyuncs.com`、目录差集和两轮工具。与 MiMo 新加坡共用[六个 Profile 零查询回归](../../src/state.rs#L33437) |

### 第三轮范围与参考版本

**覆盖口径。** 将[订阅分组](../../web-src/src/server/providers/bundles/familyCatalog.ts#L41)的 30 个 ID 关联 [Registry](../../assets/contract/provider-registry.json) 的 `credentialProfileId`、`creationPolicy` 和 `surfaces`，文中省略 `family.`。除 `google_oauth` 仅供旧数据外，共 **29 个可新建订阅 Family，58 个 App 绑定**。`claude_oauth` 只接 Claude，`muse_oauth` 接三个 App，其余 27 项各接 Claude 和 Codex，合计 Claude 29、Codex 28、Gemini 1。覆盖指实现核对，未对 58 个绑定逐一发包。账号类型、Family、Profile 与操作证据的计数口径不同。

**公共路径的回归范围。** 44 个 Family、103 个 Profile 中，另有 9 个可新建的非订阅 Family 和 6 个历史 Family。以下与前述 Gemini 入口一起覆盖其余类型。沿用[原有对照边界](#对照组与历史边界)。

| 类别 | 核对结果与需要保持的行为 |
| --- | --- |
| `anthropic_api_key`、`openai_api_key`、`gemini_api_key`、`custom_http` | 对照 CLIProxyAPI 通用兼容执行器及 [HTTP 目录](../../src/api/providers/http_catalog.rs#L241)。保留原认证头、端点、分页和协议。原生 Key 不调用订阅刷新，不借用 OAuth 档位 |
| `aws_bedrock_aksk`、`aws_bedrock_api_key` | `litellm/llms/bedrock/chat/converse_transformation.py` 与 [Bedrock](../../src/proxy/bedrock.rs#L88)核对缓存分项。认证、区域、EventStream、5 分钟和 1 小时之和独立回归 |
| `openrouter`、`nvidia`、`deepseek_api` | `litellm/llms/{openrouter,nvidia_nim,deepseek}/chat/transformation.py` 对照推理参数、工具历史和端点。不得将 Kimi 补全或 Trae 结束策略推广给所有 Chat |
| `google_oauth`、`cursor_oauth`、`cursor_api_key`、`antigravity_oauth`、`antigravity_cli`、`deepseek_account` | 保留旧数据、历史用量和原有迁移边界。`Cursor/OmniRoute` 本地链接失效。Antigravity 两个推荐仓只作历史参照。[DeepSeek 网页账号](deepseek-web.md)已归档，禁止恢复或主动验证。独立 API Key 照常使用 |
| 隐藏的 Grok Web 和 Perplexity Web | `9router/open-sse/executors/{grok-web,perplexity-web}.js` 对照[网页会话](../../src/proxy/web_session.rs#L107)。四个隐藏 Profile 不另计 Family，保持固定域、独立 Cookie、估算计量和现有可见性 |

**外仓版本。** 逐个核对产品目录的 `AGENTS.md`，按软链接实际指向去重。`Gemini/` 无单独指引，Copilot、Kimi、Amazon Q 没有同名专项目录，选用同协议实现或标明证据缺口。初查核对表中 25 个本地仓库的 60 个文件。实施时补查同一版 `magpie/internal/provider/volcengine_usage_test.go:75,148,156` 的成功状态和错误信封。所用文件与各自 HEAD 一致。其他未提交改动不作依据。未拉取、运行或修改外仓。

| 对照范围 | 本地仓库与提交 |
| --- | --- |
| Claude、Codex、Gemini、Copilot、Kimi、Devin、Muse 等 | `CLIProxyAPI 3fd0027da3f`、`Codex/codex2api c5f0b276429`、`Gemini/gemini-web2api b8abb6be17b`、`new-api 8ee27c64a8d` |
| Grok、Kiro、Qoder、Trae | `Grok/grok2api 4bc094a2e8c`、`sub2api ab99d56e962`、`Kiro/kiro.rs 01856e138bd`、`Qoder/qoder2api-hub 7daeb2fda48`、`Trae/trae2api-hub d53da8a73b8` |
| CodeBuddy、WorkBuddy、Kimi | `CodeBuddy/workbuddy2api-hub 5fa8e3c0a17`、`cli2api 7c19a082715`、`CodeBuddy/workbuddy-switch 22b318c1f44`、`CodeBuddy/codebuddy2openai 8804ad6a774`、`CodeBuddy/WorkBuddy-Daily e1e1e5e1c6f`、`CodeBuddy/codebuddy-intl-cpa 3006120c3af` |
| Ollama、Muse Web、OpenCode Zen | `Ollama/ollama fc2281e105a`、`Ollama/ollacloud 7991e160005`、`Muse/muse2api 05343edb9cc`、`OpenCode/zen-gate 58fa1b7bd98` |
| 套餐、权限与协议对照 | `magpie cd7c90c6ec1`、`9router eb712ca821f`、桌面上游 `8e58c025779`、`Qwen/Qwen2API 1b38a501c83`、`litellm 9a715df212d`、`Antigravity/Antigravity-Manager 0d7ccaf62db` |

### 第三轮交付和复验

1. **每项先固定反例。** 把对应输入转为仓内独立测试，先重现旧行为，再按目标补正例、负例和恢复路径。回环模拟记录生成、刷新、目录、查询各自的请求次数。转换测试同时断言输出内容、终态与用量。对外诊断只保留原因枚举和计数，禁止落入密钥、身份标识、正文、推理和原始账单。
2. **逐产品集成。** 按实际绑定检查签名请求、流式与整包、管理读取、Share 结算、换号和重启。变更前后对照[协议证据](protocol-evidence.md)与[覆盖矩阵](coverage.md)。状态写入走 `state.rs` 域方法，遵守[依赖方向与锁顺序](../../AGENTS.md)。更改写入证据文件时先复查写入，再由 `audit-provider-phase0-contracts.mjs` 生成清单，执行 `--check` 与配套测试。构建、测试、运行均不依赖参考仓。
3. **回退与总复查。** 单项可独立回退。目录无法重判则失效重取。停止读取尾帧不能改变已交付结果。周期证据异常时停止发布新边界，不追溯改写已结算用量。全部完成后检查共享转换、刷新、授权、计量、历史配置和默认路由，分别记录已实现、已验证和仍缺外部证据的项目。

**调研基线验证。** 文档索引、品牌、Provider 覆盖与合同、协议证据、套餐与 Web Session 注册表、转换覆盖、状态写入和来源标注审计通过。在基线的隔离副本运行 73 项去重的现有 Rust 定向测试和 4 项 Muse Python 纯文本测试，均通过。另运行 20 个临时 Rust 观测及 15 段文字各两种属性组合，正文记录的是实际结果。临时观测没有合入测试，运行完成不代表其行为符合目标。协议操作证据覆盖 13 个驱动、242 项操作，其中 233 项夹具、9 项历史、0 项实号。调研阶段未跑全量 Rust、UI 自动化、部署或实号测试。受 OmniRoute 断链影响，未运行依赖该仓的全量来源漂移检查 `--check-sources`。

### 第三轮整体复查

- **发送和续轮。** 复查发现 Zen 排队期间目录可能变化，续轮也可能遇到新的默认端点。首发按当前模型、协议、能力和上限复查。已开始的 Chat 只在模型仍免费可用、目录改列其他免费协议且没有另行声明原 Chat 时允许保留原协议。明确收费、撤权、冲突或旧缓存均不授权。原始目录失效后重新读取，不能切换到付费端点。
- **生成与计量。** Qoder 以首个候选终态为起点，尾部共用一次流空闲超时。无空闲配置时采用请求超时。注释、分片与结束标记都不重开时钟，分隔符计入 64 KiB。Trae 的失败和取消沿用已验证的用量。Buddy 仅对已有产品证据的四种异常收取回执。Muse Code 在公开 ID 转换前核对上游 ID，并沿用[原账号代次和观测时间检查](../../src/state/muse_web.rs)，避免旧结果覆盖较新读数。
- **共享转换和状态。** Kimi 补齐混合调用 ID 与失败额度响应的回归，连续助手片段以外不复用推理。Gemini 只对明确来源启用增量。短令牌调整仅覆盖四类已复现的账号，强制刷新和失败退避保持独立。复核了状态写入与锁顺序，未新增跨存储锁或域外直接写入。由审计脚本重新生成[写入清单](../../assets/contract/provider-writer-inventory.json)。
- **回退。** 按产品回退对应适配器、解析器与配套测试。退回 Zen 时丢弃不匹配的快照，重新拉取目录。停用尾部读取只能丢弃尚未采纳的观测。异常周期不得追溯修改已结算用量。没有新增账号类型、自动迁移、专属凭据或授权范围。
- **证据边界。** 58 个绑定是实现核对范围，未逐一连接真实服务。Gemini 的服务端工具整包回传和流式普通函数分别验证。Codex 的 JSON 帧夹具没有建立实际 WebSocket 会话，也没有执行外部 CLI 或图片生成。未做 UI 自动化、浏览器操作、部署或实号测试。`Cursor/OmniRoute` 链接失效，未运行依赖该仓的 `--check-sources`。协议矩阵保留 13 个驱动、242 项操作，其中 233 项夹具、9 项历史、0 项实号。

**第三轮验收结果**

| 项目 | 执行结果 |
| --- | --- |
| Rust 全量 | `RUST_MIN_STACK=67108864 RUST_TEST_THREADS=4 cargo test --locked --no-fail-fast` 通过 5,474 项，失败 0 项，默认忽略 18 项。库 5,315 项、主程序 1 项、API 契约 156 项、Cursor 夹具与租约载荷各 1 项。子进程的内部统计不重复相加 |
| 两项独立离线回归 | 默认忽略的 Amazon Q 进程预算 1 MiB 本地拒绝与 Kiro 重复图片处理分别通过。另 16 项未运行。定向复跑与独立样例均不计入全量数字 |
| 静态检查 | `cargo check --locked`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo fmt --check`、覆盖 `include!` 的逐文件 rustfmt 及 `git diff --check` 通过 |
| 后端与纯文本 | `scripts/audit` 下 36 个 Node 测试文件共 2,156 项通过，已含 6 项 Phase 0 测试。排除 `release-readiness.test.mjs`。`python3 -B tests/muse_media_diagnosis.py` 通过 5 项 |
| 合同与文档 | Provider 覆盖和操作证据、Server 合同、套餐与网页会话注册表、转换覆盖、写入清单、来源标注、品牌及文档索引检查均通过。将 30 个订阅分组 ID 和注册表交叉核对，除仅供旧数据的 Google OAuth，所有绑定的 Profile 均可新建 |

**复跑记录。** Muse Code 三个入口共用一个测试账号。同一周内先观测到 19% 后再给 17% 会被防倒退逻辑拒绝，已改用跨入口递增的样例并保留串号与失败回执的断言。首次全量测试期间，另一轮编译替换了测试可执行文件，Trae 离线用例启动自身时找不到文件。分开编译与测试后完整复跑，原断言通过。

---

## 第二轮实施与复查

**2026-12-26 · 第二轮实施与复查。** 原 `client-enhance.md` 已[迁至本页](../README.md#旧路径映射)。本轮以 `bb2b02e47c8f` 为基线，逐项处理限流误判、目录冲突、推理控制、终态回执和额度跨期。下方先列交付结果，随后保留修复前的反例、参考版本和验收条件，便于复验。

[本轮交付](#本轮交付) · [整体复核与验证](#整体复核与验证) · [实施顺序](#实施顺序) · [限流范围](#限流范围) · [请求控制与模型授权](#请求控制与模型授权) · [目录与产品差异](#目录与产品差异) · [两种 Muse 订阅](#两种-muse-订阅) · [余额与套餐周期](#余额与套餐周期) · [对照组与历史边界](#对照组与历史边界) · [验收与证据](#验收与证据) · [上轮实施](#上轮实施与复查)

**覆盖范围。** 用[订阅分组](../../web-src/src/server/providers/bundles/familyCatalog.ts#L41)的 30 个 ID 查 [Registry](../../assets/contract/provider-registry.json) 的 `credentialProfileId`、创建策略和 `surfaces`。去掉仅兼容旧数据的 `google_oauth`，共 **29 个可新建 Family，58 个 App 绑定**。`claude_oauth` 只接 Claude，`muse_oauth` 接三个 App，另 27 项各接 Claude 和 Codex，合计 Claude 29、Codex 28、Gemini 1。下文省略 `family.` 前缀。Gemini 的 Key 和 Custom 单列。全表 44 个 Family、103 个 Profile，与[账号存储和 ProviderType 的计数](#覆盖口径)分开。覆盖指逐项核对实现，未对 58 个绑定逐一发包。

**优先修复的原因。** 对比发现，同一份上游数据经过不同处理路径，可能改变下一次请求能否发出、发给哪个模型或何时重置额度。例如 Qoder 在外层多包一层 `body` 就可能把排队算成账号冷却，Codex 转换为 Chat 时可能沿用已被覆盖的推理档位，MiniMax 同一回执的展示与 Share 周期截止可相差 14 分钟。这些反例都有可重复的输入，因此优先修复。依赖真实套餐权益或站点策略才能判断的差异单列为待证项。

### 本轮交付

| 产品与入口 | 已落地的行为 | 仓内验证入口 |
| --- | --- | --- |
| Qoder | HTTP 和 SSE 都在限定字段内解析完整 JSON，最大深度 8，嵌套字符串累计 64 KiB。同一对象确定业务码与延时，分支冲突不拼接。排队只给重试提示，112 不刷新凭据，115 优先使用有效 Agent 重置 | [两种 App 的请求与后续可用性](../../src/proxy/forwarder/qoder_http_tests.rs) |
| Claude | 限流分类和额度记录共用逐窗校验。拒绝与低用量、允许与满额发生冲突时保留旧可信观测，独立有效窗口继续更新 | [响应头反例](../../src/proxy/claude_quota_headers.rs)及 [HTTP 和 SSE 账号记录](../../src/proxy/forwarder.rs) |
| Codex 协议 | 转换副本只查看 `input[]` 的直接更新，提取末次合法档位再执行目标约束。空档位忽略。未知档、同条冲突或无法表达的其他控制更新返回本地错误。原生 Responses 保留时间线 | [转换和业务字段隔离](../../src/proxy/transforms.rs)及 [原生线路](../../src/proxy/forwarder/codex_wire_tests.rs) |
| Kimi Code | 新旧字段共同约束开启、关闭、默认档和档位菜单。K3 仅在允许时默认 max。发送前核对目录上限，同义项冲突或超限不发生成请求 | [双协议选档](../../src/proxy/kimi.rs)及 [请求与实发日志](../../src/proxy/forwarder/kimi_r7_tests.rs) |
| GitHub Copilot | 同一行的端点求交，否定声明优先，上限取小。原生 Responses 保留并逐条检查更新。Interactions 专属模型仍只供诊断，Messages 单独核对非流式上限 | [目录](../../src/clients/oauth/copilot_models.rs)及 [端点、图片、工具和输出上限](../../src/proxy/forwarder/copilot_native_tests.rs) |
| Amazon Q | 选中的实时目录行带入输入类型和输出上限。未知、空列表与明确支持分开。auto 和指定 ID 使用相同准入，转换器补入的默认数不作为用户上限 | [分页](../../src/clients/oauth/amazon_q_runtime.rs)及 [发送前准入](../../src/proxy/providers/kiro/mod.rs) |
| Muse Web | 按当前轮最新气泡组合文本和属性。排除进度、否定、已恢复及其他资源，保留已提交任务的终态 | [纯文本](../../tests/muse_media_diagnosis.py)及 [任务存储](../../src/repository/muse_jobs.rs) |
| Muse Code | 终态交付与回执读取分离。同块和后续块采用相同规则。跳过注释、明确 ping 和空订阅占位，首个有效回执至多写一次。错误或新生成立即停止。保留 250 ms、32 KiB、64 块及 8 个读取者的限制 | [逐字节切分](../../src/proxy/muse.rs)及 [签名 Share](../../src/api/muse_share_tests.rs) |
| Ollama 设备和 Cloud Key | 按观测时间和读取时间过滤套餐月窗，session、weekly 独立到期。保留购买余额和原观测时间，管理端与 Share 同步撤下过期分项 | [两种认证](../../src/clients/ollama_cloud.rs)及 [余额过滤](../../src/domain/providers/ollama_cloud.rs) |
| MiniMax 两站 | 保留唯一 general。状态 2 仅在剩余为零时展示耗尽，状态 3 不展示周窗。只允许状态 1 且时间可信的周窗成为周期依据。时间冲突时保留用量 | [套餐解析与缓存](../../src/domain/providers/coding_plan.rs) |
| 智谱 GLM 两站 | 重置时间数字和数字字符串同义。重复周窗不授予共用周期，业务错误不刷新读数。分项到期、失败和迟到均在返回前核对 | [周期来源](../../src/domain/sharing/quota_cycle_source.rs)及 [状态投影](../../src/state.rs) |
| Gemini 及公共 HTTP | 五种目录协议只接受各自已支持的续页方式，出现错误数组或无法跟进的续页时放弃本次快照。Gemini 同方法重复行按有效最小上限发布，拒绝畸形上限 | [协议分页](../../src/api/providers/http_catalog.rs)及 [签名 List/Get](../../src/api/gemini_bound_catalog_tests.rs) |
| Kiro | 同行两套推理声明只能缩小权限，优先选用 output_config，公开实际字段，跨页不同字段不混授。目录 ID 保持精确匹配 | [目录与选档](../../src/clients/oauth/kiro_runtime.rs) |
| Trae 三类 | 国内 Raw 和 SOLO 拒绝失败或未完整读取的目录。图片别名以否定优先。国际 Raw 仍需显式透传或独立证据，不继承国内目录 | [抓取](../../src/clients/oauth/trae.rs)及 [预备请求和换绑](../../src/proxy/forwarder/trae_r7_tests.rs) |
| CodeBuddy 与 WorkBuddy | 国内和国际站统一检查目录错误及续页。11140 记录生成受限，11133 保留普通权限拒绝，均不推断永久封停 | [四组抓取](../../src/clients/oauth/codebuddy.rs)及 [活动和冷却](../../src/proxy/forwarder/buddy_r6_tests.rs) |
| OpenCode Zen | 核对文本资格、零价以及实际固定端点。兼容对象模态。模型和端点权限取交集，旧磁盘目录失效，重新获取后写入版本 4 | [目录、限制和重启](../../src/proxy/opencode_zen/catalog.rs) |
| 火山、Kimi Coding Key、MiMo 国内 | 火山只接受 Coding 动作返回的秒级截止。Kimi 额度接口精确区分 403 查询拒绝与认证错误。MiMo 保留个人积分周期并拒绝迟到的旧观测 | [查询客户端](../../src/clients/coding_plan_quota.rs)及 [解析与余额守恒](../../src/domain/providers/coding_plan.rs) |
| Grok | 记录同一 429 同时出现零秒延时与未来重置的次数。只使用固定维度和错误类别，不记录团队、模型 ID 或正文。保留账号冷却和最短一秒等待 | [分类](../../src/proxy/grok.rs)及 [连续限流](../../src/proxy/forwarder/grok_r6_tests.rs) |
| Devin | 在 UID 选择前处理档位更新，保留精确 UID 优先、缺档就近选择及 fast 隔离。日志分别记录请求档和实发档 | [签名选择、工具与结算](../../src/api/devin_tests.rs) |
| 百炼两站与 MiMo 新加坡 | 保留各自生成域、模型菜单及两轮工具历史，六个 App Profile 仍不查询额外额度 | [区域合同](../../src/domain/providers/registry.rs)、[全套餐工具续轮](../../src/proxy/provider_ops.rs)及 [零查询](../../src/state.rs) |

### 整体复核与验证

- 复查时另修了以下问题。Copilot 的原生更新须逐条受目录约束。Zen 工具选择取交集后显式空表不授予任何显式选项。套餐刷新等待者也须过滤刚到期的分项。GLM 的管理查询发现任一窗口到期即刷新，只读 Share 仍保留有效期内的其他资源。管理、生成和 Share 沿用原绑定与凭据代次，未新增存储写入入口。
- **保留的策略。** 额外消费与共享耗尽并存的 Claude 优先级、Grok 缩小冷却范围、Devin 关闭缺档时强制拒绝、Buddy 永久停用与变更生成身份等，仍需同产品、同站点的独立配对依据。没有新增这些权限或自动探测。Kiro 与 Amazon Q 不凭合成的 `disabled` 字段撤权。实验与历史入口维持原范围。
- **验证口径。** 以仓内单元测试、本机模拟上游、签名请求、临时存储及纯文本测试为准。58 个绑定是静态核对范围，未逐一实号验证。未运行浏览器、UI 自动化、部署测试或实号请求。参考仓当前断开的 Cursor/OmniRoute 链接仍限制外部来源漂移核验。

**集成复查记录**

- 首次全量回归暴露了 GLM 只读投影丢失未过期资源的问题。保留原有两站断言，增加相邻窗口分别跨期的回归，同时核对管理刷新、只读投影及陈旧缓存中的周期资格。
- 首轮 Codex WebSocket 回退用例未收到完成事件，独立复跑 5 次均通过。原测试先释放端口再发请求，并行时该端口可能被其他服务重用。用例改用保持绑定且不监听的套接字。生产环境的超时、重试和回退条件不变。
- Ollama 两种旧制窗口分别改为可选。已更新 TypeScript 类型和摘要读取，并从当前源码重建 Rust 嵌入的静态资源。与基线源码的独立构建比较，既有语言包变化来自先前已提交的源码。静态检查覆盖资源引用和脚本语法。
- 重新审查了 `state.rs` 的目录准入、业务时间过滤、管理缓存与只读投影。使用仓内 Phase 0 脚本更新写入清单及兼容读取证据。版本 4 的 Zen 规则另见[协议证据](protocol-evidence.md#opencode-zen-目录与缓存版本-4)，原历史文档和九条记录保持一致。

**修复后验收**

| 项目 | 结果 |
| --- | --- |
| Rust 全量 | `RUST_MIN_STACK=67108864 RUST_TEST_THREADS=6 cargo test --locked --no-fail-fast` 通过 5,443 项，失败 0 项。库 5,284 项、主程序 1 项、API 契约 156 项、Cursor 夹具和租约载荷契约各 1 项 |
| 单独复跑 | 全量默认忽略 18 项。其中 Amazon Q 在 1 MiB 进程预算下本地拒绝、Kiro 重复图片预处理各单独通过，其他 16 项未运行。GLM、Codex 及两项 Grok 回归并行复跑三轮，每轮 4 项均通过。以上复跑均不计入全量数字 |
| Rust 静态检查 | `cargo check --locked`、全目标 Clippy 零警告、`cargo fmt --check` 和覆盖 `include!` 的逐文件 rustfmt 均通过 |
| 后端与文档 | Node 审计 2,158 项通过，已含 6 项 Phase 0 检查。Muse 纯文本测试 4 项通过。覆盖、协议证据、套餐、网页会话、转换、写入清单及文档索引检查均通过 |
| 协议证据 | 13 个驱动共 242 项操作证据，含 233 项夹具和 9 项历史记录，实号 0 项。无新增实号结论 |
| 静态资源 | TypeScript 类型检查、Vite 构建、脚本语法及打包引用检查通过。保留浏览器兼容数据较旧和部分分块较大的构建提示 |

### 对比基线与原验收条件

下文“当前”“仍”“计划”等表述指 `bb2b02e47c8f` 的调研时点。复现数据和实施顺序原样保留，源码链接指向修订后的对应实现。修复后的行为见[本轮交付](#本轮交付)。

### 实施顺序

| 顺序 | 每次只处理一个产品或一条公共协议路径 | 决定能否合入的结果 |
| --- | --- | --- |
| P1 · 1 | Qoder → Claude | 同一排队事件换外层后重试时间与账号状态一致。矛盾的周窗不更新账号和 Share |
| P1 · 2 | Codex 协议转换 → Kimi Code → GitHub Copilot → Amazon Q | 末次档位到达最终请求。明确禁用或超限时生成请求为零。原生路径保持原义 |
| P1 · 3 | Muse Web → Muse Code | 任务不因否定句提前结束。相同事件顺序在不同分块下产生相同订阅观测 |
| P1 · 4 | Ollama 设备 → Cloud Key → MiniMax → 智谱 GLM | 到期分项不再显示为本期。冲突时间或业务失败不产生新的账号周期 |
| P2 · 5 | HTTP 目录从 Gemini 开始逐协议验证 → Kiro → Trae → CodeBuddy → WorkBuddy → Zen | 未读完的目录不刷新。同一能力的不同写法、同页或跨页顺序不改变可调用范围 |
| P2 · 6 | 火山 → Kimi Coding Key → MiMo 国内 → Grok → Devin | 时间单位、用量权限、跨期和策略选择可解释。无配对依据的策略只补诊断和回归 |
| P3 · 7 | 百炼两站、MiMo 新加坡及各产品标明的待证项 | 保持现有功能边界。获得相同产品、站点、身份、协议的独立依据后再决定是否改默认行为 |

下文用**回环**标记本机模拟上游经过 Server 入口的结果，用**函数**标记直接执行解析或转换的结果，用**源码**标记按调用关系推断的风险。合成输入验证实现对该形状的反应，未证明真实上游会发送它。优先级综合影响范围、证据和可独立验收性，不代表生产发生率。

### 限流范围

#### Qoder 的排队与订阅耗尽

**`qoder_cosy` · P1 · 函数。** `Qoder/qoder2api-hub/qoder_proxy.py:7974–8005` 有界读取 `body/message/error/data`。Server [HTTP 解析](../../src/proxy/qoder.rs#L42)会深入 `error/data`，并解一层 JSON 格式的 `message`。[SSE 解码](../../src/proxy/qoder.rs#L602)已拆外层 `body`，剩余差距集中在 HTTP 直返和再包一层的错误。固定外层 HTTP 429，无重试头，内层为 `{"code":10605,"isQueued":true,"retryAfterSeconds":30}`。

| 输入位置 | 当前分类与截止 | 对后续请求的影响 |
| --- | --- | --- |
| 根对象或 `message` 中的 JSON 字符串 | 排队 429，30 秒 | 无账号冷却 |
| `body` 对象或 `error.body` 中的 JSON 字符串 | 普通 429，60 秒 | 生成账号冷却截止时间 |
| 上一行外层改为 403 | 仍为 403 | 排队信号丢失。直接给内层时返回排队 429 |

[账号限流记录](../../src/proxy/providers/qoder/mod.rs#L395)以解析出的账号截止为准。调整[错误字段读取](../../src/proxy/qoder.rs#L208)时保留 8 层深度限制，给内嵌 JSON 设置累计字节上限，只解析约定位置的完整对象。同一事件内取业务码、排队状态与延时，禁止把不同分支的字段拼成一个结论。补外层泛化 `code="Error"`、内层 `115`，以及 `112/115` 与排队矛盾、过深、自由文本和损坏 JSON。冲突时不给出已确认排队或耗尽的结论。用 [HTTP 与 SSE 回归](../../src/proxy/forwarder/qoder_http_tests.rs)检查客户端状态、重试提示、账号实际截止和下一次同绑定调用。明确排队应返回 30 秒重试提示，账号冷却写入零次。`115` 仍优先有效 Agent 重置，`112` 不刷新身份，两者均不自动补发。

#### Claude 的限流判断与额度记录

**`claude_oauth` · P1 · 函数与源码。** `Claude/CLIProxyAPI/internal/runtime/executor/helps/claude_ratelimit.go:29,53,145` 先识别共享窗口的明确拒绝，再限制额外消费和分钟限流的例外。Server 已拦同名头重复且值互斥的情况。以下每个头只给一次，使用普通模型、429、空错误对象，固定 `anthropic-ratelimit-unified-7d-reset=1200`。

| `anthropic-ratelimit-unified-` 后的 `7d-status / 7d-utilization` | [限流分类](../../src/proxy/providers/claude/mod.rs#L284) | [额度解析](../../src/proxy/claude_quota_headers.rs#L73) |
| --- | --- | --- |
| `rejected / 0.30` 或 `allowed / 1` | 证据矛盾，精确模型 60 秒 | 仍产出 30% 或 100%，重置在 1,200 秒后 |
| `rejected / 1` | 共享窗口 1,200 秒 | 100%，1,200 秒后重置 |
| 同上再加 `overage-disabled-reason=blocked` | 请求权益拒绝，无冷却截止 | 仍产出该共享周窗 |

[转发器](../../src/proxy/forwarder.rs#L5032)先记录响应头，[记录函数](../../src/proxy/providers/claude/mod.rs#L22)会把周重置交给 `record_quota_window`。尚未在持久化层复现错误续期。把状态与利用率的相容性校验放在两条路径共用的逐窗判断中。冲突周窗不写入，不覆盖上一份可信观测，保留独立有效的 5 小时窗。测反向组合、重复头、成功响应、Fable 独立池、身份变更及主动查询晚到。额外消费与真实共享耗尽并存时的优先级列 P3，缺窗不扩大冷却。保留工具续轮、签名历史和强制工具的既有回归。

#### Grok 的重试提示

**`grok_oauth` · P2 · 策略。** `Grok/grok2api/backend/internal/infra/provider/cli/responses_compaction_test.go:138` 分别验证团队、模型、延时和禁止重试信号。`Grok/sub2api/backend/internal/service/openai_gateway_grok.go:185` 区分团队与模型限额和容量错误。Server [从结构化字段区分精确命中、不同和未知模型](../../src/proxy/grok.rs#L4985)，[单独计算重试时间](../../src/proxy/grok.rs#L5045)。请求剩余为 0、重置为 300 秒时，`Retry-After` 为 `0` 时解析截止为现在，最终下限为 1 秒，`-1` 或非法值采用 300 秒，`3` 采用 3 秒。[现有测试](../../src/proxy/forwarder/grok_r6_tests.rs#L537)明确要求零值走最短等待。

增加“零值与未来重置并存”的计数，区分请求、token、模型及容量信号。覆盖直返、流内错误、已有输出、禁止重试及短时间内连续限流。保持账号级冷却。只有同一团队和账号在同一窗口内有受限模型与其他模型的独立配对结果，才评估缩小范围。禁止记录原始团队标识或靠额外生成探测可用性。

### 请求控制与模型授权

#### Codex 中途切换推理档位

**`openai_oauth` 与 Codex 入口 · P1 · 函数。** `Codex/CLIProxyAPI/internal/runtime/executor/codex_executor_request.go:684` 只在不支持更新项的 SIWC 路径折叠档位，保留显式模型覆盖。`Codex/codex2api/proxy/openai_astra.go:70` 解析在用模式。桌面上游 `src-tauri/src/proxy/providers/codex.rs:739,752` 在转换前把末次有效档同步到顶层。Server [原生请求策略](../../src/proxy/codex_request_policy.rs#L36)已识别时间线，[转换分派](../../src/proxy/adapters.rs#L1312)下的 [Chat](../../src/proxy/transforms.rs#L2084) 与 [Messages](../../src/proxy/transforms.rs#L1495) 另读顶层。

复现时取 `model=claude-sonnet-4-6`、顶层 `reasoning.effort=low`，在 `input` 内依次放用户文本、带 `reasoning.effort` 的 `configuration_update`、仅带 `instructions` 的更新。第一条更新分别填 `high`、`none` 和 `low`。`extract_intent` 读到三个不同结果，Chat 的 `reasoning_effort`、Messages 和 Kiro 的 `output_config.effort` 三组均为 `low`。这是函数间的差异。[原生策略只对特定驱动启用](../../src/proxy/forwarder.rs#L3301)，尚未证明各驱动实发内容或请求日志都存在差异。

先按目标协议核对最终报文。无法原样表达时间线时，在转换副本上应用最后一个合法档位，再走目标模型的选档和准入。明确关闭不得恢复为旧档，无法表达的控制更新应在发送前明确拒绝。覆盖仅改档、混合修改、空值、未知档、模型强制覆盖、工具结果或 schema 中的同名字段。校验请求档与实际档的诊断。用[原生 HTTP、WebSocket 和 compact](../../src/proxy/forwarder/codex_wire_tests.rs)作对照，保留更新顺序、缓存 key、历史和预算，不改变顶层缓存提示默认策略。

#### Kimi Code 的可选、必选和关闭

**`kimi_code` · P1 · 函数。** `cli2api/internal/providers/kimi/catalog.go:28,125` 区分 `reasoning.type=only/both/none`，兼容 `supports_thinking_type`、`support_efforts` 和 `default_effort`。`CLIProxyAPI/internal/runtime/executor/kimi_thinking_replay.go` 另处理工具续轮。Server [模型能力](../../src/proxy/kimi_runtime/capabilities.rs#L34)已合并多个布尔字段和嵌套档位，但[生成前校验](../../src/proxy/kimi.rs#L200)还会遗漏以下约束。Claude 与 Codex 的 K3 分别验证。

| 目录声明与请求 | 当前规范化结果 | 计划验收 |
| --- | --- | --- |
| `reasoning.type=none`，请求省略思考 | 自动开启并填 `max` | 不自动开启，显式要求开启应在本地拒绝 |
| `reasoning.type=only`，显式 `thinking.type=disabled` | 保留关闭并成功返回 | 明确拒绝关闭，省略时只用合法默认档 |
| 旧字段声明 `both`，只支持并默认 `low` | 仍填 `max` | 在已证实的交集内用 `low`，无合法默认则要求明确选择 |
| `max_output_tokens=128`，请求 `max_tokens=2048` | 手工构造目录行后，Messages 保留 2048，Chat 改名后亦为 2048 | 128 通过，129 和 2048 拒绝，检查转换前后别名冲突 |

保留 `supports_reasoning=false` 已能拒绝的对照。分别表达能否开启、能否关闭和可用档位。缺声明继续兼容，矛盾声明不提升权限。管理、Share 和实际请求应取同一目录版本。保留设备、账号、模型隔离的工具历史，测试换号和旧请求失效。参考仓缺工具声明时默认支持的行为不作为授权依据。

#### GitHub Copilot 同一模型行的相互矛盾声明

**`github_copilot` · P1 · 函数。** `CLIProxyAPI/internal/auth/copilot/catalog.go:66` 和 `internal/runtime/executor/copilot_executor.go:83` 按端点、策略、席位和模型能力选路。`magpie/internal/provider/copilot_entitlement.go:33` 与 `internal/gateway/copilot_interactions.go:58` 分开处理权益和 Interactions。Server 已保守合并重复行，[单行解析](../../src/clients/oauth/copilot_models.rs#L345)却按字段优先顺序选值，[发包计划](../../src/state.rs#L2623)会消费这些值。

- 同一行顶层 `supported_endpoints=["/responses"]`，`capabilities` 内同名数组只有 `/interactions`，结果只取 Responses。交换两处内容后只取 Interactions。
- 同一 `capabilities.supports` 中 `tool_calls=true/tools=false`、`vision=true/image_input=false`，均读为支持。`capabilities.limits` 中 `max_output_tokens=8000`、`max_completion_tokens=2048`，读到 8000。

只对语义相同的已支持别名取交集、否定优先、上限取小值。无共同端点不得回退到旧 Chat，Interactions 专属行继续只供诊断。通用输出上限和 Messages 非流式上限分别处理。补畸形 `policy/billing`、缺声明、席位未知与明确不符、撤权和换令牌。用[推理准入](../../src/state/copilot_inference_tests.rs)和[原生协议](../../src/proxy/forwarder/copilot_native_tests.rs)验证 2048/2049、工具和图片，检查最终端点及调用数。

#### Amazon Q 与 Kiro 的独立目录

`Kiro/kiro.rs/src/kiro/endpoint/cli.rs` 和 `Codex/codex2api/proxy/kiro_upstream.go:71` 使用 `KIRO_CLI`，只能对照共享报文。Amazon Q 使用 `CLI`，保持产品、设备、区域、缓存、默认模型和刷新任务独立。本地没有专门的 Amazon Q 官方 CLI 实现可核对。

**`amazon_q_oauth` · P1 · 源码。** [目录](../../src/clients/oauth/amazon_q_runtime.rs#L755)读到 `tokenLimits.maxOutputTokens`、`supportedInputTypes` 和缓存声明，[模型列表](../../src/api/mod.rs#L2136)展示输出上限和输入类型。[选模](../../src/state.rs#L10338)却只返回 ID 和输入上限。[发送前](../../src/proxy/providers/kiro/mod.rs#L335)仅 Kiro 分支验证输出上限和图片。目录字段缺失和空数组当前都成为空向量。

让 Q 保留所选行的声明及来源，分别处理未知、显式空、仅文本和支持图片。针对明确限制校验用户显式上限及别名，避免把转换器补的默认值当成用户要求。用 `testAmazonQModelsUrl` 指向模拟目录，否则测试构建会跳过查询。两个 App 分别测 `auto` 与精确模型、上限前后、纯文本模型带图、换绑和分页失败。预期拒绝时 EventStream 生成请求为零。不可由本地缓存估算推导上游支持缓存。

**`kiro_oauth` · P2 · 函数。** `Kiro/kiro.rs/src/kiro/model/available_models.rs:30,58` 读取 `output_config` 枚举。Server [单行](../../src/clients/oauth/kiro_runtime.rs#L947)还支持 `reasoning`。同一 schema 的前者只有 `high`、后者只有 `low` 时只取 `high`，[跨行](../../src/clients/oauth/kiro_runtime.rs#L1097)却会校验字段是否相同。先确认两字段是否面向同一请求路径。分别固定单字段、相容、互斥、跨页、空枚举和费率矛盾样例。无法证明可互换时不合并权限，公开实际选用字段，沿用现有降档规则。两产品的行解析器都把 `" q "` 修剪成 `q`、保留合成的 `disabled=true` 行。补精确 ID 冲突和禁用声明的合同验证，未证实的字段不直接作为上游撤权依据。

#### Devin 显式关闭与缺档

**`devin_oauth` · P2 · 策略。** `Devin/CLIProxyAPI/internal/runtime/executor/helps/devin_models.go:107,242` 将变体和默认选择分开。Server [UID 选择](../../src/domain/devin/catalog.rs#L281)已公开映射。函数输入同组 `gpt-5-low/high` 时，显式 `off/none` 均取 `low`。加上 `gpt-5-none` 后，`minimal` 也会选到 `none`。只有基础 UID 时各档映射到基础 UID。现有就近策略会跨越开关边界。

先在[签名测试](../../src/api/devin_tests.rs)分开标记省略、显式关闭、就近档和精确 UID，核对 system 最后有效指令、Share 映射、实际 UID 和用量。普通、fast 通道及账号不得互借。缺少同产品的关闭语义与成本对照前保留现有默认值，P3 再决定显式关闭但无对应 UID 时是否拒绝。

### 目录与产品差异

#### Gemini 入口及共享 HTTP 目录

**P2 · 函数与源码。** `Gemini/` 没有单独的 AGENTS 指引。`Gemini/gemini-web2api/internal/server/{session,handlers}.go` 仅适合对照网页会话。原生计数和流式动作参见 `CLIProxyAPI/internal/runtime/executor/gemini_executor.go:180,370`，嵌入计量参见 `new-api/relay/channel/gemini/relay-gemini-native.go:57`。按[入口约束](../../src/domain/providers/gemini_ingress.rs#L24)，`gemini_api_key` 和 `custom_http` 的原生驱动允许生成、流式生成、计数、单次及批量嵌入。Custom 的非原生桥与 `muse_oauth` 仅允许前两种，`google_oauth` 不开放新建。

1. 在 [HTTP 分页解析](../../src/api/providers/http_catalog.rs#L32)给 `Gemini / ClaudeOAuth / Messages / OpenAi / Compatible` 各放一条合法模型，分别加 `pagination.nextCursor="p"`、`links.next="p"`、非空 `errors=[{"code":"expired"}]` 或 `nextPage=2`。20 个组合均返回 1 行、无下一页。对照 `error` 对象及 `success=false` 均被拒。与[单页校验](../../src/domain/providers/model_catalog.rs#L10)相比，错误数组和嵌套续页可能使半表看起来完整。
2. [跨页合并](../../src/api/providers/http_catalog.rs#L300)已处理禁用优先和方法冲突。两条同 ID、同方法、都启用的 Gemini 行若 `inputTokenLimit/outputTokenLimit` 不同，保留先到行。[Share 上限](../../src/api/models.rs#L250)可读到这组值。该项来自源码推演，尚未用签名 List/Get 复现。
3. 分离通用失败信号和协议专有游标。识别不支持的续页后返回不完整，禁止跟随返回的链接。保留 `nextPageToken`、`has_more/last_id` 和对应的 `after_id` 或 `after`、16 页、累计字节及请求截止限制。只对相同含义的有效上限取小值，畸形或不可比较时不发布冲突快照。用[签名目录测试](../../src/api/gemini_bound_catalog_tests.rs)交换 8192 与 2048 的顺序，检查 List/Get、动作、缓存时间及合法空表撤权，生成调用数为零。再测其他四种协议，Bedrock 单独按其规范回归。

#### Trae 的三种绑定

`Trae/trae2api-hub/trae_proxy.py:4257,7022,7073,8223` 展示多模态别名、SOLO 会话与参数例外、raw 分片及工具历史。参考的图片判断也会合并肯定值，不能据此证明冲突时允许发送。`llm_utils_chat`、原生任务和 `llm_raw_chat` 分开比较。

| Family | 本轮观测 | P2 交付与验收 |
| --- | --- | --- |
| `trae_raw_chat` | 函数给 [raw 目录](../../src/proxy/trae_runtime.rs#L1066)同一行 `multimodal=true` 和 `supportsImages=false`，结果为真。[请求构造](../../src/proxy/trae/raw.rs#L18)仅在明确为假时拦图 | 经确认指向同一能力的声明中否定优先。测别名、显式禁用、缺失、图片及历史工具结果，拒绝请求零发送，保留工具模拟显式开启条件 |
| `trae_solo` | [SOLO 证据](../../src/proxy/trae_runtime/sources.rs#L28)已用显式否定收窄图片能力。[会话及参数例外](trae-solo.md)按模型和函数独立生效 | 用相同冲突行作对照。分别测 24 小时到期、变更模型行、切换用户及函数，稳定会话与省略 `config_name` 默认关闭 |
| `trae_raw_chat_intl` | [管理参考列表](../../src/api/providers/model_menu.rs#L996)与[同账号同 App 验证](../../src/state/provider_model_menu.rs#L120)分离，缺实时目录证据 | 测同名国内模型、单侧验证成功、过期和换绑。保留[显式透传](../../src/proxy/forwarder/trae_r7_tests.rs#L171)，不凭它扩大可发现模型或继承国内的图片能力 |

给 raw 和 SOLO 解析器合法行混入 `success=false` 或 `has_more=true`，仍可读出行。先在[实际抓取层](../../src/clients/oauth/trae.rs#L946)补完整响应测试，保留[外层业务码检查](../../src/clients/oauth/trae.rs#L1609)。HTTP 客户端会拦截 `4011`，不能只看内部解析函数来判断是否发布。测试首帧与输出后错误均不换通道补发。

#### CodeBuddy 与 WorkBuddy

**`codebuddy_oauth`、`workbuddy_oauth` · P2。** 按 `CodeBuddy/AGENTS.md` 分别追踪三类实现。`workbuddy2api-hub/backend/wb_accounts.py:4582` 对 403/11140 持久停用。补充参考 `codebuddy-intl-cpa/workbuddy/account_warning.go:52` 区分生成受限和账单可用。`cli2api/internal/providers/workbuddy/{catalog,payload}.go` 核对 CLI 名单、推理和工具控制，`workbuddy-switch/crates/wb-switch-core/src/modules/official_usage.rs:403` 核对账单边界。`codebuddy2openai` 仅对照转换，`WorkBuddy-Daily` 仅对照国际登录来源。

- **限制范围。** [活动记录](../../src/proxy/codebuddy_runtime/activity.rs#L218)对 `11133`、`11140` 均记 `permission_denied`，无账号冷却，[现有测试](../../src/proxy/forwarder/buddy_r6_tests.rs#L288)固定该策略。建议只在可信生成错误内单列 `11140` 提醒，区分普通权限不足、用量不足和登录过期。核对已拒绝请求不补发，账单成功不自动清除生成警告。永久停用及恢复条件列 P3，禁止按本地化正文推断。
- **目录完整性。** [解析函数](../../src/proxy/codebuddy_runtime.rs#L478)对两产品国际站 `default-model` 混入 `error.code=400`、`success=false` 或 `has_more=true` 仍返回一行。国内两组同名样例因不在已审核文本名单被拒，不能据此断言国内行为。顶层 `code=400` 四组均拒绝。[抓取层](../../src/clients/oauth/codebuddy.rs#L1007)另有业务码校验。沿用[四组现有样例](../../src/proxy/codebuddy_runtime.rs#L2402)，国内用 `default/hy3`，国际用 `default-model/fast-model`，逐组验证错误、续页、完整空表和 CLI 名单缩减。
- **站点隔离。** CodeBuddy 国内控制与生成用 `copilot.tencent.com`，国际用 `www.codebuddy.ai`。WorkBuddy 国内从 `www.codebuddy.cn` 到 `copilot.tencent.com`，国际用 `www.workbuddy.ai`。保留[生成 CLI 2.142.0 与只读对照](codebuddy-oauth.md)的分离，逐组测身份、gzip、工具两轮、截断、满页账单去重与缺口。只读版本更新不自动升级生成身份。

#### OpenCode Zen 的免费文本资格

**`opencode_zen` · P2 · 函数。** `OpenCode/zen-gate/internal/lane/catalog.go:333,412` 支持对象型 `input_modalities[].supported_inputs.max_context_length.value` 和 `output_modalities[].max_length.value`。给 [Server 解析器](../../src/proxy/opencode_zen/catalog.rs#L848)一条输入输出价格都为零的 `model-free`，省略 `type`，分别声明 `modalities.output=["image"]` 或 `task=embedding`，两行均未给出不可用原因。对照 `type=embedding` 正确拒绝。顶层 `capabilities.tools.supported=false` 能关闭工具，放到已识别的 `api.chat-completions.capabilities` 下仍读为支持。

先确定选中的固定端点，再合并该端点和模型级约束。兼容字符串与对象模态，排除明确无文本输出的行。测零价但非文本、未知价格、有图输入且有文本输出、工具显式否定、老版快照重启。升级时重验或丢弃缺少判定依据的磁盘记录。保持原价格规则、固定域、512 行及 1 MiB 上限，不自动切到付费渠道。

### 两种 Muse 订阅

#### Muse Web 的任务终结

**`muse_web` · P1 · 函数。** `Muse/muse2api/engine.py:2155` 单独判断额度和进度，说明同轮可能先到进度气泡再到视频。Server [诊断](../../src/clients/muse_web/browser.py#L216)已有否定和恢复规则，[多气泡处理](../../src/clients/muse_web/browser.py#L307)拼接全部新文本，再取末条错误码。直接执行纯文本函数得到以下结果。

| 当前轮输入 | 当前分类 | 期望 |
| --- | --- | --- |
| `No video quota was exhausted.`、`The video limit was reached. It has been reset.`、`Your daily API quota is exhausted.` | 三例均为 429 | 否定、已恢复、其他资源均不判视频额度耗尽 |
| `视频生成没有失败。`、`视频生成并未失败。` | 两例均为 422 | 继续查询 |
| 先 `Still generating`，末条 `Failed` 带独立属性 `video_weekly_budget_exhausted` | 未判错，去掉首条后为 429 | 前一条进度不遮蔽本轮最终可信错误码 |

轮询还要求文案稳定、没有新附件等条件，函数结果只说明[任务结束或释放继续查询](../../src/proxy/forwarder/muse_web.rs#L744)的潜在风险。按气泡和先后顺序判断，保留旧轮过滤，正文提到的码不能充当服务端属性。把上表补入[纯文本测试](../../tests/muse_media_diagnosis.py)，在[任务存储](../../src/repository/muse_jobs.rs)验证迟到附件、取消、恢复、重启、明确失败和真正耗尽。已提交任务只能继续查询，提交数始终为 1。

#### Muse Code 的订阅尾帧

**`muse_oauth` · P1 · 签名回环。** `Muse/CLIProxyAPI/internal/runtime/executor/meta_executor_stream.go:152` 和 `meta_executor_test.go:1884` 检查不同位置的订阅事件不会泄露。Server 还要更新账号额度。[主循环](../../src/proxy/muse.rs#L665)先扫描当前批次的回执，[后台读取](../../src/proxy/muse.rs#L534)遇到首个有数据的非订阅事件即退出。相同事件顺序会因分块得到不同结果。

扩展[签名 Share 样例](../../src/api/muse_share_tests.rs#L163)，向 Codex `/v1/responses` 依次发 `response.completed`、`event: ping` 携带 `{"type":"ping"}`、两条 `response.subscription_usage`。终态后隔 80 毫秒发送下一块，首条周用量递增以辨认上次值，第二条固定 91%。收到回复 450 毫秒后读取同一账号。

| 请求 | ping 与终态同块，回执稍后到达 | ping 移至后续块，回执仍在其后 |
| --- | --- | --- |
| 非流式 | 首条 17%，读到 17% | 首条 18%，仍读到 17% |
| 流式 | 首条 19%，读到 19% | 首条 20%，仍读到 19% |

整组追加复测 3 次结果一致。每例 HTTP 200、生成 1 次，正文正常，未透出私有套餐名和回执。未确认实号会产生该心跳。计划让两条读取路径使用相同的尾帧规则，仅越过明确无害的心跳和注释，损坏事件、错误或新的生成内容停止读取。改用同值、全新状态、任意字节切分作正式回归，覆盖三个 App、取消、超时、换号和重复回执。终态立即交付，首个有效回执至多写入一次，保持 250 毫秒、32 KiB、64 块、进程内 8 并发上限，不重放、不重复结算。

### 余额与套餐周期

#### Ollama 设备与 Cloud Key

**`ollama_device`、`ollama_cloud` · P1 · 函数。** 官方 `Ollama/ollama/server/cloud_proxy.go:426` 是设备逐请求签名依据，`Ollama/ollama/docs/api/balance.mdx` 明确 UTC 月窗为 `[from, until)`。Key 走 Bearer。`Ollama/ollacloud/internal/server/routes.go` 和 CLIProxyAPI 的 `openai_compat_executor.go` 只提供通用转发对照。sub2api 的 `backend/internal/service/ollama_cloud_usage.go` 依赖额外网页会话。9router 当前检出依赖旧 `limits`，另查本地提交 `17427458f` 的 `open-sse/services/usage/misc.js:136` 才有余额回退。保持 Server 直接读取[官方余额](../../src/clients/ollama_cloud.rs#L652)，不额外采集 Cookie。

在 `2027-01-01T00:00:00Z` 前 1 秒写入套餐内余额 25 美元、总额 100 美元、购买余额 10 美元。组合执行[缓存读取](../../src/domain/providers/ollama_cloud.rs#L399)和 [Share 投影](../../src/state.rs#L2808)，结束前 0.5 秒、恰好结束、结束后 1 秒都得到 `ok`、已用 75%。[读取入口](../../src/state.rs#L10762)按观测新鲜度筛选，缓存仍新鲜时也可能已经跨期。

按业务时间和缓存时效同时筛选。到达 `until` 即撤下旧月窗，旧制 session 与 weekly 按自己的 `resets_at` 分别退场，独立保留有效分项及观测时间。测未来起点、年付月窗、刚好到期、刷新失败、429、认证拒绝、撤销和同主体换钥。设备与 Key 各测一遍，再测并发。继续按已核实用户分别限制用量和余额各每分钟 10 次，凭据与快照独立，购买余额不折为百分比。

#### 十个静态 Coding Plan

[套餐清单](../../assets/contract/coding-plan-registry-manifest.json)有 20 个 App Profile，14 个有额度适配器，6 个保持 `unavailable`。Claude 全走 Messages，Codex 的 Chat 与 Responses 分别验收。[上轮区域与模型表](#静态套餐)供对照，当前额度状态以下表和 Registry 为准。

| Family | Codex 与本地参考 | 本轮结论及计划 |
| --- | --- | --- |
| `minimax_cn`、`minimax_global` | Responses。`9router/open-sse/services/usage/minimax.js:162,217` 和 桌面上游 `src-tauri/src/services/coding_plan.rs:740` | **P1**。前者列模型桶，后者只取通用桶。Server 保留唯一 `general`，不累加模型桶。国内、国际分测倒计时与绝对时间冲突、周状态、缺桶、双桶和错误包 |
| `zhipu_glm_cn`、`zhipu_glm_global` | Chat。`9router/open-sse/services/usage/glm.js:53` 将重置字段转数值 | **P1**。已分积分与 token。统一两条路径对数字字符串的校验。国内、国际分别验证 5 小时、7 天、重复周窗和多资源。多个周窗不授予共同周期，保留各自的显示项 |
| `volcengine_coding_plan` | Responses。`magpie/internal/provider/volcengine_usage.go:414` 按套餐动作读额度 | **P2**。只用专用 AK/SK 和 `GetCodingPlanUsage`。秒值作正例，毫秒值作异常输入。核实合同后统一接受或拒绝。AFP 调用数为零 |
| `kimi_coding_api_key` | Chat。`9router/open-sse/services/usage/kimi.js:33,57` 以 OAuth 为例区分认证与查询权限 | **P2**。[额度客户端](../../src/clients/coding_plan_quota.rs#L341)将 401、403 同归认证。用 Key 专属样例核实 `permission_denied`，区分无法查额度和推理失效。保留仅首次目录请求获 [404/405/501](../../src/api/providers/http_catalog.rs#L216) 时允许的回退。空表、403 或截断均不得扩大授权。与 OAuth 同名模型隔离 |
| `xiaomi_mimo_token_plan` | Responses。桌面上游 `src-tauri/src/services/coding_plan.rs:1015` 的专属积分周期 | **P2**。[国内实现](../../src/domain/providers/coding_plan.rs#L778)已有 `tp-`、UTC、积分守恒和跨期保护，用作到期对照。补年付、补偿积分、前期回执晚到和无专属 Key 时零查询，不造周重置 |
| `xiaomi_mimo_token_plan_sgp` | Responses。国内接口仅供字段比对 | **P3**。新加坡无该站专属额度证据，保持不可查，不访问国区端点 |
| `bailian_coding_plan_cn`、`bailian_coding_plan_global` | Chat。`9router/open-sse/providers/registry/{alicode,alicode-intl}.js` 分地区 | **P3**。分别核对 `coding.dashscope.aliyuncs.com` 和 `coding-intl.dashscope.aliyuncs.com`、模型差集及工具两轮。两站额外额度请求均为零。`Qwen/Qwen2API` 的网页会话不能证明百炼套餐权益 |

#### 同一回执的展示时间与账号周期

**函数片段验证。** 固定 `t=1800000000000` 毫秒。分别从 [GLM](../../src/domain/providers/coding_plan.rs#L834)、[MiniMax](../../src/domain/providers/coding_plan.rs#L943)、[火山](../../src/domain/providers/coding_plan.rs#L1127)和[账号周期来源](../../src/domain/sharing/quota_cycle_source.rs#L482)提取有关函数一起运行。当前展示解析和周期提取会各自读原始 JSON。[Share 使用缓存中的周期观测](../../src/state.rs#L22163)，此处未执行授权、写库或结算，未证实已有用户的额度被错误重置。

| 最小输入，均带有效用量 | 展示层周窗 | `account_reset_window` |
| --- | --- | --- |
| MiniMax 唯一 `general`，周状态 1，`weekly_remains_time=60000`，`weekly_end_time=t+60000` | `t+60s` | `t+60s` |
| 只改 `weekly_end_time=t+900000` | `t+60s` | `t+900s` |
| 恢复一致时间，周状态用字符串 `"1"` | `t+60s` | 无 |
| 周状态 2、剩余 0%，或状态 3、剩余 100% | 两例均只剩 5 小时窗 | 均无 |
| GLM 唯一 `CREDIT_LIMIT`，`unit=6, number=1`，`nextResetTime=t+60000` 分别用数字、数字字符串 | 都为 `t+60s` | 数字有，字符串无 |
| 火山 `QuotaUsage` 的 `Level=weekly`，`ResetTimestamp` 分别用同一时刻的秒、毫秒 | 都为 `t+60s` | 秒有，毫秒无 |

- **先区分耗尽和无周限额。** 桌面上游 `src-tauri/src/services/coding_plan.rs:787,3384` 明确测试状态 2 仍展示已用完，状态 3 不展示。[Server](../../src/domain/providers/coding_plan.rs#L1006)只接受状态 1。先为两站补同形样例，状态 2 与剩余 0% 一致时保留周窗。若与正剩余量冲突，标为无法确认。仅凭耗尽不授予自动重置。
- **再统一时间解析。** 每个产品只解析一次资源、状态、单位、起止时间与可信程度。展示和账号周期从同一结果派生。时间明显矛盾时保留可信用量、撤下不确定的重置时刻，不建立或续接周期。需容忍传输延迟时先用配对样例确定精度。单位以产品合同为准，火山当前只确认秒值。验收时比较 `t+59s`、`t+60s`、`t+61s`，覆盖重复周窗、过期缓存、晚回、重绑及已有历史周期。
- **错误不得刷新成功时间。** 在模拟 HTTP 成功的响应体中给 GLM、MiniMax 的合法用量各混入 `error.code=403`，两个解析函数都返回窗口。`success=false` 时 GLM 拒绝，MiniMax 仍返回窗口。实际 HTTP 401/403 在[状态分类](../../src/clients/coding_plan_quota.rs#L341)已拦截。各产品分别验证错误对象、业务码、有效零用量及空响应。错误不得产生新鲜读数或周期，缓存按现有认证和过期规则处理。

### 对照组与历史边界

除上述 29 个订阅 Family 外，Registry 还有 9 个可新建的其他 Family、6 个历史 Family。另有 4 个隐藏实验 Web Session Profile。以下条目用于确认公共改动没有改变凭据、协议及产品边界。

| 范围 | 对照与回归边界 |
| --- | --- |
| `anthropic_api_key`、`openai_api_key`、`gemini_api_key`、`custom_http` | [公共 HTTP](../../src/api/providers/http_catalog.rs#L241)按对应协议回归分页、超时和固定目标。校验原始 API Key 或 Bearer 方式，禁止套用订阅的 OAuth 刷新、档位限制和历史清理 |
| `aws_bedrock_aksk`、`aws_bedrock_api_key` | LiteLLM `litellm/llms/bedrock/chat/converse_transformation.py:1895` 与 [Server](../../src/proxy/bedrock.rs#L88)都核对 5 分钟和 1 小时明细之和。保留不同凭据、区域、EventStream、未知 TTL 与总量不符回归 |
| `nvidia`、`openrouter`、`deepseek_api` | LiteLLM `litellm/llms/{nvidia_nim,openrouter,deepseek}/chat/transformation.py` 分别提供模型参数差集、推理档位与工具历史对照。NVIDIA 使用 Chat，OpenRouter 走 Messages / Responses，DeepSeek 独立 Key 走 Messages / Chat。只在同协议验证，禁止将其他端点的推理占位或档位别名全局化 |
| Grok Web、Perplexity Web | `9router/open-sse/executors/{grok-web,perplexity-web}.js` 对照[网页会话](../../src/proxy/web_session.rs#L107)。维持隐藏、固定域、独立 Cookie、静态文字模型与估算用量，校验终态和截断。与 Grok OAuth、Muse Web 隔离 |
| `google_oauth`、`cursor_oauth`、`cursor_api_key`、`antigravity_oauth`、`antigravity_cli` | [Cursor](cursor.md) 推荐的 `Cursor/OmniRoute` 本地链接失效。Antigravity 目录的 CLIProxyAPI 和 `Antigravity-Manager/src-tauri/src/proxy/upstream/client.rs` 仅作历史对照。保留旧配置、退役响应、历史用量和手动迁移，不恢复 Gemini CLI、Cursor、[Antigravity 或 Agy](antigravity-oauth.md) |
| `deepseek_account` | 遵循[网页账号归档决定](deepseek-web.md)。旧的已启用 Share 收到显式请求时仍可能访问网页服务。保留历史数据，不安排新增、恢复、主动探测或实号测试。归档不影响独立 API Key |

### 验收与证据

1. **按产品交付。** 先把上面的最小输入和正例变成仓内独立测试，再改对应的解析、转换或投影，最后跑两个 App 的签名请求和管理读取。按实际绑定增减入口，Claude OAuth 只验 Claude，Muse Code 增验 Gemini。公共路径修改逐驱动检查。每次记录最终模型、实际请求次数、拒绝原因、观测时间和结算次数。
2. **核对完整生命周期。** 目录依次给完整、失败、合法空表、恢复，再换身份并让旧请求晚回。失败不延长新鲜期，撤权后旧预备请求不能出站。流式与整包都测工具两轮、取消、截断、真实终态和用量只记一次。同一绑定不跨账号、产品、协议或站点补发。诊断只存有限枚举和计数，不存密钥、账号标识、正文或订阅原文。
3. **逐项回退。** 解析器回退时失效由错误判定产生的快照，重新取得完整证据。控制项无法表达时在本地拒绝。尾帧读取可单独撤回，保留成功终态和已提交任务。周期出现歧义时停止发布该重置依据，保留历史已用量，不追溯重算。通过 `state.rs` 域方法处理异步写入、代次及持久化，保持 Registry 权威和模块依赖方向。
4. **收尾复核。** 按[协议证据](protocol-evidence.md)、[覆盖矩阵](coverage.md)和[仓库约定](../../AGENTS.md)重查每项。改动状态写入源时复核写入并重新生成证据。离线回归、静态审计、授权实号证据分开记录。无独立依据的能力不启用。外部项目只做本次只读对照，测试、构建和运行均不依赖它们。

**修复前的基线验证。** 在 `bb2b02e47c8f` 的隔离副本上跑过 36 项现有 Rust 后端定向测试和 2 组 Python 纯文本测试，均通过。另有 18 项临时 Rust 观测、9 组套餐解析组合和额外文本反例。临时观测用于记录现状，未合入测试，当时的预期与复现结果分开列出。默认线程栈下 Gemini 签名样例和 Muse 扩展样例出现栈溢出，分别用 32 MiB 和 64 MiB 测试线程栈复跑。最终以 `RUST_MIN_STACK=67108864` 复验 36 项定向测试，全部通过。未做全量 Rust、UI 自动化、部署或真实账号测试。`audit-provider-coverage`、`audit-provider-conformance-evidence`、`audit-coding-plan-registry`、`audit-web-session-registry`、`audit-transform-coverage` 的 `--check` 均通过。操作证据审计覆盖 13 个驱动的 242 项，233 项夹具、9 项历史、0 项实号。

**参考版本。** 路径相对 `/data/projects/proxy`，按各产品目录的 `AGENTS.md` 选择，软链接按实际仓库去重，本轮核对了 24 个本地仓库的提交。Copilot、Kimi、Amazon Q 无同名目录，分别按上文的同协议实现和证据缺口处理。对照[上轮参考快照](#本轮参考快照)逐仓核对本地提交，差异如下。未拉取或运行外仓，`sub2api` 与 `9router` 工作树中未提交的文件不作依据。未完成需要 OmniRoute 检出的全量来源漂移检查。

| 项目 | 本轮版本和用途 |
| --- | --- |
| 桌面上游 | `8bd49eb5993`。其中 `faaabf99e`、`866a655f7` 涉及 Codex 末次档位与转换。另查 MiniMax 周状态测试和 MiMo 积分 |
| `magpie` | `0ec85c5b46e`。核对 Copilot 席位、Interactions 与火山时间单位 |
| `CodeBuddy/codebuddy-intl-cpa` | 补充 `3006120c3af` 的生成受限诊断 |
| 其余参考 | 本地 HEAD 沿用上轮表中提交。Ollama 另只读比对 `9router 17427458f` 与 `sub2api b87e26728` 两个本地 Git 对象，未切换工作树 |

---

## 上轮实施与复查

**2026-12-26 · `da64970febf1` 至 `bb2b02e47c8f`。** 以下保留上轮已交付的改动、当时的复查结果及修复前的对照。上轮覆盖 29 个可新建订阅 Family 的 58 个 App 绑定，另核对 Gemini、其他 Key、实验能力及历史兼容。新的待办和优先级见[当前增强计划](#当前增强计划)。

[实施结果](#实施结果) · [整体复查](#整体复查) · [调研基线](#调研基线与原验收条件) · [覆盖口径](#覆盖口径) · [验证记录](#本轮验证与复查方法) · [参考版本](#本轮参考快照)

### 实施结果

表内数量按 Family 和 App 绑定统计。相同上游的不同凭据仍分别验收。具体输入和原始差距见[基线对比](#调研基线与原验收条件)，协议证据等级见[证据记录](protocol-evidence.md)。

| 产品 | Family / 绑定 | 已落地行为与验证位置 |
| --- | --- | --- |
| GitHub Copilot | 1 / 2 | [目录读取](../../src/clients/oauth/copilot_models.rs)拒绝错误空表、未完分页、互斥数组和坏 ID。合法空表撤权，重复项拒绝优先。未知席位显示未经核实。仅支持 Interactions 的行只出现在管理诊断，推理返回 400。[席位和发包复核](../../src/state/copilot_inference_tests.rs) |
| Kimi Code OAuth | 1 / 2 | [统一能力声明](../../src/proxy/kimi_runtime/capabilities.rs)，工具双字段取保守值，区分缺失、显式关闭与 K3 省略默认。管理、Share、发包共用判断。撤权、换设备、换号及缓存替换后不复用旧准入。[最终请求](../../src/proxy/kimi.rs) |
| Amazon Q Developer | 1 / 2 | [按 CLI 的分页规则](../../src/clients/oauth/amazon_q_runtime.rs)核对重复描述、精确默认模型、游标和 16 页上限。冲突不发布。 |
| Kiro | 1 / 2 | [首页与后页](../../src/clients/oauth/kiro_runtime.rs)统一取能力交集和较小窗口，冲突费率撤回。管理与 Share 提供 `reasoningEffortPolicy`，请求记录区分所请求档位与实际准备档位，保留现有降档策略。 |
| OpenCode Zen | 1 / 2 | [公开免费目录](../../src/proxy/opencode_zen/catalog.rs)区分错误与合法空表，覆盖冷启动、磁盘快照、并发更新和过期。故障不能延长旧目录有效期。 |
| Qoder | 1 / 2 | [错误解析](../../src/proxy/qoder.rs)及[HTTP 与 SSE](../../src/proxy/forwarder/qoder_http_tests.rs)共用截止时间。排队为临时 429，不写账号冷却、不补发。订阅限额优先未来的 Agent 重置时间，再用有效响应头和正文延时，缺省 60 秒，限制在 1 秒到 24 小时。 |
| Grok | 1 / 2 | [429 观测](../../src/proxy/grok.rs)只保留有限类别、是否精确命中模型和重置来源。未核实同账号其他模型可用前，维持原账号冷却。 |
| Claude | 1 / 1 | [额度头](../../src/proxy/claude_quota_headers.rs)互斥时不写入不可信窗口，仅短暂限制精确模型。缺窗不扩大判定。补充[两轮工具、签名历史与强制工具](../../src/proxy/claude_oauth.rs)对照。 |
| Muse Code | 1 / 3 | [终态与订阅回执](../../src/proxy/muse.rs)分开处理。先交付终态，后台读取上限为 250 毫秒、32 KiB、64 块、进程内 8 并发。首条有效回执受身份代次和观察时间保护，不追加生成或结算。[签名回环](../../src/api/muse_share_tests.rs) |
| Muse Web | 1 / 2 | [媒体诊断](../../src/clients/muse_web/browser.py)排除否定、疑问、转述、进度和恢复，只采信当前答复中的确定错误。已提交任务中断后重开仍只提交一次。[纯文本样例](../../tests/muse_media_diagnosis.py)及[任务存储](../../src/repository/muse_jobs.rs) |
| Codex OAuth | 1 / 2 | [显式 compact](codex-oauth.md)保留调用方的 `prompt_cache_key`，省略时不代填。以 [HTTP 和 WebSocket 报文](../../src/proxy/forwarder/codex_wire_tests.rs)及转换测试核对历史、预算和终态。顶层提示默认行为未改。 |
| Trae SOLO、国内与国际 raw chat | 3 / 6 | [SOLO 配对证据](trae-solo.md)分别控制省略 `config_name` 和稳定会话，默认关闭。稳定会话隔离 Share、用户、会话、模型与函数。两种 raw 工具历史均要求显式模拟，国际目录验证过期不再授予可见性。 |
| CodeBuddy、WorkBuddy | 2 / 4 | [只读客户端对照](codebuddy-oauth.md)更新到 CLI 2.191.9、国内 Desktop 5.13.2、国际 Desktop 5.13.4。生成身份仍为各自 CLI 2.142.0。四种产品站点组合验满页账单，区分首末观测、缺口和未核实区间。 |
| Devin | 1 / 2 | [模型选择说明](../../src/domain/devin/catalog.rs)在管理与 Share 公开默认 UID、默认档位、选择来源和档位映射。显式变体优先。保留原有省略策略。[签名回归](../../src/api/devin_tests.rs) |
| Ollama 设备、Cloud Key | 2 / 4 | [已核实主体的请求预算](../../src/clients/ollama_cloud/limits.rs)按用量、余额分别共享每分钟 10 次与 429 截止。凭据和缓存仍隔离。先核实身份，再查用量及余额。Share 使用实际展示项的观测时间，保留过期提示。 |
| Kimi Coding Key | 1 / 2 | [独立目录](../../src/api/providers/http_catalog.rs)只在首次请求获 404、405 或 501 时允许内置范围。认证失败、限流、服务错误、空表和分页截断都不会扩大权限。 |
| 智谱国内、国际 | 2 / 4 | [额度窗口](../../src/domain/providers/coding_plan.rs)分离积分和 token，明确 5 小时才标 5 小时。管理与 Share 使用同一绑定的有效读数。多个周窗不产生共用重置。 |
| 百炼国内、国际 | 2 / 4 | 各站使用自己的固定地址和协议。无已验证的套餐额度端点，保持 `unavailable`，不额外访问控制台。 |
| MiniMax 国内、国际 | 2 / 4 | 两站均只采用唯一 `general`，仅模型桶时说明原因，不合计重叠的额度。 |
| 火山 Coding | 1 / 2 | [独立 AK/SK](../../src/clients/coding_plan_quota.rs)只签 `GetCodingPlanUsage`。移除 AFP 额度和[周重置来源](../../src/domain/sharing/quota_cycle_source.rs)，不改历史结算。 |
| MiMo 国内、新加坡 | 2 / 4 | 按[官方个人版说明](https://mimo.mi.com/docs/zh-CN/api/asset/credits-get)接入国内 `tp-` Key，用总积分、已用和剩余相互校验。无时区按 UTC，跨期撤回快照。新加坡无额外请求。 |

**其他入口。** [Gemini](../../src/api/gemini_bound_catalog_tests.rs)两个原生 Profile 的签名 List/Get 不再随禁用行顺序改变。单选桥拒绝重复 index 或借另一候选的正文结束，原生多选保留。覆盖审计从 Registry、账号归属和入口夹具导出 Muse 的两项生成能力。Gemini 入口已计入相应绑定，不另计 Family。

**其他凭据。** [20 个套餐 Profile 的回归](../../src/proxy/provider_ops/static_r5_tests.rs)与[26 个静态 Profile 的冻结合同](../../assets/contract/r5-static-profiles.json)口径不同。[Bedrock](../../src/proxy/bedrock.rs)只在明细 TTL 全部可识别、求和无溢出且等于缓存写入总数时拆 5 分钟与 1 小时。AK/SK 用本地构造和响应解析，Bearer 使用回环。NVIDIA、独立 DeepSeek API、OpenRouter、通用 Key 和隐藏网页会话沿用各自协议。Cursor、Gemini CLI、Antigravity、Agy 保留历史兼容。归档的 DeepSeek 网页账号不恢复。

### 整体复查

- **撤权和轮换。** Kimi 在实际发送前再次核对目录实例，旧请求在同名模型重新出现后仍失效。Ollama 在身份查询返回后核对当前绑定和刷新任务，换钥及删除重建时旧凭据只发出身份查询。认证拒绝和设备不符均阻止后续查询。
- **额度与同步。** 静态套餐写缓存前在同一 Provider 读锁内复核版本、凭据代次和运行指纹。GLM 仅同步带资源范围的新鲜窗口，重置及过期时更新 Share，未设置账号阻断、账号百分比或用户结算。MiMo 非专属 Key 在本地返回 `source=contract`。Ollama 购买余额没有分母，不生成百分比。
- **终态与重试。** Muse Code 跨块收到空订阅对象后继续找首条有效回执。Muse Web 重新区分“尚未生成”与明确失败。Qoder 遇非正毫秒提示后继续读取有效的 `Retry-After`。Trae 关闭工具模拟时，含历史工具结果的请求不再出站。
- **仍需独立实证。** 未取得真实绑定的新配对回执。Grok 精确模型局部冷却、Claude 缺窗扩大判断、Codex 默认删除顶层提示、Buddy 生成身份升级和 Devin 默认档调整保持原策略。Trae 两项开关要有各自有效配对摘要。Copilot Interactions 仍不可推理。百炼两站和 MiMo 新加坡未接额度。不得将本轮模拟通过数记入实号成功数。

### 调研基线与原验收条件

以下优先级、表格中“当前”“本轮返回”和原始观测均指 `da64970febf1` 的调研快照。保留修复前的复现条件和参考项目。仓内源码链接指向修改后的对应位置，复现旧行为须检出基线。上轮修复见[实施结果](#实施结果)，后续差距和优先级见[当前增强计划](#当前增强计划)。12 月 20 日及更早记录在文末单独保留。

| 顺序 | 用户可见的风险 | 首个可独立合入的改动 | 依据 |
| --- | --- | --- | --- |
| P1 · 1 | 同一目录换一下顺序，模型可见性或能力随之变化。错误空表也可能被当作账号撤权 | 先补合成响应样例，再分别修 Copilot、Kimi、Amazon Q、Gemini 和 Zen 的读取器，统一 Kiro 首页与后续页规则 | [目录与准入](#目录与准入) |
| P1 · 2 | Qoder 的重试提示与本地封锁时间不一致。Grok 的局部限额可能影响其他模型 | 先统一 Qoder 的重试时间，区分排队与订阅耗尽。Grok、Claude 收集到足以判定范围的证据后再改冷却策略 | [排队与限流](#排队与限流) |
| P1 · 3 | Muse Web 把“尚未用完”判成耗尽，已提交任务可能提前终结 | 修正诊断、验证任务能否继续查询。Muse Code 的订阅尾帧单独处理 | [Muse 两条链路](#muse-两条链路) |
| P1 · 4 | 火山 Coding 绑定可能显示 Agent Plan 的额度。GLM 可能标错单位和时长 | 把查询动作、窗口归属与具体套餐对齐，先查清使用这些值的展示和计量路径 | [静态套餐](#静态套餐) |
| P2 · 5 | Codex 缓存提示、Trae SOLO 参数、Buddy 版本和推理档位存在兼容差异 | 先做出站对照。一项差异一个回归，逐项决定启用范围 | [请求和工具往返](#请求和工具往返) |
| P2 / P3 · 6 | 设备和 Key 共用限额，部分套餐还缺官方查询或真实订阅回执 | 补 Ollama 限流协调、MiMo 国区额度验证和各产品必要的实号验收 | [Ollama 两种凭据](#ollama-两种凭据) · [交付与验收](#交付与验收) |

### 覆盖口径

- **按订阅分组计数。** [Web 订阅分组](../../web-src/src/server/providers/bundles/familyCatalog.ts#L40) 列了 30 个 Family。逐一检查 [Registry](../../assets/contract/provider-registry.json) 中各分组的凭据 Profile，排除 `hidden / existing_only` 的 `family.google_oauth`，得到 **29 个可新建 Family、58 个 App 绑定**。其中 16 个托管账号类型、Ollama 两种凭据、Zen 和 10 个静态 Coding Plan。正文用 Family ID 时省略 `family.` 前缀。两种 Ollama 共用 `ollama_cloud`，Kimi OAuth 和 Kimi Coding Key 各自独立。Zen 在订阅菜单内，使用公开免费通道。
- **按存储的账号类型复核。** [账号清单](../../src/domain/accounts/managers.rs#L1164) 有 24 项。[凭据归属](../../src/domain/accounts/managers.rs#L1319) 对应 16 个在用托管类型（含 Muse Web 会话）、4 个静态兼容类型、1 个归档网页账号和 3 个只读类型。托管不等于 OAuth。`ollama_cloud`、`aws_bedrock`、`nvidia`、`deepseek_api` 的实际凭据归 Provider。另有 [产品要求](../../assets/contract/server-provider-requirements.json) 的 32 个 ProviderType、49 个声明组合，分母不同。
- **按入口验收。** Claude OAuth 只接 Claude。Muse OAuth 覆盖 Claude、Codex、Gemini。其余可新建订阅 Family 各有 Claude、Codex 两个 App。Chat 和 Responses 是同一 App 下的不同协议。某个共享转换器支持 Gemini 格式，不能据此给该账号增加 Gemini 入口。
- **区分证据。** “回环”表示调用 Server 现有路径并使用本机模拟上游。“函数”表示直接执行解析器、分类器或构造器。“源码”表示核对调用和分支。“待证”表示尚缺相同账号产品、模型和协议的真实回执。本轮合成输入用于验证出错时的行为，不能据此估计线上发生率。所有比较都限于一个明确绑定的账号，保留原产品、站点、授权代次、配额归属及取消语义。

### 目录与准入

模型是否可用取决于目录完整性、账号准入、固定或透传策略和发包前复核。本轮在目录读取阶段发现多处差异。可参照本仓 [Grok 的错误对象、嵌套续页、重复与撤权处理](../../src/clients/oauth/grok_models.rs#L840)、[Buddy 的业务码和 CLI 名单交集](../../src/proxy/codebuddy_runtime.rs#L478) 及 [HTTP 分页预算](../../src/api/providers/http_catalog.rs#L257)。各协议保留自己的游标、额度和冲突规则。

#### GitHub Copilot · `github_copilot`

CLIProxyAPI 的 `internal/auth/copilot/catalog.go` 和 `sdk/cliproxy/copilot_catalogs.go` 将账号及凭据版本绑定到刷新任务，`copilot_executor.go` 据模型端点选路。magpie 的 `internal/provider/copilot_entitlement.go` 对照席位，`internal/gateway/copilot_interactions.go` 独立处理 Interactions。Server 已隔离 GitHub 凭据和短期推理令牌，按域、可信 origin、身份及两代令牌缓存，校验已知套餐和声明端点，原生优先走 Messages、Responses 或 Chat。[账号过滤](../../src/clients/oauth/copilot_models/resident.rs#L76) · [原生协议及回归](../../src/proxy/forwarder/copilot_native_tests.rs)

**回环。** HTTP 200 下，[读取器](../../src/clients/oauth/copilot_models.rs#L259) 对五个响应分别得到以下结果。错误或部分数据经过这一层后已经丢失失败标记，缓存层无法再辨认。该实验停在抓取结果，没有模拟生产席位撤权。

| 响应摘要 | 本轮返回 | 期望 |
| --- | --- | --- |
| `{"data":[]}` | 成功，0 项 | 保持权威空表 |
| `{"error":{"code":"temporary"},"data":[]}` | 成功，0 项 | 发现失败，保留错误分类 |
| `{"data":[{"id":"gpt-test"}],"has_more":true}` | 成功，1 项 | 标为未读完 |
| `{"data":[{"id":"gpt-test"},{}]}` | 成功，1 项 | 区分合法非模型行与损坏数据，未证明可忽略的坏行阻止发布 |
| `{"items":[]}` | 失败 | 保持失败 |

**实施。** 在构造 `FetchedCopilotModels` 前校验外层和行结构，继续让同 ID 的禁用、矛盾策略优先。用“完整 → 故障 → 完整空表 → 换席位”验证缓存时间、可见列表、预备请求失效和实际发送次数。`allows_tier(None)` 当前放行未知套餐，属于已有兼容策略。补无套餐、明确不符、升级和降级四例，未知时单独标明未经套餐核实。Interactions 专属模型先列出不可调用原因，待端点、工具续轮和计量有独立证据后再讨论接入。

#### Kimi OAuth · `kimi_code`

cli2api 的 `internal/providers/kimi/catalog.go` 解析 `supports_tool_use`、输入模态及默认推理档，CLIProxyAPI 的 `kimi_executor.go`、`kimi_thinking_replay.go` 处理历史思考和工具续轮。Server 已按账号和用户隔离历史，支持 K3 别名、固定目标、显式关闭及省略档位的区别。[目录](../../src/proxy/kimi_runtime.rs#L390) · [固定策略与发包](../../src/proxy/kimi.rs#L58) · [Share 描述](../../src/api/mod.rs#L2644)

- **函数。** `data=["k3"]` 加顶层 `has_more=true` 会报不完整。分别改放 `pagination.nextCursor="p"` 和 `links.next="p"` 均成功返回一行。两个启用的 `k3` 行只改变 `context_length`，`8192 → 2048` 保留 8192，倒序保留 2048。现有禁用优先逻辑仍有效。
- **源码。** Share 读 `supports_tools`，参考客户端另读 `supports_tool_use`。`finalize_with_models` 取准入行的 ID 后按模型规范化请求，未将这行的全部能力传给规范化器。缺字段不能推断工具可用。目录向用户报告的默认档与本地省略时实发的档位要分别保留。
- **实施。** 补嵌套续页及重复行能力比较，未审查的续页只报不完整，不跟随返回 URL。将两种工具字段、显式图片否定和档位声明归一后同时供管理预览、Share 和发包复核。先对明确冲突返回可解释错误。验证禁用优先、缺失保持未知、同名不同上下文、旧快照不可授权新模型、K3 省略与显式请求、两轮工具历史不跨用户。静态 Key 单独验收。

#### Amazon Q Developer · `amazon_q_oauth` 与 Kiro · `kiro_oauth`

`Kiro/kiro.rs/src/kiro/endpoint/cli.rs` 的注释提到 Amazon Q for CLI，但该实现和 `Codex/codex2api/proxy/kiro_upstream.go` 都写入 `KIRO_CLI`。它们只能用来对照共享消息。当前目录没有独立的 Amazon Q 官方 CLI 检出。Server 的 [Amazon Q 目录](../../src/clients/oauth/amazon_q_runtime.rs#L540) 使用 `CLI`、独立区域与设备授权，[Kiro 目录](../../src/clients/oauth/kiro_runtime.rs#L771) 另有产品身份和模型能力。保留独立的账号、权限和缓存。

- **Amazon Q 回环。** 两页同一 `modelId=a`、同一默认模型，`supportsPromptCache` 先真后假得到真，先假后真得到假。两组各取 2 页，目录均标为新鲜。单页返回数值 `nextToken=123` 时发 1 次并发布为完整目录。根因是 [首次出现即收录，游标只取字符串](../../src/clients/oauth/amazon_q_runtime.rs#L646)。冲突时首行可能高估或低估能力。
- **Kiro 源码。** Kiro 最多取 32 页。其 [合并逻辑](../../src/clients/oauth/kiro_runtime.rs#L906) 对第 1 页重复行做保守合并，对后页不同描述直接报错。相同记录落在不同分页位置会改变结论。`kiro.rs/src/kiro/model/available_models.rs` 的费率及 effort 枚举已在本仓落地，Server 还区分 `reasoning` 与 `output_config`。`src/anthropic/converter.rs` 的历史 ToolSearch 引用在本仓也有[现轮与历史分开校验](../../src/proxy/kiro.rs#L1882)，Amazon Q 对不支持的引用在发送前拒绝。
- **实施。** 对两个产品分别定义重复行等价条件。同一组行在首页、第二页、跨页和逆序下应有相同准入结果。能力冲突不得取并集，冲突的默认模型、非字符串或重复游标均不得刷新成功时间。Amazon Q 维持 16 页上限、精确默认模型和同账号并发刷新合并。Kiro 用现有保守规则处理兼容差异，测输入模态、窗口、费率、推理字段和被撤销的预备请求。
- **Kiro 函数。** 合成允许档 `[low, medium]` 时，[发包控制](../../src/proxy/kiro/model.rs#L268) 将 `high`、`max` 都映到 `medium`，`low` 保持原档。[转发器](../../src/proxy/forwarder.rs#L30671) 已写 requested/effective。下一步在选择、诊断和 Share 中解释降档原因，验收缺枚举、显式禁用和完全不能映射时的结果。暂不改变已有档位策略。

#### Gemini · 入口、模型目录与候选结束条件

`Gemini/gemini-web2api/internal/server/{session,handlers}.go` 维护网页 Cookie 与多轮会话，适用范围限于会话生命周期。原生请求另查 CLIProxyAPI `internal/runtime/executor/gemini_executor.go:201,569` 的动作路径和流式用量，以及 new-api `relay/channel/gemini/relay-gemini-native.go` 的嵌入计量。Server 应按 [实际入口](../../src/domain/providers/gemini_ingress.rs#L24) 区分四种绑定。

| Profile 与驱动 | 支持范围 | 重点检查 |
| --- | --- | --- |
| `gemini.google_api_key`、`gemini.custom_http` 绑定 `http.gemini_native` | 生成、流式生成、计数、单次和批量嵌入 | List/Get 只展示模型声明与驱动允许的交集。验证固定目标对 URL、正文及批量子项的改写、嵌入用量只记一次 |
| Custom 绑定 Messages、Chat 或 Responses | 生成与流式生成 | 计数和嵌入在出站前拒绝。工具结果、图片和收尾用量按各桥接协议验证 |
| `gemini.muse_oauth` 绑定 `oauth.muse_responses` | 实验性，生成与流式生成 | 复用 Muse Code 的账号准入与用量处理。不能从 Gemini 原生能力推导额外动作 |

- **目录回环。** 复用 [签名 Share 分页样例](../../src/api/gemini_bound_catalog_tests.rs#L3)，两页各给 `models/text` 声明 `generateContent`，只在其中一页加 `disabled=true`。两个原生 Profile 的表现一致。禁用行在第一页时模型消失，在第二页时模型仍可见。全程未发生成请求。[读取器](../../src/api/providers/http_catalog.rs#L306) 对已见 ID 只比较[方法集合](../../src/api/providers/gemini_catalog.rs#L36)，最后对首行做启用过滤。应把显式禁用纳入判定，冲突时两个顺序都不能增加可用模型。补同页重复、跨页重复、方法乱序但等价、方法冲突、第二页失败及 List/Get 一致性测试。
- **候选函数。** [终态校验](../../src/proxy/gemini_semantics.rs#L241) 要求所有候选结束，整包至少有可交付内容或拒答。单个空 `STOP` 失败，另一个候选带正文时空 `STOP` 随整包成功。同一帧重复 index、第一项带正文，第二项另带正文和 `STOP` 时也成功。先记录单帧重复和混合空候选在原生转发、单选桥接中的差别，避免用别的 index 的内容补齐选中项。保留跨帧合法增量、明确安全拦截、仅用量尾帧和续写检查点。是否一律拒绝同帧重复待协议样本确认。
- **覆盖审计。** [生成脚本](../../scripts/audit/audit-provider-coverage.mjs#L230) 仍写死 Gemini 只有 Google Key 与 Custom，另将 16 个在用托管类型统称 native OAuth。`--check` 能检查生成结果一致，却未发现与入口和 Muse Web 凭据类型的矛盾。改为从 Registry 和凭据归属派生，增测允许 Muse 两种动作、禁止其计数与嵌入、历史 Profile 不可新建，再重生成覆盖文档。

#### OpenCode Zen · `opencode_zen`

按目录指引只选 `OpenCode/zen-gate/internal/lane/catalog.go:54,412,455` 对照 `/zen/v1/models`、免费 ID 与模态声明。Server 的 [价格判断](../../src/proxy/opencode_zen/catalog.rs#L634)、[固定端点](../../src/proxy/opencode_zen/catalog.rs#L716) 和[错误分类](../../src/proxy/opencode_zen/errors.rs) 已区分付费、未知和免费通道拒绝。价格、模态声明和免密实际可用性各需独立证据。

- **函数。** [抓取](../../src/proxy/opencode_zen/catalog.rs#L987) 在 HTTP 成功后把 JSON 传给 [parse_catalog](../../src/proxy/opencode_zen/catalog.rs#L794)。合法 `data=[]` 与 `data=[]` 同时带 `error.code=unavailable` 均成功返回 0 行。一条有效免费模型分别附 `has_more=true` 与 `success=false`，均成功返回 1 行。
- **实施。** 先检查失败标志、错误对象和非终页信号，再校验每一行。合法空表仍立即撤回。故障不得把空表或截断表写成新快照。用冷启动、并发强刷、重启读盘及超过 8 分钟和 24 小时两道时限验证，失败不得延长新鲜期或开启新能力。保留 512 行、1 MiB 上限和固定出站地址，校验免费变付费、通道拒绝、限流及断流均不触发改走付费渠道。

### 排队与限流

#### Qoder · `qoder_cosy`

`Qoder/qoder2api-hub/qoder_proxy.py:7928–8128,9912` 和 `tests/_test_issue189_qoder_0612.py` 将桌面端 0.6.12 出现的 `10605`、`isQueued`、`retryAfterSeconds` 与排队状态、结束请求分开处理。Server 还覆盖 Global/CN OAuth、Global PAT 和短效 job 凭据。[错误解析](../../src/proxy/qoder.rs#L36) 已区分 `112` 权益拒绝与 `115` Agent 限额。[重试提示](../../src/proxy/qoder.rs#L69) 和[账号截止时间](../../src/proxy/providers/qoder/mod.rs#L395) 分两处计算，Agent reset 与 HTTP 头的取值顺序也不同。

**回环。** 扩展 [Qoder HTTP 样例](../../src/proxy/forwarder/qoder_http_tests.rs#L3520)，HTTP 200 的 SSE 内嵌错误带 `{"code":10605,"isQueued":true,"queueType":"p4","retryAfterSeconds":30}`。下表的提示是转发器错误中的重试秒数，尚未验证外层客户端收到的响应头。

| 内嵌错误 | 转发器观察值 | 对绑定账号的影响 |
| --- | --- | --- |
| 400，数字码 | 400，通用错误 | 无冷却 |
| 403，字符串码 `"10605"` | 403，通用错误 | 无冷却 |
| 429，数字码 | 429，提示 1 秒 | 冷却约 60 秒 |
| 对照组 `115`，重置约 60 秒 | 429，提示 60 秒 | 冷却约 60 秒 |

每例只发一次生成请求，没有刷新凭据，其他账号未受影响。**先统一重试时间。** 解析结构化信号后只计算一次有界截止时间，客户端提示、状态写入和后续准入均读取同一决定。补 HTTP 直返、SSE 包裹、已输出首帧、负数、超大值、头与正文冲突、普通错误文本中出现数字和 `112/115` 的回归。无可信队列归属时仅返回临时繁忙，不把排队计作订阅耗尽。首帧后只结束本流，取消释放资源。每种授权渠道分别确认队列码和倒计时含义前，不接入轮询或结束接口，不自动重发生成。

#### Grok · `grok_oauth`

`Grok/grok2api/backend/internal/infra/provider/cli/normalize.go:77` 对 Unified 2.0.15 的有效工具补默认 `auto`。Server [已适配该行为](../../src/proxy/grok.rs#L2487)，[默认 1.0.13 与可选 Unified](../../src/domain/grok_cli.rs#L17) 仍需分别回归。参考的 `console/dashboard_quota.go` 属控制台产品。sub2api `backend/internal/service/{grok_model_quota_block,grok_team_rate_limit,openai_gateway_grok}.go` 分别处理明确点名模型的免费额度和团队限制。

- **源码。** [429 入口](../../src/proxy/forwarder.rs#L23550) 按实际发送凭据校验后[写入绑定账号](../../src/state.rs#L16583)。[已有测试](../../src/proxy/forwarder/grok_r6_tests.rs#L409) 覆盖多窗口、旧凭据、跨 Share 的真实账号限额和短暂 5xx。若上游只限模型 A，模型 B 也可能受影响。尚缺本产品可稳定识别的局部限额样本。
- **实施。** 先只记录能否明确匹配实际出站模型、额度类别和重置来源。确认同一账号 A 受限而 B 可用后，按账号实例、身份代次和精确模型增加局部冷却。未知范围维持原判，账号耗尽依旧约束两个 Share。排除从错误自由文本推断其他模型、团队和相邻账号。验收 A/B、两个 Share、旧令牌晚回、过期和冲突 `Retry-After`、5xx、HTTP 与 WebSocket 工具续轮，均不得改写模型权限或重发已交付内容。

#### Claude · `claude_oauth`

CLIProxyAPI `internal/runtime/executor/claude_executor_request.go:422` 按模型与思考模式决定是否允许绑定历史思考块。Server 已有 [Claude 5.6 请求约束](../../src/proxy/claude_compat.rs#L126)、[OAuth 历史块处理](../../src/proxy/claude_oauth.rs#L477)、[目录发现](../../src/api/providers/model_menu.rs#L1102) 和[配额头解析](../../src/proxy/claude_quota_headers.rs#L103)。本仓只对匹配条件的签名或脱敏思考块补充前缀不匹配策略，尊重调用方显式设置。应保留这一点，用两轮工具调用分别测前缀不变、工具清单变化、强制工具和显式错误策略。

CLIProxyAPI `internal/runtime/executor/helps/claude_ratelimit.go:53,145` 对部分缺失的额度窗口和明确的分钟级限流允许例外。Server 更依赖显式窗口状态，因此短暂冷却后可能再次尝试已耗尽的独立额度。

- **函数。** 给 [429 分类器](../../src/proxy/providers/claude/mod.rs#L285) 一个 Fable 请求，`7d=allowed`、`7d_oi=rejected` 且后者 3600 秒重置。缺 5h 时精确模型冷却 60 秒，补 `5h=allowed` 后 Fable 池冷却 3600 秒，改为 `5h=rejected` 且 1200 秒重置后共享窗口冷却 1200 秒。
- **实施。** 保留缺窗时的保守判定。增加相同与互斥的重复头、无状态但有使用率、仅分钟限流、否定句、组织权限拒绝和额度外消费拒绝测试。分别采集两档套餐的窗口拒绝、同一身份其他模型成功与恢复时间。只有窄条件与恢复时间一致才扩大判断范围。检查跨 Share 的共享限额、Fable 与普通模型隔离，额度刷新不能覆盖新授权。

### Muse 两条链路

#### Muse Code · `muse_oauth`

CLIProxyAPI `internal/auth/meta/meta.go` 与 `internal/runtime/executor/meta_executor{,_stream,_terminal_disconnect_test}.go` 可对照设备授权、换取推理凭据、隐藏订阅事件和终态后断线。Server 的[授权客户端](../../src/clients/oauth/muse.rs)和[签名 Share 测试](../../src/api/muse_share_tests.rs#L97)已限制发往推理端的密钥与续期。这里的差距出现在两个 SSE 事件跨读取批次时。

**回环。** 用同一 `/v1/responses` 非流式请求和模拟上游 SSE，先发 `response.completed`，再发 `response.subscription_usage`，后者周已用 17%、300 分钟窗口已用 45%。分两个全新状态测试，响应结束后等 250 ms 读取账号。

| 上游交付方式 | 下游与计量 | 账号 `quota_percent` |
| --- | --- | --- |
| 同一批 | 200，5 token，1 次发送，无订阅套餐名 | `Some(17.0)` |
| 第二帧延后 80 ms | 200，5 token，1 次发送，无订阅套餐名 | `None` |

[当前实现](../../src/proxy/muse.rs#L595) 有意先扫本批订阅事件，遇终态就退出。这保护了结束延迟，代价是迟到的观测可能缺失。实施时保持生成结果立即交付，优先评估独立的额度刷新能否补齐。确需读取迟到回执时，按时间、字节和并发给后台读取设上限，账户代次变化或取消时退出。补回执先到、同批、跨批、重复、永不抵达、终态后断线和流式三种 App 测试。缺回执保留上次观测时间，成功不翻转、计费一次、订阅原文不传给下游。

#### Muse Web · `muse_web`

`Muse/muse2api/engine.py:2126,2154` 分开识别周额度耗尽、进度、否定、疑问和已恢复。直接调用 [media_diagnosis](../../src/clients/muse_web/browser.py#L216) 得到以下 11 个结果。没有启动浏览器或发起媒体生成。

| 文本 | 当前函数输出 | 验收 |
| --- | --- | --- |
| `Video limit reached`、`本周视频生成额度已耗尽` | 均为 429 | 保留肯定耗尽 |
| `Video limit not reached`、`Video limit reached?`、`视频额度尚未用完` | 均为 429 | 三例均不能结束任务 |
| `You've reached your weekly video generation limit.`、`video_weekly_budget_exhausted` | 均无诊断 | 分别补肯定周限额和受信错误码的解析，排除引用他人话语 |
| `Video limit has reset`、`Video quota restored`、`Video limit reached. Still generating.`、`视频额度已恢复` | 均无诊断 | 保持可等待 |

**影响与修复。** [页面轮询](../../src/clients/muse_web/browser.py#L498) 还要求新回复、没有新附件或海报、文案稳定计数至少 5 次。命中后[已提交任务](../../src/proxy/forwarder/muse_web.rs#L745)的耗尽错误走 `finish`，其他暂态可走 `release_resume`。因此优先排除否定、疑问、恢复及进度，再采用结构化业务码与明确的耗尽陈述。增加多气泡、先文字后附件、旧轮残留、繁忙、重启、取消和最终拒绝的作业测试。同一个任务只能提交一次，继续查询仍能取回稍后到达的成品。

### 请求和工具往返

#### Codex · `openai_oauth`（ProviderType `codex_oauth`）

- **缓存提示。** `Codex/codex2api/proxy/{prompt_cache_hints_test.go:10,responses_compatibility.go,translator.go:1454}` 对 OAuth 的 HTTP、WebSocket 和 compact 同时去除顶层与协议项的显式断点，保留 `prompt_cache_key`、业务文本和工具参数。普通 OpenAI 中转保留调用方提示。Server 有[顶层清单](../../src/proxy/forwarder.rs#L34867)、[项级处理](../../src/proxy/forwarder.rs#L35406)和[明确保留顶层断点的测试](../../src/proxy/forwarder.rs#L52890)。
- **回环。** 在 [签名 Share 样例](../../src/proxy/forwarder/codex_wire_tests.rs#L64)上给两个入口都传入 `prompt_cache_options` 与 `prompt_cache_breakpoint`，值均为 `{"mode":"explicit"}`，另给 `prompt_cache_key="caller:key"`。`/v1/responses` 的出站体保留两项顶层提示，消息项的断点消失。`/v1/chat/completions` 转换后两项顶层提示都消失。两路 key 均保留，各生成一次，模拟上游均返回 200。该差异没有证明真实上游会报 400。
- **实施。** 先对同账号、模型与客户端版本做有无顶层提示的配对验证。证实不兼容后只改 OAuth 的规范化边界，连同旧断言一起更新。覆盖 Responses HTTP、WebSocket、compact、Chat 和 Claude 转换入口。断言二次规范化幂等，工具参数、schema 同名业务键、未知内容、普通 HTTP 代理以及显式缓存 key 原样保留。
- **长轮次与终态。** CLIProxyAPI `internal/runtime/executor/helps/codex_persistent.go` 检查完整历史、SDK 已给预算和工具续轮。Server [已有清单与预算准入](../../src/proxy/codex_models.rs#L615)。补仅有 `previous_response_id`、完整历史回放、工具续轮、重连及计数不重置预算的测试。CLIProxyAPI `sdk/api/handlers/openai/openai_responses_handlers.go` 在 `2dcb868ce` 修复终态头覆盖正文类型，Server [拒绝冲突](../../src/proxy/responses_transport.rs#L406)。保留严格判定，补伪终态、已交付 ID 后中断及用量只结算一次的负例。

#### Trae · 三种绑定分别验收

`Trae/trae2api-hub/trae_proxy.py:154,187,222,7022,7082`、`test_solo_chat_streaming.py` 和 `trae_v5.py:158` 已比目录评估时多了按模型选择函数、部分 SOLO 参数例外、稳定会话、独立任务接口与图片处理。上游 `create_agent_task` 和 `llm_utils_chat` 的生命周期不同。只拿后者对照 Server 的 SOLO 请求。

| 绑定 | Server 已有约束与差距 | 下一步和通过条件 |
| --- | --- | --- |
| `trae_solo` | [构造函数](../../src/proxy/trae.rs#L47)输入合成的已准入能力 `solo_agent_remote`、模型 `deepseek-v4.1-flash-1214` 和一条文本消息，仍写同名 `config_name`，没有自动产生 `session_id`。参考在这条 SOLO 路径对该 ID 省略前者，记录过 4001。实验只覆盖构造器 | 同账号、模型、函数和目录行下分别验证参数有无、两轮会话 ID 稳定性与缓存用量。确认后把例外绑定到[有效期 24 小时的操作员证据](../../src/domain/trae/evidence.rs#L85)。不同用户、Share、账号代次不能共用会话。功能变更或到期立即撤回 |
| `trae_raw_chat` | 国内版[精确目录](../../src/proxy/trae_runtime.rs#L1008)与 [raw 请求](../../src/proxy/trae/raw.rs#L8)分离。工具需显式开启模拟，工具历史转成文本。参考的原生任务工具能力无法直接复用 | 测大小写、目录缺失、图片、模拟开关、分片参数、并行调用及错误回填。模拟关闭时带工具的请求不能产生上游流量。开启也不宣称原生支持 |
| `trae_raw_chat_intl` | 国际版管理参考列表与[已验证 Share 列表](../../src/api/providers/model_menu.rs#L1301)分离。后者依赖同账号、同 App、[有效期内的成功测试](../../src/state/provider_model_menu.rs#L120)。[显式透传](../../src/proxy/forwarder/trae_r7_tests.rs#L171)允许未列出的合法模型 | 对照同名国内模型、Claude/Codex 分别成功、24 小时过期、重绑和清空目录。显式透传不能直接增加可发现权限，旧证据不能跨 App 生效 |

[业务错误](../../src/domain/trae/failure.rs#L71) 已将 4001 分为请求错误、4011 分为限流。三条路径分别测 HTTP 错误、SSE 首帧及输出后错误，禁止自动跨协议补发。示例模型属于 Trae 上游，和已归档的 DeepSeek 网页账号无关。

#### CodeBuddy · `codebuddy_oauth` 与 WorkBuddy · `workbuddy_oauth`

`CodeBuddy/AGENTS.md` 的部分旧索引已拆分。当前 `workbuddy2api-hub/backend/wb_identity.py:74–95` 记录 CLI 2.191.9、Desktop 国内 5.13.2、国际 5.13.4。`wb_classic_upstream.py:470` 按身份和协议决定 gzip 与 `cache_retention=long`，`wb_classic_sse.py:275` 检查截断工具参数。cli2api `internal/providers/workbuddy/{catalog,mapping,client,sse}.go` 提供独立目录、别名和分帧对照。`codebuddy2openai/converter.py` 与 `WorkBuddy-Daily/workbuddy_intl_daily.py` 只补转换与国际站登录线索。

Server [两个产品的生成身份](../../src/domain/codebuddy.rs#L163)均为各自的 CLI 2.142.0，[对照身份](../../src/domain/codebuddy.rs#L216)只读同站配置。登录、控制、推理和账单分别核对，不能把对照目录并入授权。下表按 [产品与站点路由](../../src/domain/codebuddy.rs#L251) 列出四个独立的验证对象。

| 产品和站点 | 控制 → 推理 | 只读对照 | 风险最高的验证 |
| --- | --- | --- | --- |
| CodeBuddy 国内 | `copilot.tencent.com` → 同域 | CLI 2.191.3 | 与国内账单域区分，确认 CLI 名单收缩时旧模型撤回 |
| CodeBuddy 国际 | `www.codebuddy.ai` → 同域 | CLI 2.191.3 | 同一模型的站点别名、图片和推理档，禁止借用国内凭据 |
| WorkBuddy 国内 | `www.codebuddy.cn` → `copilot.tencent.com` | Desktop 5.13.1 | 与 CodeBuddy 共用生成主机时，产品凭据、客户端身份、目录和账单仍独立 |
| WorkBuddy 国际 | `www.workbuddy.ai` → 同域 | Desktop 5.12.5 | `workbuddy-ai` 登录来源、续期、模型别名与工具参数完整性分开验证 |

1. 先采同产品同站点下的只读差异。再逐项验证版本、压缩和缓存字段对 Chat 首帧、工具两轮、终态与计量的影响。保留 [CLI 名单与能力交集](../../src/proxy/codebuddy_runtime.rs#L478)、[工具约束](../../src/proxy/codebuddy/tool_contract.rs#L152)及[完整结束条件](../../src/proxy/codebuddy.rs#L648)。截断 JSON、缺结束原因、业务拒绝均不得补成功。仅未知的认证失败走原有同绑定刷新。
2. `workbuddy-switch/crates/wb-switch-core/src/modules/{oauth,credits,official_usage}.rs` 指出 3000 行时服务端可能同时截断 total。Server [已有分窗、去重和 partial](../../src/clients/oauth/codebuddy.rs#L1596)。优先验证四种绑定的满页、重复边界、相同时间戳不推进、缺少去重标识及套餐积分对账。明细不全要显示覆盖区间和缺口，不能用目录推算额度或把 partial 计作完整消费。

#### Devin · `devin_oauth`

CLIProxyAPI `internal/runtime/executor/devin_executor.go:474` 和 `helps/devin_models.go:107,281` 保留 Claude 会话中的推理档位指令，GPT-5 系列同时提供 none 和 low 时倾向默认 low。Server [已读取最后一个有效 system 指令](../../src/proxy/devin/request.rs#L324)，[选择 UID](../../src/proxy/devin/request.rs#L718)时显式变体优先。[目录](../../src/domain/devin/catalog.rs#L136) 在没有基础 UID 时先找 high，显式档位按同一通道就近选择，等距取低档。[计量上下文](../../src/proxy/forwarder/devin.rs#L294) 已记录请求档和实际档。

**源码推演。** 只列出 none、low、high 的同一 GPT-5 组，省略档位时两边可能分别发 low 和 high，成本与首段延迟可能不同。先让管理预览和 Share 能解释默认来源与实际 UID，再以省略、显式关闭、最新 system 指令、显式 UID、缺档、普通与 fast 两通道、目录撤回做矩阵。比较同订阅的实发 UID、延迟和用量。保留精确选模、禁止跨通道借档和策略拒绝不重试，暂不改默认档。

### Ollama 两种凭据

`Ollama/ollama/server/cloud_proxy.go:427` 是设备登录后逐请求签名的首选依据。官方 `docs/api/balance.mdx:72`、`docs/api/cloud-usage.mdx:252` 分别规定每位用户每分钟 10 次，跨设备与 Key 共享，推荐每分钟查询一次。团队共享余额，默认用量只查本人。两个接口各有明示的限制，不能由此推导推理接口也有相同限制。

| 绑定 | 参考和 Server 的交集 | 应保留的边界 |
| --- | --- | --- |
| `ollama_device` | [设备授权与签名](../../src/domain/providers/ollama_device.rs#L96)覆盖最终 URI 和请求方法，核验账号后启用。9router 的 `ollama-local.js` 依赖已登录的本机实例 | 测撤销、换账号、同一设备重启、请求路径变化、旧设备回执晚到。不能自动换成 Key |
| `ollama_cloud` | API Key 用 Bearer。sub2api `backend/internal/service/{openai_gateway_ollama_cloud_cc_reasoning,ollama_cloud_usage}.go` 有推理和用量对照，9router `open-sse/providers/registry/ollama.js` 用原生 Chat，`open-sse/services/usage/misc.js` 依赖旧 limits。ollacloud `internal/server/routes.go` 和 CLIProxyAPI `openai_compat_executor.go` 提供通用密钥代理 | Server 的 [Chat 桥接](../../src/proxy/ollama.rs)分别验 Messages、Responses、Chat 的显式关闭、工具两轮、首个小帧及时交付、结束原因、`[DONE]` 前的 usage 和取消。无需新增网页会话 |

[管理请求](../../src/clients/ollama_cloud.rs#L153)分开读取账号、7 天按模型用量和[余额](../../src/clients/ollama_cloud.rs#L652)。已有套餐内、购买余额和旧窗口区分，[并发合并](../../src/state.rs#L10957)按[凭据来源与代次](../../src/state.rs#L3095)，[退避](../../src/domain/providers/ollama_cloud.rs#L379)按分项。仍需两项改进。

1. **同一用户跨凭据限流。** 同一用户两个独立 Key 和一个设备可形成三组并发刷新。仅在服务端已核实同一主体时，按主体与接口协调请求预算和 429 截止时间。禁止按邮箱、展示名或团队余额猜身份。凭据、结果与失效状态保持独立。用模拟时钟并发手动刷新和后台刷新，检查每接口每分钟请求数、另一用户不受影响、续期与撤销后旧响应不落盘。
2. **不同新鲜度的合并。** [Share 取值](../../src/state.rs#L10701)容许三项各自使用一小时内的观测，[投影](../../src/state.rs#L2809)却取三者最新时间并给出 `ok`。构造余额 50 分钟前、账号刚刷新、用量 429 的场景。展示余额时保留余额自己的时间和过期提示，兼容协议仅能给单一时间时避免新账号查询掩盖旧余额。购买余额无分母，不进入百分比层。认证失败必须撤回旧值。

### 静态套餐

以 [20 个 Profile](../../assets/contract/coding-plan-registry-manifest.json) 和 [API Key 套餐规则](api-key-coding-plans.md) 为准。数量是 Registry 内置数，按 Claude / Codex 排列，各配置独立验收。Claude 均走 Messages。Codex 使用的协议见表。只有 Kimi 会主动读取套餐模型目录。上游支持的协议和目录不等于具体持钥人的权益。

| Family | Codex 协议与两侧内置数 | 参考依据 | 对照结果及优先级 |
| --- | --- | --- | --- |
| `kimi_coding_api_key` | Chat，1 / 1 | 9router `open-sse/services/usage/kimi.js` | 两个 App 按各自身份查 `/coding/v1/models`，额度用 `x-api-key` 查 `/coding/v1/usages`。P2 补 403 权限不足、空表、换 Key、OAuth 同名模型的互斥测试 |
| `zhipu_glm_cn`、`zhipu_glm_global` | Chat，两站各 11 / 12 | 9router `open-sse/services/usage/glm.js:53` | `open.bigmodel.cn` 与 `api.z.ai` 分开。P1 修单位和时长。模型差集按 App 保留，不能把 GLM-5.3 的 Codex 证据移到 Claude |
| `bailian_coding_plan_cn`、`bailian_coding_plan_global` | Chat，国内 7 / 8，国际 7 / 7 | 9router `open-sse/providers/registry/{alicode,alicode-intl}.js` | 国内 `coding.dashscope.aliyuncs.com` 与国际 `coding-intl.dashscope.aliyuncs.com` 各验工具、缓存字段和终态。P3 保持额度 `unavailable`，不能用通用平台目录或网页余额补齐 |
| `minimax_cn`、`minimax_global` | Responses，两站各 5 / 5 | 9router `open-sse/services/usage/minimax.js:181` 与 桌面上游 `src-tauri/src/services/coding_plan.rs:741` | `api.minimaxi.com` 和 `api.minimax.io` 各验通用桶与按模型桶。P2 先解释来源，防止重复累计 |
| `volcengine_coding_plan` | Responses，1 / 1 | magpie `internal/provider/volcengine_usage.go:64` 与 桌面上游 `src-tauri/src/services/coding_plan.rs:1886` | 北京站两个入口都属 Coding。P1 固定额度动作，阻止 Agent Plan 窗口进入 Coding 观察值 |
| `xiaomi_mimo_token_plan`、`xiaomi_mimo_token_plan_sgp` | Responses，两站各 2 / 2 | 桌面上游 `src-tauri/src/services/coding_plan.rs:1004,1058,2774` | 当前两地均 `unavailable`。P2 国区有可核实的积分接口，P3 新加坡站待独立依据 |

#### 火山与 GLM 的额度归属

- **火山，源码。** `/api/coding/v1/messages` 与 `/api/coding/v3/responses` 都在 `ark.cn-beijing.volces.com`。两个参考均按 `/api/coding` 取 `GetCodingPlanUsage`，按 `/api/plan` 取 `GetAFPUsage`。Server [先查 AFP](../../src/clients/coding_plan_quota.rs#L224)，有活动窗口立即返回，特定未开通或无活动窗口时才查 Coding。若同一 AK/SK 能看两种套餐，就可能将 [AFP 绝对额度](../../src/domain/providers/coding_plan.rs#L1000) 当成该绑定的用量。[周重置来源](../../src/domain/sharing/quota_cycle_source.rs#L549) 也接受 AFP 周窗，需一并核对。
- **火山，验收。** 将动作绑定到审核过的 Profile。两套餐各造不同已用比例和周重置时刻，两个 App 分别强刷，期望各自的独立请求仅含 Coding 动作，显示 [QuotaUsage 的 Level、Percent、ResetTimestamp](../../src/domain/providers/coding_plan.rs#L1076)。补仅 AFP、未开通、签名失败、429、5xx 和凭据轮换，另一动作调用数必须为零。沿用专用 AK/SK，禁止推理 Key 代替。升级时按动作隔离或失效旧快照，不能重置历史已用量。
- **GLM，函数。** [解析器](../../src/domain/providers/coding_plan.rs#L807) 收到 `data.limits` 中单条 `unit=3, percentage=25`，将 `number` 分别设为 1、5、24，`type` 分别设为 `CREDIT_LIMIT`、`TOKENS_LIMIT`，六次均为 `FiveHour / tokens`。9router 根据 number 显示小时数。Server 还用窗口类型去重，积分和 token 同时出现时可能报重复。已确定显示层分类问题。[周重置读原始字段](../../src/domain/sharing/quota_cycle_source.rs#L490)，这些小时样本不能证明周结算错误。
- **GLM，验收。** 分离资源种类、周期和单位，只有明确五小时才标五小时。沿用已证实的周单位与 7 天变体。补无 unit 的旧响应、同窗不同资源、重复且矛盾的值、多条周窗和异常百分比。周期不明时不猜固定周期，不产生新的周重置依据。两个站点、管理页和 Share 对同一回执的标签与数值一致。

#### 其余套餐的启用条件

- **MiniMax，函数。** 给 [解析器](../../src/domain/providers/coding_plan.rs#L903) 一条剩余 75%、`remains_time=1000` 的 `general`，返回已用 25%。仅改桶名为 `MiniMax-M3`，返回缺少唯一 general 的错误。9router 展开模型桶，桌面上游和 Server 依赖通用桶。单模型份额与总额能否相加没有依据。先补“仅模型桶”的可解释状态，确认各自额度分母后再考虑分项展示。保留多 general 拒绝、周状态开关、计数方向、零倒计时取未来结束时间和同一额度不重复入账。
- **MiMo，待证。** 国区参考使用 `GET https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan`。总额 `quota.total_credits`、已用 `used_credits`、剩余 `remaining_credits`，周期 `period.start_at/end_at` 无时区格式按参考以 UTC 解析。先核验官方范围、凭据角色和响应合同，再从 [Registry 合同校验](../../src/domain/providers/coding_plan.rs#L347) 到[客户端](../../src/clients/coding_plan_quota.rs#L120)、缓存、管理展示逐层接入。用总额 1000 万、已用 150 万校验 15%，覆盖年付、仅剩余、补偿积分、零总额、矛盾值、时区与跨期，不推定月付或周重置。新加坡 `token-plan-sgp.xiaomimimo.com` 不沿用国区查询。
- **Kimi 与百炼。** Kimi 的 [用量解析](../../src/domain/providers/coding_plan.rs#L734) 已复用同一窗口语义。验证 5 小时和周窗口、带 scope 的用量、旧字段与新字段并存。静态目录首次返回 404/405/501 的兼容处理与权限拒绝、空表和截断分开验收。百炼缺少已核实的专属额度端点，国内和国际均应显示不可查询且额外额度请求为零。四个无额度接口的 Family 均不能把未知显示成 0% 或无限。
- **共同回归。** 各 Profile 核对最终主机、路径、凭据槽、两轮工具、缓存计数与真实终态。Messages 收到 `message_stop`，Chat 收到 `[DONE]`，Responses 收到 `response.completed`。补截断、401、429、5xx、凭据轮换，其他站点、另一 App 和托管账号的代发次数均为零。

### 其他凭据与历史兼容

以下类型与订阅共用部分实现，需要单独做回归。以 [RuntimePlan](../../src/domain/providers/runtime.rs#L1924)、[Web Session 约定](web-session.md)和 [Provider 需求](../../assets/contract/server-provider-requirements.json) 为准。

| 类型 | 参考及差距 | 计划边界 |
| --- | --- | --- |
| `aws_bedrock` | LiteLLM `litellm/llms/bedrock/chat/converse_transformation.py:1895,1945` 按 5m / 1h 拆分缓存写入，并在其他输入格式兼容别名。[本仓 Converse](../../src/proxy/bedrock.rs#L88) 只提取已观察的读写总数 | Claude 的 AK/SK 和 Bearer 各验普通与 EventStream 响应。P2 只有明细和总数完全相等才分摊，未知 TTL 不补零，别名需先证实适用。区域目录不授权推理 |
| `nvidia` | LiteLLM `litellm/llms/nvidia_nim/chat/transformation.py:23` 按模型列参数。Server 两个 App 都走 Chat | P3 取两个能力不同的模型验证 tools、格式控制和流式 usage。陈旧静态白名单不足以限制全部 NIM 型号 |
| `deepseek_api` | new-api `relay/channel/deepseek/responses_reasoning.go:46` 处理 Responses 的工具前推理历史。Server 独立 Key 分别走 Messages 与 Chat | P3 仅在已支持的协议验证思考开关、工具回填和未知字段。禁止移植不同端点的历史占位规则。`DeepSeek/deepseek-web2api-free` 与 `Qwen/Qwen2API` 不用作 Key 套餐证据 |
| `openrouter`、`claude`、`claude_auth`、`codex`、`gemini` 与 `custom_http` | 9router `open-sse/providers/registry/openrouter.js` 使用 Chat 和公开模型信息。Server 对 OpenRouter 绑定 Messages / Responses。通用 HTTP 另有[协议分页与预算](../../src/api/providers/http_catalog.rs#L257) | 作为变更对照组检查 Key / Bearer、协议选择、固定模型和透传。不继承订阅专属清洗、额度、目录权限及 OAuth 刷新。Gemini 动作按前述入口判断 |
| `grok_web_session`、`perplexity_web_session` | 9router `open-sse/executors/{grok-web,perplexity-web}.js` 仅供对照。Server [四个隐藏实验 Profile](../../src/proxy/web_session.rs#L107) 使用 Provider 自有会话，静态文字目录，估算用量 | 继续隐藏。保留终态与 EOF、禁止跨站、授权失效及作用域隔离测试。与 Grok OAuth、Muse Web 各自独立 |
| `cursor_oauth`、`cursor_apikey`、`gemini_cli`、`antigravity_oauth`、`agy_oauth` | Cursor 首选 OmniRoute 本地链接失效。Antigravity 的 CLIProxyAPI 和 `Antigravity-Manager/src-tauri/src/proxy/upstream/client.rs:2952` 仅作历史协议辨认 | 仅验证旧数据读取、退役响应、手动迁移和历史用量归属。[Cursor](cursor.md) 与 [Antigravity / Agy](antigravity-oauth.md) 不恢复新建或推理，不自动换绑 |
| `deepseek_account` | [网页账号已归档](deepseek-web.md) | 仅历史兼容，不安排接入、恢复或实号测试。下方早期的网页账号计划全部失效 |

### 交付与验收

**推荐首批先为 Copilot 和 Gemini 加入能复现问题的测试。** 前者能在单次抓取中区分空表和错误，后者能在签名请求中直接观察模型是否暴露。用这两条路径建立可重复的验收，再按下表拆分提交。优先级表示风险与先后，实号缺失的项可先合夹具和诊断。

| 工作批次 | 依赖和交付位置 | 通过条件 | 发生回归时 |
| --- | --- | --- | --- |
| P1 · 1 目录 | 先定每个协议合法空表、未知续页和冲突策略。客户端或协议读取器 → 原子更新快照 → 管理、Share、发包复核。同步修 Gemini 审计文案来源 | 交换顺序不改变准入。失败不更新时间，不发布半表。确认撤权或完整空表后，旧预备请求对已撤模型出站 0 次。冷热缓存、并发刷新、换号晚回分别通过 | 按产品回退解析变更，清除由错误解析产生的快照，重新取得完整证据。未恢复前不得用旧权限兜底 |
| P1 · 2、3 限流与任务 | 与目录并行。先合 Qoder 的截止时间计算和 Muse Web 否定例。Grok、Claude 先补范围观测。Muse Code 独立评估迟到帧 | Qoder 有效重试提示与相应截止时间只差向上取整。跨账号误写 0 次。Muse 一次生成、至多一次结算，误终结 0 次，取消后资源释放 | 关停新增局部判据或尾帧读取，未知任务保留可查询状态，禁止重提。保留确定的订阅耗尽和已完成记录 |
| P1 · 4 额度 | 先识别套餐、资源和时间窗，再改解析、缓存、管理 API 和 Share。逐项核对周重置的读取者 | 火山动作命中唯一套餐。GLM 显示与原始单位一致。未证实的时间窗不推动额度周期 | 仅失效受影响的额度快照，展示未知或最后可信时间，历史结算不回写 |
| P2 · 5、6 兼容 | 按客户端、版本、站点与协议分别建样例。Ollama、MiMo、MiniMax 的额度任务独立推进 | 一次只改变一项变量。明确的拒绝或错误归属得到修正，原有正常请求、工具历史、首帧、终态、用量与取消无回归。证据不足则保持现状 | 按 Profile 撤回具体参数或新查询，已有同绑定认证和其他产品不变 |
| P3 · 持续补证 | 仅限在用类型。优先选变更涉及的身份，再扩到两个 App、各站点与独立产品。实验入口继续标明限制 | 记录脱敏的版本、模型、实际动作、流式和非流式、工具两轮、终态、计量、错误分类与代次是否稳定。没有对应回执仍记待验证 | 停止推广该项，保持原有可见性和作用域 |

**实现边界。** Rust Provider Registry 决定身份、Profile、Driver 和运行时策略。协议规则归所属模块，`domain` 不依赖 `api`、`clients` 或 `proxy`，转发层不直接依赖 `api/http` 或 `clients`。异步刷新、代次复核和持久化写入通过 `state.rs` 的域方法。保持单一明确绑定，无跨账号、站点或协议的自动补发。观测只记录有限的原因枚举、分支、时长与次数，不记录凭据、用户正文、原始回执或可识别账号的标签。配套核对 [协议证据](protocol-evidence.md) 和 [覆盖矩阵](coverage.md)，生成文档随源更新。外仓只作本轮只读研究，测试以本仓独立构造的数据运行。

#### 本轮验证与复查方法

- **实施前基线。** 在 `git archive da64970febf1` 的独立副本上离线跑 Rust 库测试，5230 通过、0 失败、18 忽略。在隔离副本添加的 15 个临时诊断用例均运行完成。用 Python 直接调用 Muse Web 分类函数比对 11 条文本。临时用例用于观察当前行为，未加入仓库，不能算作修复后的通过数。没有修改运行时代码、使用真实凭据、部署或执行真实订阅验收。
- **调研时的静态审计。** `scripts/audit/` 下 `audit-provider-coverage`、`audit-ui-provider-matrix`、`audit-provider-conformance-evidence`、`audit-coding-plan-registry`、`audit-web-session-registry`、`audit-transform-coverage` 六个 `.mjs` 的 `--check` 通过。UI 矩阵统计 44 个 Family、103 个 Profile、51 个 UI 应用与 Provider 组合。协议证据按 13 个受审 Driver 的 242 个操作计，233 个 fixture、9 个历史、0 个 live。
- **不能混用的证据。** [客户端兼容清单](../../assets/contract/provider-client-compatibility.json) 另有 17 条，9 个 fixture、4 个 replay、1 个 controlled、3 个 live。已有实号记录限 Devin 上的 Codex 0.175.0 和 CodeBuddy 2.191.1、Zen 上的 Codex 0.170.0。这三条不能证明相同客户端在其他账号、版本或动作上可用。
- **实施后复验。** 本轮只使用后端测试、纯函数、静态审计和本机模拟上游。未执行 UI 自动化、部署测试、发布检查、冒烟脚本或实号调用。`scripts/audit/release-readiness.test.mjs` 会调用发布脚本，单独排除。未修改 Router 或任何参考仓库。
- **合同复查。** 对比基线确认 Registry 仅改变国内 MiMo 两个 Profile 的额度合同。20 个套餐 Profile 中有 14 个声明专属查询，6 个保持不可查询。核对 Provider 状态写入与锁顺序，重新生成写入清单并通过 `--check`。Router 合同采用本机已固定的 `43ebea0ea20f7ab8be081d929c4fdd7cf79a40b1`，只读。
- **Rust 全量。** `cargo test --locked --no-fail-fast` 通过 5,418 项，失败 0 项，按原配置忽略 18 项。库测试 5,259 项，主程序 1 项，API 合同 156 项，另有 2 项兼容和租约测试。API 合同子进程重复运行的一项未重复计数。首轮调试捕获遇到磁盘保护返回 507，迁移隔离构建缓存后重新运行通过，未调整阈值或断言。
- **本地复验。** `cargo check --locked`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo fmt --check`、覆盖 `include!` 的独立 Rust 格式校验与 `git diff --check` 通过。36 个 Node 后端审计文件共 2,156 项通过，含写入清单 6 项。`python3 -B tests/muse_media_diagnosis.py` 通过 2 组纯函数测试。28 项独立静态检查通过，覆盖 Registry、协议、证据、产品边界、文档、生成结果与旧名称。

#### 本轮参考快照

以下以 `/data/projects/proxy` 为相对根。有指引的产品目录按其 `AGENTS.md` 选首选项目，同一项目的软链接只计一次。Gemini 目录没有单独指引，Copilot、Kimi、Amazon Q 没有同名独立目录，按正文说明选取同协议实现或标出证据缺口。下表标明本次读取的本地 HEAD。已核对 23 个仓库的 77 个参考文件，所列文件均无未提交改动。未运行外部服务。OmniRoute 缺失，未完成依赖该检出的 `--check-sources` 全量来源漂移复查。

| 对照范围 | 本地项目与提交 |
| --- | --- |
| Claude、Codex、Copilot、Gemini、Devin、Muse Code、Kimi | `CLIProxyAPI 41c5a70072` · `Codex/codex2api c5f0b27642` · `Gemini/gemini-web2api 1f763c04cf` · `magpie c4f870c148` · `cli2api 7c19a08271` |
| Grok、Kiro、Amazon Q 共享报文、Qoder、Trae | `Grok/grok2api 4bc094a2e8` · `sub2api ab99d56e96` · `Kiro/kiro.rs 01856e138b` · `Qoder/qoder2api-hub 7daeb2fda4` · `Trae/trae2api-hub d53da8a73b` |
| CodeBuddy、WorkBuddy | `CodeBuddy/workbuddy2api-hub 73e9f1d102` · `CodeBuddy/workbuddy-switch 22b318c1f4` · `CodeBuddy/codebuddy2openai 8804ad6a77` · `CodeBuddy/WorkBuddy-Daily e1e1e5e1c6` · 同上 cli2api |
| Ollama、Muse Web、Zen | `Ollama/ollama 09eb4b80af` · `Ollama/ollacloud 7991e16000` · `Muse/muse2api 05343edb9c` · `OpenCode/zen-gate 58fa1b7bd9` |
| 静态套餐、通用协议、历史边界 | `9router eb712ca821` · [桌面上游](../legal/third-party-notices.md) `ad2d7333df` · `litellm 9a715df212` · `new-api 8ee27c64a8` · `Antigravity/Antigravity-Manager 0d7ccaf62d` |

---

**历史记录。** 以下保留原验收数据及当时实施状态。后续工作以页首 [当前增强计划](#当前增强计划) 为准。

## 2026-12-20 · DeepSeek Official 归档

网页账号反代存在封控风险，停止后续接入和实号验收。下文的 DeepSeek Web 增强及验证条目只保留为历史记录。DeepSeek API Key 继续独立支持。[归档决定](deepseek-web.md)

## 2026-12-07 · Antigravity OAuth 退役

Antigravity OAuth 和 Agy OAuth 已退役。下文涉及 Antigravity 或 Agy 的协议、回归、增强计划及验收项均为历史记录。Gemini 客户端 API 可用 Google Gemini API Key 与 Custom HTTP。[当前说明](antigravity-oauth.md) · [此前的推理路由](https://github.com/Xiechengqi/tokenswitch-client/blob/9158eb42d7a75350e8e06563cd94fb1e13427a24/src/proxy/antigravity_oauth.rs)

## 2026-12-03 · Cursor 退役与 Grok Build

此前的 Cursor OAuth 和 SDK Key 增强、选模及实号验收条目作为退役前的记录。当前这两种类型只有读兼容，替代流程是新建 Grok OAuth、确认账号目录和手动改绑 Share。旧工具会话及已用额度归属原账号。

Grok 普通 Share 目录按固定模型与透传策略展示。管理员保存的 Grok 供应商可拉取绑定账号目录，WebSocket 另查账号证据。Composer fast 仅转换明确别名，冷目录保留 summary，按绑定恢复有工具证明的相邻轮次。后续实号验收核对同一绑定的模型、两轮工具、图片和真实用量。[迁移步骤](cursor.md) · [Grok 协议](grok-oauth.md)

整体 review 验证了旧 Cursor Share 的签名请求返回 410、历史 Gemini 接口仍可预览、过期目录撤回能力声明，以及透传目录排除需要重新选模的旧选择器。本地 Rust 测试 4,730 项通过、8 项忽略，Web 测试 473 项通过，Node 审计 1,998 项和冒烟脚本测试 13 项通过。静态检查与二进制启动冒烟通过。离线发布检查为 `blocked_inputs`，真实订阅和部署验收待补。

## 2026-12-02 至 12-03 增强与实施记录

2026-12-02 按供应商目录的 `AGENTS.md` 复核了 20 个去重参考仓，并逐项对照 TokenSwitch Client 的本地实现。基线为 `7149228e5efb`，当前实施结果位于工作树。[各目录首选仓与提交](#参考快照与基线验证)

账号管理清单包含原生 OAuth、导入账号、静态凭据与历史类型。按实际驱动另核对了公开 Key、Custom、10 种产品与地区组合的 Coding Plan、Zen 和隐藏 Web。产品合同列出 30 个 ProviderType 和 43 个 App/ProviderType 组合，其中 16 个为核心组合、27 个为 Server 扩展。[Gemini 入口](../../src/domain/providers/gemini_ingress.rs#L24) · [账号清单](../../src/domain/accounts/managers.rs#L1052) · [产品合同](../../assets/contract/server-provider-requirements.json) · [逐类对照与下一项验收](#各账号类型的后续验收)

### 本轮落地与剩余验收

| 优先级与范围 | 当前工作树中的行为 | 回归入口 |
| --- | --- | --- |
| P1 · Custom Gemini Native | 签名 Share 请求 `green`、绑定固定 `models/blue+1` 时，五种动作都发往编码后的 `models/blue%2B1`。计数和批量嵌入里的模型引用随之改写。流式保留 `alt=sse`，日志分别记录 `green` 和 `blue+1`。 | [签名路由、目录和账本](../../src/api/gemini_bound_catalog_tests.rs) |
| P1 · GitHub Copilot | 原生 Responses SSE 用首次 added 的输出项 ID 对齐同索引、同类型的后续事件和最终输出。两个不同的函数调用各自用原 `call_id` 提交第二轮。已一致的事件保留原始 SSE 字节。 | [原生转发与两轮工具](../../src/proxy/forwarder/copilot_native_tests.rs) · [分片与终态](../../src/proxy/stream_transforms/copilot_item_ids.rs) |
| P2 · 通用 HTTP 目录 | Messages 以 `after_id`、OpenAI 风格的游标列表以 `after`、Gemini 以 `pageToken` 续页。整次读取共用 16 页、8 MiB 和一个期限。遇到坏行、重复游标、未识别的续页或后页失败则丢弃整次结果。Messages 和 OpenAI 风格目录拒绝同 ID 的矛盾描述，Gemini 检查同 ID 的方法集合。成功的空数组可发布。 | [分页与校验](../../src/api/providers/http_catalog.rs) · [Gemini 预算回归](../../src/api/providers/gemini_catalog.rs) · [管理 API 换 Key 回归](../../tests/api_contract.rs#L11102) |
| P2 · Kimi OAuth | 上游明确还有后页时，管理刷新返回发现不完整。Share 可展示同一凭据范围内上次完整目录及其原时间，并标记过期。别名列出实际目标的已知上下文、模态和推理档。K3 上游默认档和本地省略时实发的 `max` 分开显示。 | [账号目录和签名 Share](../../src/api/mod.rs) · [缓存与过期](../../src/proxy/kimi_runtime/resident.rs) · [出站策略](../../src/proxy/kimi.rs) |
| P2 · Trae | 管理和 Share 显示有效的上下文及输出上限。SOLO 的默认窗口和显式 max mode 窗口分开。国内 raw 仅在模型明确支持时列出图片，明确禁用时在生成前拒绝图片。缺少声明时仍能沿 raw 通道传图。 | [管理与签名 Share](../../src/api/providers/trae_enhancement_tests.rs) · [发包边界](../../src/proxy/trae/enhancement_tests.rs) |
| P2 · CodeBuddy、WorkBuddy | 管理端列出账号候选。固定为具体目标时，Share 只公开该目标和配置中启用的对应别名。透传列出可执行模型，固定 `auto` 以 `selection=request_dependent` 表示。目标已撤权时返回空选项。 | [两产品、两站、实际发包](../../src/api/providers/buddy_share_tests.rs) · [目录投影](../../src/api/models.rs) |

下一步需要真实订阅输入的决策包括 Claude 不同套餐是否可按账号主动发现、Cursor 撤权与生成的关系、Grok 限流的模型范围，以及 Kimi 同一国内账号的省略／显式 effort。其他站点和操作各自的取证条件见逐账号表。242 项操作证据的实号状态均为 `live_pending`。[逐账号验收](#各账号类型的后续验收) · [操作证据](../../assets/contract/provider-conformance-evidence.json)

### 整体复核（2026-12-03）

- **换 Key 期间的目录归属。** 用管理 API 建立 Custom 绑定，让旧 Key 的第二页停在本机上游。通过 PATCH 仅轮换 Key 后放行第二页，该次发现返回 409。下一次发现使用新 Key，只返回新修订对应的一个模型。Gemini 收到其他协议的续页标志、Kimi 返回失败信封附空数组时，也有回归防止半份目录或错误回执成为成功空表。[换 Key 的 HTTP 回归](../../tests/api_contract.rs#L11102) · [Gemini](../../src/api/providers/gemini_catalog.rs) · [Kimi](../../src/proxy/kimi_runtime.rs)
- **目录能否解释下一次生成。** CodeBuddy、WorkBuddy 的国内和国际绑定共验证 16 次签名目录。每组分别向固定目标请求另一个模型和已公布的别名，再测透传，以及固定 `auto` 的文本、图片和工具请求。24 次生成均只发一次，实际目标符合该组规则。Kimi 的固定 K3 和普通档各自仅列出映射到同一出站模型的别名，绑定目录缺少高速档时，固定高速档返回空表。[Buddy 目录和发包](../../src/api/providers/buddy_share_tests.rs) · [Kimi 固定与透传](../../src/proxy/kimi.rs)

| 本轮验收 | 最终结果 |
| --- | --- |
| Rust 全量离线测试 | `cargo test --offline --no-fail-fast -- --test-threads=4` 共 **5,071 通过、0 失败、8 忽略**。其中库 4,925 项、主程序 1 项、集成 145 项。rustdoc 正常退出，当前有 0 个文档用例。 |
| 后端与合同 | Node 后端审计 **2,093 通过**，smoke 脚本单测 **13 通过**。产品覆盖、UI 矩阵静态审计、Phase 0 写入清单、协议证据、依赖方向和文档索引均通过。 |
| 构建与本机服务 | Rust 全源格式检查（含 `include!`）、Clippy 全目标且告警作错、`cargo check`、`cargo build` 均通过。Web TypeScript 检查通过，临时目录的 Vite 生产构建与仓内 `web-dist` 逐文件一致。本机 HTTP smoke 通过了服务启动、登录、创建供应商和 Share。 |
| 实号及发布范围 | 离线 readiness 在 `RUN_TESTS=0 RUN_REAL=0 RUN_DEPLOYMENT_TESTS=0` 下为 `blocked`、`failures=0`。脚本内测试已跳过，上述全套本地检查独立执行。实号输入缺失，本轮未执行 UI 自动化或部署测试。 |

### 修复前的复现与验收设计

以下为同一基线上观察到的问题和实施依据。

#### P1 · Custom 的 Gemini Native 固定模型

固定为 `blue` 时，签名 List 只列 `models/blue`。客户端请求 `green`，模拟上游收到 `models/green:generateContent`，日志却为 requested=`green`、actual=`blue`。同一固定配置请求 `blue` 时，URL 和日志一致。切到透传后，请求任一模型，URL 和日志均与请求一致。根因是固定策略写入了实际模型，原生 URL 构造随后直接沿用入站路径。客户端实际调用的模型、计量归属和管理配置因此可能不同。

在生成、流式、计数和嵌入的原生动作 URL 中使用编译后选定的模型，保留动作和支持的查询参数。按动作校验正文里有协议含义的资源名，尤其是批量嵌入的子请求。对同一请求分别断言目录、实际 URL、出站次数、requested/actual 及 Share 计量归属。Google API Key 的 Profile 仅允许透传，作为独立对照。IDE、Agy 的 v1internal 与 Custom 跨协议桥各有自己的构造器。CLIProxyAPI 也用已选的模型和动作组成原生 URL。[固定策略](../../src/proxy/provider_ops.rs#L694) · [URL 构造](../../src/proxy/adapters.rs#L2046) · [目录策略](../../src/api/models.rs#L183) · [参考出站](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/gemini_executor.go#L195)

#### P1 · GitHub Copilot 原生 Responses 流的输出项 ID

重放 magpie 仓中的 Copilot SSE 样本。上游生成 1 次，下游和日志都是 200，收到 1 个 completed、0 个 failed。按 `output_index` 将 added、delta、done 和最终 `response.output` 对齐，4 项分别出现 **3、6、8、5** 个不同的 ID。样本中的函数 `call_id` 始终一致。同协议分支可直接交付原始帧。按 item ID 合并流的客户端因而可能重复显示正文或无法结束已开始的搜索。

在该席位选中原生 Responses 且以 SSE 输出时，以本次响应中相应索引首次 added 的 ID 对齐后续引用及终帧，检查类型相容。覆盖交错的正文、推理、搜索、函数参数以及 completed/incomplete/failed。验证每个索引只有一个 ID，两个独立工具能完成第二轮。保留已有一致帧的字节、`call_id`、响应 ID、用量及取消语义，截断仍按失败结算，生成次数仍为 1。[同协议转发](../../src/proxy/stream_transforms.rs#L299) · [本仓原生流回归](../../src/proxy/forwarder/copilot_native_tests.rs#L320) · [参考修正](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/gateway/itemids.go#L38) · [参考夹具与正常帧对照](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/gateway/itemids_test.go#L17)

#### P2 · 通用 HTTP 发现与 Kimi OAuth 分页

三个 Custom 上游协议（Messages、Chat、Responses）各通过管理 API 测 6 种 HTTP 200 回执。合法空数组、错误对象、缺数组三种结果均为 0 行，混有坏行时返回 1 行，重复 ID 返回 2 行，带续页标志时仅返回第一页。18 次均标记 `outcome=success`、`source=upstream`，每次只发 1 次 GET。通用解析会对缺数组取空、跳过坏行。Kimi 用独立解析器，在合成的两页目录中也只读 1 页即标新鲜，管理端只剩 `kimi-for-coding`，Share 的 `kimi-k3` 随之消失。Kimi 对缺数组已有错误处理。参考仓中的真实历史样本只有一页，线上是否会返回多页仍待取证。

通用路径先验证响应的外层状态、必需数组及 ID，再按协议去重和读取续页。Anthropic 的游标为 `has_more/last_id → after_id`。OpenAI 兼容端依具体回执约定处理续页，没有续页字段时仍支持单页。Kimi 在全页合并后再筛已适配模型，确认 Kimi 的续页协议前，显式未完的回执应返回发现不完整。两条路径各自覆盖完整空表、重复或缺游标、后页失败、同账号换票。整次操作共用期限和体积上限，仅完整回执可作为新的权威目录。Google 原生的 `nextPageToken` 已有独立实现可借用预算与失败规则。[通用读取与解析](../../src/api/providers.rs#L4293) · [通用行解析](../../src/api/providers/http_catalog.rs) · [Kimi 读取](../../src/proxy/kimi_runtime.rs#L291) · [Gemini 分页](../../src/api/providers/http_catalog.rs) · [参考分页失败处理](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/catalog/live_paged_test.go#L125) · [带加号的 Anthropic 游标](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/auth/claude_api_key_test.go#L72)

#### P2 · Kimi Code OAuth 的模型能力与默认推理档

重放 magpie 的国内目录原件。6 个上游 ID 中有 3 个通过本仓白名单。管理端的 `k3` 声明上下文 **1,048,576**、默认 `high`，Share 的 `kimi-k3` 只有 ID、object 和 owner。对同一绑定的 Chat 请求，省略 effort 实发 `max`，显式 `low` 实发 `low`。本仓 K3 合同规定省略时使用 `max`。OmniRoute 另有上游声明默认 `max` 的样本。

从当前绑定的已知模型行生成 Share 别名描述，公布可表达的上下文、推理档、输入模态与本驱动所支持的交集。将上游声明的默认档、本地默认档和实际发包值分别表示，缺字段时保持未知。先补描述和诊断，再用同账号同版本的 Messages/Chat 分别发送省略 effort、显式 low 和显式 max 的请求，对照实号结果后再决定是否调整默认策略。历史目录新增 ID、视频或动态工具仅作为待验证的能力。静态 Kimi Key 走 Coding Plan 的独立合同。[别名投影](../../src/api/mod.rs#L2263) · [本仓默认策略](../../src/proxy/kimi.rs#L213) · [当前合同](kimi-code.md#L66) · [国内样本](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/catalog/testdata/kimi-code-cn-models-2026-10-31.json) · [另一种默认档](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/tests/unit/kimi-coding-model-discovery.test.ts#L73)

#### P2 · Trae 国内 raw 与 SOLO 的 Share 模型描述

同一条 raw 目录在管理端显示上下文 **200,000**、最大输出 **32,000**、`images=true`。签名 Share 只报 text，两项长度都缺失。`contextWindowMax` 为显式 JSON null 时，读取器在转为数字前就选中了这个字段，未回落到普通上下文。输出上限写死为空。SOLO 有普通/最大上下文 **200,000/1,000,000**，Share 返回 **1,000,000**、text，同样丢失 **32,000** 输出上限。管理端 raw 的图片标志来自通道类型，原始样本没有逐模型视觉声明。

先按正数解析最大、普通上下文再回落，透传有效输出上限。对 SOLO 分清默认窗口与需显式 max mode 的窗口。raw 明确支持或禁用图片时按模型声明和驱动取交集。缺声明时区分“通道可传图”和“模型可理解图”。以同一目录分别验管理端、Share、长度边界与图片输入，SOLO 继续按现行文本合同验收，国际 raw 继续按显式模型独立验。Hub 分开解析默认/最大上下文、输出限额和禁用多模态标志。[管理目录](../../src/api/providers.rs#L4496) · [Share 投影](../../src/api/mod.rs#L2012) · [raw 描述符](../../src/proxy/trae_runtime.rs#L944) · [参考视觉能力与窗口](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_proxy.py#L3643)

#### P2 · CodeBuddy 和 WorkBuddy 固定模型的 Share 选项

两个产品 × 国内/国际两站 × 固定/透传共 8 组签名请求，每组生成一次且返回 200。国内固定 `hy3` 时 Share 同时列出 `glm-5.2`，客户端选后者实际发 `hy3`。国际固定 `default-model` 时选 `fast-model` 也发往固定目标。透传时相同请求分别实发 `glm-5.2` 和 `fast-model`。生成执行了固定策略，差距在 Share 把管理端的整份账号目录直接公布为客户端可选项。

管理端保留账号可选的全部上游目标。Share 在固定为具体模型时只列能映射到该目标的名称，能力取自最终目标。透传时列出本账号准入的模型。固定 `auto` 按现有请求内容和账号目录选择候选，对外应显示选择器并说明能力取决于实际命中。验收覆盖四种绑定、固定目标被撤、目录空、启用的别名以及带工具或图片的 auto。Hub 的别名仅在目标存在时发布，并复制其能力。[Share 分支](../../src/api/mod.rs#L1643) · [请求与实际模型](../../src/proxy/providers/codebuddy/mod.rs#L85) · [auto 选模](../../src/proxy/codebuddy_runtime.rs#L799) · [参考别名目录](https://github.com/niyouqianma/workbuddy2api-hub/blob/9990a7a98684cceb64daa40e90575a01b8317c31/wb_proxy.py#L14422)

### 原实施次序与待做的实号验收

1. **先修会改变请求结果的两项 P1。** Custom 原生模型路由和 Copilot 输出项分别落在请求和响应路径，可以独立合入。各自通过正式转发入口，将客户端所见、模拟上游收到的内容和最终日志关联到同一次调用。把脱敏等价样本留在本仓，外部参考仓只用于这次协议研究。
2. **再修目录完整性，随后修逐模型描述和选模。** 优先处理通用 HTTP 和 Kimi 的未完目录，再用完整快照验收 Kimi 的别名与能力。Trae 和 Buddy 可各用同一绑定、同一份目录对照管理与签名 Share。管理端用来配置上游目标，应能看到账号候选。Share 客户端列出的具体模型应有相应的路由和能力。[现有绑定目录选择](../../src/api/models.rs#L98) · [账号发现与写入](../../src/state.rs#L16451)
3. **Claude OAuth 的账号级发现先作试点。** 本仓的管理发现和绑定 Share 返回带版本的 `claude_code_wire_profile`，时间来自静态快照。CLIProxyAPI 可对照显式 effort 出站，codex2api 另有用订阅 OAuth 查询分页模型目录的实现。先用两个不同套餐分别核对目录、一次允许的生成及明确拒绝的模型，再决定是否给管理端加按账号主动发现。返回静态来源、完整空目录、权限拒绝和临时故障应可区分。另需验证目录可见性与现有 Fable 套餐判定的关系。[本仓目录](../../src/clients/oauth/claude_models.rs#L21) · [套餐判定](../../src/proxy/forwarder.rs#L8487) · [参考 OAuth 发现](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/auth/claude_oauth.go#L642)
4. **其余供应商按具体决策取证。** Cursor OAuth 需要同账号目录撤权前后的生成结果。Grok direct 需要同窗模型 A 限流而 B 成功的对照。Codex 需要指定客户端收到 WS 过载后实际重连与生成次数。Antigravity IDE 与 Agy 分开核验项目权益、工具续轮和计量，Kiro 与 Amazon Q 分开核验工具引用与额度，Qoder 分开核验三种凭据的目录和续轮。Ollama Cloud 的原生 Responses 要用 Cloud key 做第二轮工具调用。其他静态套餐、导入账号、公开 Key 及兼容入口的具体样本和退出条件在逐类表中。[逐类验收](#各账号类型的后续验收) · [账号取证顺序](#账号取证顺序) · [各静态套餐的出站协议](#静态-coding-plan)

### 实施前的复核证据

两批既有 Rust 回归共 **35 项通过**。覆盖 Claude 的请求与实际 effort、Codex 最终握手及重置券、Gemini 两个原生 Profile 的分页和嵌入、Antigravity/Agy 撤权、Copilot 席位和断流、Cursor 两种凭据、Grok 429、Kiro/Amazon Q、Qoder 三种凭据、Buddy、Trae、Kimi、Ollama、DeepSeek、静态套餐与退役入口。产品覆盖与 UI 矩阵两项审计均通过。另在当前源码的临时副本运行 **5 个诊断用例**，分别观察管理端 `POST /api/providers/:id/fetch-models`、签名 Share 的 List/Get、实际出站请求和客户端 SSE。上述故障现象来自本机模拟上游。Copilot 与 Kimi 的上游样本可在所引参考提交找到。两类测试都没有调用实际订阅账号。[Gemini 双 Profile 回归](../../src/api/gemini_bound_catalog_tests.rs) · [产品覆盖](coverage.md) · [操作证据](../../assets/contract/provider-conformance-evidence.json)

操作证据表中 233 项为夹具验证、9 项为历史记录，242 项的实号状态均为 `live_pending`。评审某个 Profile 的实验标签时，使用该账号、该地区的实际回执，并记录模型、客户端版本、终态与用量来源。

## 各账号类型的后续验收

下表按绑定凭据和实际出站协议列出参考差异及下一项验收。目录、生成、计量和撤权分别核对。多产品复用同一驱动时，每种绑定单独留样。本轮复现与已有修复分别见对应章节。[当前待办](#当前增强计划) · [上轮目录改进](#上轮已实施的目录改进)

| 产品及凭据 | 本仓与参考实现的对照 | 下一项可验收的工作 |
| --- | --- | --- |
| Claude 订阅 `claude_oauth` | 原始 Messages 和每次准备后的请求分别提取显式 effort，模型映射和签名修复后可记录不同值。CLIProxyAPI 的推理适配器同样写 `output_config.effort`，其 OAuth 更新另保存套餐层级。本仓套餐解析已有 usage、bootstrap、profile 等来源优先级。管理发现返回静态 wire profile，按账号主动发现可先独立取证。[Share 与导出](../../src/proxy/forwarder/claude_effort_tests.rs#L105) · [套餐来源](../../src/domain/accounts/claude_subscription.rs#L192) · [参考 effort](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/thinking/provider/claude/apply.go#L78) · [参考 OAuth 身份](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/auth/claude/identity.go) | 主动与被动额度、模型周窗、旧快照重载已做本地回归。按真实套餐分别验证登录、刷新后身份及低／中／高请求。未知等级保持空，CountTokens 和生成的额度、日志分别核对。 |
| OpenAI / Codex OAuth `codex_oauth` | CLIProxyAPI 分别测试账号用量耗尽、模型容量不足和 WS 连接数上限。本仓从唯一的七天窗口计算 Share 周期，另按兑换回执判定重置券状态。面向客户端的 HTTP 和 WS 断流均已有响应 ID 回归。Codex 只在最终协商头合入后计算用于复用同会话上游 Responses WebSocket 的键。[握手构造](../../src/proxy/forwarder.rs#L13940) · [参考错误范围](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/codex_executor_retry_test.go#L14) · [本仓周期选择](../../src/domain/sharing/quota_cycle_source.rs#L599) · [重置券回执](../../src/clients/oauth/codex_reset_credits.rs#L243) | 5 小时窗口的单位、短窗耗尽、兑换后 Share 重置和回执去重已有本地回归。HTTP 和 SSE 的过载退避已验证。下一步用指定版本的客户端分别记录原生 WS 收到错误后重连、重试及生成次数，判断其是否依赖 1013 关闭码。跨重连的工具上下文也按账号及执行通道校验归属。[协商与重建回归](../../src/proxy/forwarder/codex_r6_tests.rs#L824) · [codex2api 的跨连接上下文对照](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/proxy/responses_ws_native_context_test.go#L118) |
| Antigravity IDE `antigravity_oauth`、Agy CLI `agy_oauth` | 当前工作树的目录保留 `supportsThinking`、`thinkingBudget`，并在发现 API 投影每个模型的 `thinkingLevel`、原始别名与冲突标记。CLIProxyAPI 的目录夹具含数值 100（规范化为 xhigh），也有蛇形字段。目录级别、请求中的推理控制和实际账号权益是三项独立事实。[当前模型目录](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/antigravity_models.rs) · [发现输出](../../src/api/providers.rs#L5106) · [参考目录样本](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/sdk/auth/antigravity_models_test.go#L974) | IDE 的缺失分数已贯穿模型桶、Web 与 Share。目录拒绝标志与签名 Share 已有本地回归。实号在 IDE 和 Agy 分别验证目录声明的推理等级与账号实际接受的等级。两条通道各自验签名与续段，Agy 的额度单用 retrieveUserQuotaSummary 取证。Manager 对 `fetchAvailableModels` 模型的 `quotaInfo` 仅含重置时间时推断剩余为零，本仓该目录缺比例时保留空值。按同模型、同时刻对照 IDE 额度接口，再判断该推断适用于哪种回执。[本仓目录比例](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/antigravity_models.rs#L681) · [参考额度语义](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/modules/quota.rs#L1728) · [Agy 额度](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/quota/agy.rs#L57) |
| Google Gemini API Key `gemini`、Custom 的 Gemini 入口 | OpenCode 的 Gemini 客户端会显式用检查点重发。本仓的公开原生驱动把检查点原值交还调用方，两种 OAuth 则走 v1internal。四种入口实际支持的动作可以由绑定驱动逐项核对。[参考续段](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/src/protocols/gemini.ts#L798) · [本仓入口与动作](../../src/domain/providers/gemini_ingress.rs) | Google Key 和 Custom 原生的分页、逐模型动作与嵌入已做回环验收。Custom 固定模型的五种动作已核对实际 URL、正文和日志。自动续段另按每个通道取得两段输出、各段 token 和取消样本，核清用量是累计还是增量。Custom 桥到 Chat、Responses、Messages 时按实际出站协议验收。 |
| Cursor OAuth `cursor_oauth`、Cursor SDK Key `cursor_apikey` | OmniRoute 用账号请求 `AvailableModels`，对包括空目录在内的结果自行补入四个选择器。本仓管理端现在只返回上游列出的可用 ID。OAuth Share 提供本地别名，SDK Share 用绑定 key 的目录添加命名空间。管理端取数在账号重建或凭据代次变化时丢弃旧回执。[参考代码与空目录用例](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/tests/unit/cursor-available-models.test.ts) · [本仓绑定与刷新](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/cursor_models.rs) · [signed Share 及管理回归](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/providers/cursor_catalog_tests.rs) | 优先取 OAuth 同模型的目录、生成及撤权三份回执，验证是否可按账号目录控制推理。OAuth 和 SDK Key 各自复核双工具热续接、冷重建和取消，记录换票数、生成数及请求归属。[h2 生命周期](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/lifecycle_tests.rs) · [逐项验收](cursor.md) |
| Grok OAuth `grok_oauth` | grok2api 的 Build 流按有效生成进展计算空闲，只把等上游读取的时间算进预算。sub2api 另按 team/model 记录限流。本仓 direct 已区分 502/503 与 429，后者按耗尽维度解析期限，两个 Share 绑定同账号的回归已通过。[参考语义时钟](https://github.com/chenyme/grok2api/blob/8535932b0783db2033657f36e2e1a84196c4e151/backend/internal/infra/provider/cli/semantic_streamidle.go#L39) · [参考限流范围](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_team_rate_limit.go#L58) · [本仓两 Share 对照](../../src/proxy/forwarder/grok_r6_tests.rs#L679) | direct 读取超时已有四类回环。下一步区分账号级与模型级 429，核对同一固定账号上两个 Share 的可用性。同一窗口内应有模型 A 被限、模型 B 成功的回执，单独记录请求维度与 token 维度的重置时间。 |
| Amazon Q `amazon_q_oauth`、Kiro `kiro_oauth` | Q 有独立的区域、模型目录和权益，同名模型按各自目录准入。kiro.rs 按 `metadataEvent.tokenUsage` 读取上游快照中的缓存读写字段。cli2api 的 Kiro 路径已移除本地缓存估价。本仓在收到权威字段时采用上游值。其余路径按 prompt cache 估算且带来源标记。kiro.rs 的图片缩放增加了按字节限制的跨请求缓存。[Q 目录](../../src/clients/oauth/amazon_q_runtime.rs) · [参考上游用量](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/kiro/model/events/metadata.rs#L16) · [另一实现的计量决定](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/kiro/usage.go#L73) · [本仓估算](../../src/proxy/kiro.rs#L4132) · [参考图片缓存](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/image_resize.rs#L171) | 停止序列与用量尾帧的两种顺序已有双入口回归。Kiro 的 Share 目录已按描述符公开已知模型上限。Amazon Q 在同一查询期限内读取分页，明确拒绝会使旧目录失效。计量另用显式零、只有总数和完整缓存字段分别核对客户端、Share 和导出的数值与来源。Kiro 的 ToolSearch 在参考仓有结构化引用和转为工具名文本两种做法，先用同模型验证第二轮实际调用。Amazon Q 单独取证。已有重复图片的本地耗时及内存测量。引入跨请求缓存前还缺实际图片复用率。 |
| Qoder `qoder_cosy` 的 Global OAuth、Global PAT、CN OAuth | Hub 将长度与内容过滤分别投影为 Responses 不完整原因。cli2api 区分禁用额度包。本仓 COSY 终态验证后才发布续接引用，PAT 单独换 job token。管理端和签名 Share 现在读取同一账号目录，管理端返回公开别名对应的路由键。三通道的可消费额度持久化、Share 准入及并发续轮领取有本地回归。[Hub 终态对照](https://github.com/shuishuipingan/qoder2api-hub/blob/2b0981c99166d681cdc8c9b38629c8c1b7306634/tests/_test_web_response.py#L1203) · [参考额度测试](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/qoder/quota_test.go#L86) · [本仓官方额度解析](../../src/clients/oauth/quota.rs#L1500) · [续轮](../../src/proxy/qoder_runtime.rs#L1968) | 逐种凭据重放续期、并行工具续轮与禁用额度桶。Global PAT 的 job token 单独计数。本仓已覆盖目录换版、撤权或到期后阻止旧请求发出。下一步按三种凭据核对实际撤权时刻与下一次生成结果。[本仓在途目录回归](../../src/proxy/forwarder/qoder_http_tests.rs#L1234) · [参考分站快照](https://github.com/shuishuipingan/qoder2api-hub/blob/2b0981c99166d681cdc8c9b38629c8c1b7306634/qoder_catalog.py#L1719) |
| CodeBuddy `codebuddy_oauth`、WorkBuddy `workbuddy_oauth`，各有国内与国际站 | 本仓按绑定账号的目录默认档发包，分别记录请求档和实际档。Hub 可保留目录接受的请求档位，cli2api 按模型选择档位及出站字段。workbuddy-switch 提供按站点扫描官方用量的实现，codebuddy2openai 与 WorkBuddy-Daily 分别可核对国内 Chat 和资源包到期。[本仓默认档合同](codebuddy-oauth.md#L333) · [本仓出站回归](../../src/proxy/codebuddy_runtime.rs#L1865) · [参考档位选择](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/workbuddy/mapping.go#L29) · [Hub 档位映射](https://github.com/niyouqianma/workbuddy2api-hub/blob/9990a7a98684cceb64daa40e90575a01b8317c31/wb_proxy.py#L17861) · [官方历史](https://github.com/changexbc/workbuddy-switch/blob/22b318c1f44b335c2222e444abcc2d0f74e160f7/crates/wb-switch-core/src/modules/official_usage.rs#L33) · [国内出站](https://github.com/HanHan666666/codebuddy2openai/blob/8804ad6a774be236c32647a08980866557d9b3dd/converter.py#L357) · [资源包到期](https://github.com/L0NE-6/WorkBuddy-Daily/blob/71bc8fe42a02c00e94b069c9da518f9c13422bf4/credits_report.py#L273) | 两产品两站的固定目标、透传和自动选择已按签名 Share 实发验收。字符串错误帧已有修复。用请求 low、目录默认 high 的组合核对 Share 的 requested / effective。按产品、站点和绑定凭据复查目录撤权及同日跨周期 credits。UID 相同也需分别验证目录、刷新和官方扣减记录。官方用量扫描已有 3000 行截断、跨窗口去重和停滞回归。[请求与出站档记录](../../src/proxy/forwarder.rs#L21592) · [用量扫描对照](../../src/clients/oauth/codebuddy.rs#L3407) |
| Trae 国内 SOLO `trae_solo`、国内 raw `trae_raw_chat`、国际 raw `trae_raw_chat_intl` | Hub 的 SOLO 用结构化工具，raw_chat 支持图片，国际 raw 有独立 Bearer 和数据面。本仓三个驱动各自绑定。SOLO 拒绝图片，raw 的文本工具模拟须显式开启。国内目录变更会撤销旧的准备结果，国际走显式模型。[参考 SOLO](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_proxy.py#L6324) · [参考 raw](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_client.py#L703) · [本仓 raw](../../src/proxy/trae/raw.rs) · [撤权及国际路径](../../src/proxy/forwarder/trae_r7_tests.rs#L145) | 国内目录的窗口、输出长度和图片声明已有绑定回归。按三条通道分别实测登录、轮换、模型、首段和工具第二轮。国际 raw 单验用户指定模型。新版 Hub 接受用户消息内联的 PNG、JPEG、WebP 和 GIF。按指定 function 和模型分别发送图片专有信息与无图对照，在同一账号上核对模型确实读到图片及对应计量。[Hub 图片限制](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_proxy.py#L6185) · [本仓 SOLO 入口](../../src/proxy/forwarder/trae_r6_tests.rs#L358) |
| GitHub Copilot `github_copilot` | CLIProxyAPI 将 Decisions 单独作为非流式操作。magpie 利用套餐与 SKU，教育账号可以与付费账号共享 plan 字符串。本仓管理端发现和生成前的校验已使用目录 `billing.restricted_to`、账号权益和端点，未知套餐显式标为 unverified。签名 Share 已复用绑定席位目录，并按固定或透传策略选择可见模型。[参考端点](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/copilot_executor.go#L315) · [参考 SKU](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/copilot_entitlement.go#L12) · [本仓回归](../../src/proxy/forwarder/copilot_native_tests.rs#L1366) | 有限 premium、组织池、套餐标签及 Share 月界已用官方回执形状离线验收。原生 Responses 的输出项 ID 和双工具续轮已有回环回归。用套餐升降级、企业域和短票轮换分别核对发现与生成。Decisions 需账号目录声明、已知调用方和真实非流终态，再单独定义操作。 |
| Kimi Code OAuth `kimi_code` | OmniRoute 从账号目录提取协议、effort、上下文和模态。CLIProxyAPI 的 Home 专项在其给定能力下把 K3 的 `max` 映射为 `high`。本仓管理端展示原始声明，Share 投影本地别名，实际请求按本仓 K3 参数合同发送。静态 Key 用独立的套餐配置。桌面仓 `55f5db084:src-tauri/src/services/kimi_oauth/mod.rs` 按账号配对 .com 和 .ai 域名，本仓 OAuth 固定使用 .com。[参考模型发现](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/tests/unit/kimi-coding-model-discovery.test.ts) · [Home 特定行为](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/kimi_home_model_capabilities_test.go#L52) · [本仓发现和生成](kimi-code.md) | 显式未完的目录和按实际目标投影的别名描述已有回环回归。国内账号再取同设备、同模型的目录、生成与撤权回执，核对声明默认档、本地默认档和逐次实际 effort。国际区另验同账号授权、生成及额度域名。原生 Responses 验工具第二轮及截断。OAuth 与静态套餐的周窗重放已做本地回归。 |
| Ollama Cloud `ollama_cloud` | 本仓用 Provider 的 Cloud key，把客户端请求桥接到 Chat。官方 daemon 的 Responses 路由另有 cloud passthrough 与 ChatHandler。9router 的本地 NDJSON 使用不同转换器。[官方路由](https://github.com/ollama/ollama/blob/b68b112bd8868d6278250d7d4bdfafa5cbf035c8/server/routes.go#L1925) · [9router NDJSON](https://github.com/decolua/9router/blob/eb712ca821f0ba6bc41043fbd14494c5af5daba5/open-sse/translator/response/ollama-to-openai.js) · [本仓流回归](../../src/proxy/forwarder/ollama_r5_tests.rs) | 保留 finish 后的合法尾部 usage，以及迟到内容应失败的回归。Cloud 原生 Responses 另用 Cloud key 验同模型工具第二轮、长度终止及计量。[端点证据](../../assets/contract/r7-conditional-research.json) |
| DeepSeek 导入账号 `deepseek_account`、API Key `deepseek_api` | 网页凭据支持会话复用，OmniRoute 对 FINISHED 后的搜索元数据留短暂读取窗口。本仓区分过期会话重建与 401，静态 Key 另走 Messages/Chat。两种凭据来源和域名分开验收。[参考尾帧](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/deepseek-web-done-terminator.ts#L34) · [本仓会话](../../src/proxy/deepseek_runtime.rs) · [独立端点研究](../../assets/contract/r7-conditional-research.json) | Web 编译、尾读、取消及 Share 对账已纳入回归。下一步用实际搜索请求核对引用到达延迟，复核 750 毫秒的取值，并对 401 与会话失效分别计数创建和生成。Key 的原生 Responses 需完整工具续轮和失败终态回执。 |
| Bedrock `aws_bedrock`、`nvidia`、`openrouter`、官方 Key `claude` / `codex`、Bearer `claude_auth` 和 Custom | Bedrock 有 AK/SK 和 bearer，两条凭据均进 Converse。流须校验 CRC、messageStop 和尾部 metadata。NVIDIA 的两个 Profile 与 OmniRoute 同走 Chat，参考目录为部分模型单列工具能力。参考 OpenRouter 的默认 Chat 和独立 key 验证，需和本仓按 Profile 使用的 Messages/Responses 区分。Custom bearer、Key、不同上游协议按具体绑定验收。[参考 Converse](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/bedrock.ts#L584) · [参考 OpenRouter](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/openrouter/index.ts) · [本仓 Bedrock](../../src/proxy/bedrock.rs#L360) · [Custom 及静态驱动](../../assets/contract/provider-registry.json) | 按凭据和驱动回归生成、工具和错误映射。公开目录单验可读性，凭据有效性用需要认证的操作检验。NVIDIA 按具体模型核对工具能力。Custom Gemini Native 已有候选分段回归，其他三种 Custom 上游现已按协议读取完整目录并拒绝错误信封。[参考 NVIDIA](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/nvidia/index.ts) · [本仓静态绑定](../../src/proxy/provider_ops/static_r5_tests.rs#L2) |
| OpenCode Zen `opencode_zen`、隐藏 Grok Web / Perplexity Web、退役 Gemini CLI `gemini_cli` | 首选 zen-gate 用免费目录按模型选择实际协议。本仓 Zen 不需要 OAuth 账号，等待合法终态及正常 EOF。cli2api 新增的 Go 用量窗口属于另一种账号与套餐。隐藏 Web 遇到替换旧文本的快照，先聚合再投影。退役 CLI 只有旧记录读兼容。[Zen 目录](https://github.com/LAGcomcom/zen-gate/blob/58fa1b7bd98662696ff92777c3c7e4957058b111/internal/lane/catalog.go#L48) · [Go 套餐窗口](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/opencode/quota.go#L162) · [参考协议收尾](https://github.com/LAGcomcom/zen-gate/blob/58fa1b7bd98662696ff92777c3c7e4957058b111/internal/lane/stream.go#L428) · [Perplexity 替换事件](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/perplexity-web/protocol.ts#L449) · [本仓 Web 会话](../../src/proxy/web_session.rs) · [退役说明](gemini-cli.md) | Zen 保留目录撤权、暂停续轮、缺终态回归。Web 若要提早发首段，先用替换和撤回样本验证已发文本的可修订性。退役 CLI 验旧记录读取和新建拒绝。 |
| 静态 Coding Plan 的 10 种产品与区域组合 | Kimi、智谱国内/国际、百炼国内/新加坡各走 Messages/Chat。MiniMax 国内/国际、火山北京、小米中国/新加坡走 Messages/Responses。参考小米 Token Plan 的 OpenAI 出站是 Chat。百炼和小米在本仓的额度来源标为 unavailable。[本仓 20 个 Profile](../../assets/contract/coding-plan-registry-manifest.json) · [参考小米出站](https://github.com/decolua/9router/blob/eb712ca821f0ba6bc41043fbd14494c5af5daba5/open-sse/executors/xiaomi-tokenplan.js#L13) · [逐套餐对照](#静态-coding-plan) | Kimi 两种凭据已有相同时间窗的离线对照，实号按同套餐、同一观测时刻核对。MiniMax 零倒计时已有双窗口回归，具名模型桶须按同站套餐核对作用域。其余按区域逐一验工具 ID、终态及缓存用量。火山分别测生成 key 和计量凭据。对缺官方额度的套餐保留未知状态。 |

### 账号取证顺序

操作索引中的 242 项都待实号验证，其中 233 项有本地夹具、9 项有历史证据。每项记录绑定账号的匿名标识、区域、实际模型、请求与响应、终态和用量来源。Cursor 和 Grok 的两组成对回执最先影响路由决策。[操作证据](../../assets/contract/provider-conformance-evidence.json) · [条件能力](../../assets/contract/r7-conditional-research.json)

1. **Cursor OAuth。** 通过管理员 `POST /api/providers/:id/fetch-models` 主动读取绑定账号的目录，记录 HTTP 状态、媒体类型、脱敏的目录形状和完整模型 ID。签名 Share 的 `GET /v1/models` 标记 `cursor_local_selectors`，其结果可作本地选择器对照。OmniRoute 还发送桌面客户端元数据，当前最小 JSON 请求能否在各账号得到目录须以实号核对。分别取两个绑定的可见模型，再取同一绑定的撤权或空目录及对应模型的一次生成结果。只有对上游可见性、撤权和实际可调用性的关系取得证据后，才调整 OAuth 对外目录与推理选模。SDK 独立验收凭据轮换和精确 `-fast` ID。[管理入口](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/cursor_models.rs) · [选择器](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/model.rs) · [OmniRoute 的 JSON 请求与人工补项](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/src/lib/providerModels/cursorAvailableModels.ts#L96)
2. **Grok OAuth direct。** 本仓已把普通 502/503 与 429 分开。429 的冷却时长区分请求和 token 窗口，冷却作用于整个绑定账号。sub2api 有按模型处理容量压力的分支。先拿同账号、同窗、模型 A 被限与 B 仍可用的成对样本，并以账号全局耗尽作反例。有可信范围时再按模型记录，两个 Share 按相同的实际模型验证范围。现有 direct 超时与慢下游回归一起保留。[本仓冷却写入](../../src/proxy/forwarder.rs#L20675) · [429 回环](../../src/proxy/forwarder/grok_r6_tests.rs#L398) · [参考模型范围](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/openai_gateway_grok.go#L2002)
3. **Kimi Code 国内 OAuth。** 同一次主动拉取后，通过签名 Share 检查目录时间和别名，再对已适配模型做一次实际生成。优先收集高速档或 K3 从目录消失前后的成对回执，区分目录更新、套餐撤权与生成端暂时失败。OmniRoute 的目录测试使用 0.26.0 客户端元数据，本仓请求使用 `KimiCLI/1.37.0`。取证时记录实际版本，把目录声明的 effort 与出站字段、上游结果逐项核对。[Kimi 发现和生成](kimi-code.md)
4. **渠道扩展。** Trae SOLO 用同账号无图请求对照图片理解。Kimi 国际区成对验证授权、推理和额度域名。Ollama Cloud 原生 Responses 用 Cloud key 验证第二轮工具结果，Gemini 自动续段先核清两段 token 是增量还是累计。每份回执记录账号类型、区域、实际模型、协议、生成次数、终态和用量来源，再按对应 Profile 的操作证据评审实验标记。[Trae SOLO](trae-solo.md) · [Kimi](kimi-code.md) · [Ollama daemon 的 Responses 路由](https://github.com/ollama/ollama/blob/b68b112bd8868d6278250d7d4bdfafa5cbf035c8/server/routes.go#L1925) · [OpenCode 检查点续段](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/src/protocols/gemini.ts#L798)
5. **单独的工具操作。** Copilot Decisions 需同一席位的目录声明、实际调用方和非流式结束响应。Kiro ToolSearch 需包含第一次返回的工具引用和第二次模型选用该工具的回执，Amazon Q 的权益单独核对。[逐类验收](#各账号类型的后续验收)

## 上轮已实施的目录改进

以下记录进入本次分析时已经存在的目录与 Web 改动，以及当时的复现数据。

| 范围 | 实施前的差距 | 工作树的实现与验收 |
| --- | --- | --- |
| Kimi Code · Share 准入 | 目录撤空后，测试预期已登记的 `kimi-k3` 收到模拟上游 403，实际先收到 Share 本地 409。失败夹具的 SQLite 标记为 `shadow_verified`。同一二进制、同一用例仅在该进程启用已提交的 SQLite 后通过，包括两次目录请求、一次发往 `k3` 的生成和上游 403。 | 同一套签名请求分别验证两种 SQLite 状态。已提交时，已登记的 `kimi-k3` 只向模拟上游发一次 `k3` 请求并收到 403。shadow 时在本地返回 `409 CAPABILITY_UPGRADE_REQUIRED`，生成次数为零。未登记的模型在两种状态下均得到本地 400。 [Kimi 正反用例](../../src/api/mod.rs#L5609) · [Share 准入写入](../../src/state/share_value_quota.rs#L2273) · [SQLite 要求](../../src/repository/server_sqlite/capability_context.rs#L69) · [可复用的夹具](../../src/state/share_capability_tests.rs#L2) |
| 通用 Share · 路由策略与别名 | Antigravity IDE、Agy CLI 和 GitHub Copilot 的签名 `GET /v1/models?app=claude` 都列出了 `mode`，以及 `single` 或 `passthrough`。通用目录读取器把 `modelMapping` 同时当路由策略和旧式别名表，把控制字段的键和值加入结果。 | 目录读取器识别固定上游、旧式直接映射、嵌套 mappings 与启用规则中的具体模型名。控制字段、禁用规则和通配模式不生成模型。显式模型 ID 可继续使用与策略值相同的文字。 [模型收集器](../../src/api/models.rs#L418) · [现行路由策略](../../src/domain/providers/model_routing.rs#L58) · [参考按已注册模型列举](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/registry/model_registry.go#L1579) |
| Antigravity IDE、Agy CLI · 模型撤权 | 两条通道均把 `disabled:true`、`available:false`、`authorized:false`、`isInternal:true` 和非对象行解析为模型。即使被禁用的一行还声明 `supportsWebSearch:true`，该能力也进入描述符。后续账号能力观察又按描述符是否存在判断目录和模型族。CLIProxyAPI 在加入可用目录前先收集明确拒绝的 ID。 | 明确拒绝优先于大小写或资源前缀不同的同一 ID。被拒绝的 ID 也不能通过弃用别名写入搜索能力。仅含拒绝项的完整回执发布空目录，非对象描述符返回发现错误。收到账号级 401/403 后，同凭据后续暂时失败不能恢复被拒绝前的缓存。 [本仓解析](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/antigravity_models.rs#L644) · [账号能力写入](../../src/state.rs#L6966) · [参考状态字段](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/sdk/auth/antigravity_catalog_models.go#L22) · [参考处理顺序](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/sdk/auth/antigravity_models.go#L519) |
| Copilot、Antigravity IDE、Agy CLI · 绑定账号目录 | 管理端按绑定席位或 Google 账号查询。上述三个产品的 Claude 入口 Share 读取本地配置，样本中的 `configured-only` 均被列出，响应缺少目录来源。Copilot 已在生成前检查席位的套餐和端点，受影响的是客户端选模。Google 两条通道的 Gemini List/Get 又从同一选择结果生成。 | 签名目录复用绑定席位或项目的管理发现和来源时间。透传列出当前可见 ID，固定策略要求实际目标存在，并将明确定义的客户端别名映射到目标能力。空目录撤下配置项。Copilot 的短票、目录与套餐检查继续由推理路径执行。IDE 和 Agy 分别验签名 List/Get。 [管理端入口](../../src/api/providers.rs#L3578) · [签名目录](../../src/api/models.rs#L98) · [Gemini List/Get](../../src/api/models.rs#L21) · [Copilot 席位与发包回归](../../src/proxy/forwarder/copilot_native_tests.rs#L1366) · [参考席位样本](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/copilot_plan_models_test.go#L15) |
| Google API Key、Custom Gemini Native · 分页发现 | 通用发现只发一次 GET。第一页带 `nextPageToken` 时第二页模型消失；HTTP 200 的错误对象、坏模型行及真实空数组都能成为成功空目录。OmniRoute 有实际发两次请求的回归。 | 沿用绑定鉴权读取所有页，在一次操作时限内最多读取 16 页、合计 8 MiB。完整空数组有效，重复 ID 去重。异常行、方法矛盾、重复 token、后页 HTTP 错误及任一预算耗尽均返回错误，半份目录不会被发布。 [分页实现与失败回归](../../src/api/providers/gemini_catalog.rs) [分页请求](../../src/api/providers/http_catalog.rs) · [逐行校验](../../src/api/providers/gemini_catalog.rs#L36) · [参考两页与重复 token](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/tests/unit/provider-models-route.test.ts#L1161) · [本仓不完整页回归](../../src/api/providers/gemini_catalog.rs#L119) |
| 四种 Gemini 入口 · 逐模型方法 | 同一个 Custom 原生绑定，管理 API 读到某模型仅声明 `embedContent`，Share 对这个模型却列出生成、流式生成和计数三项。List 和 Get 都将驱动级的固定数组写到每个模型。原生驱动本身可以接收嵌入动作。 | 原生 List/Get 取模型声明与驱动实际动作的交集。仅嵌入的模型可列出 embedContent，缺声明显示空方法表。原生固定路由只公开可用于实际 URL 的模型资源名。两条 OAuth 和 Custom 转换桥各沿用自己的动作合同。 [双 Profile 签名回归](../../src/api/gemini_bound_catalog_tests.rs) [Share 模型投影](../../src/api/models.rs#L64) · [驱动动作](../../src/domain/providers/gemini_ingress.rs#L65) · [参考按模型读取方法](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/src/lib/providerModels/geminiModelsParser.ts#L55) |
| Kiro、Amazon Q · 模型上限 | 管理端和首选参考 kiro.rs 均保留每个模型的输入、输出上限。Share 只遍历 ID，两个限制都置空，每行统一标成 text/image。参考夹具中一个模型为 200,000 输入、64,000 输出，另一行仅有 ID。 | Kiro Share 使用逐模型描述符。输入与输出上限可独立缺省。管理端分别保留模型声明与驱动支持的输入类型，Share 公布两者交集。Amazon Q 从自己的目录投影两个 token 上限。 [Kiro 描述符](../../src/clients/oauth/kiro_runtime.rs) [Kiro 管理输出](../../src/api/providers.rs#L5156) · [Share 投影](../../src/api/mod.rs#L1748) · [参考双模型夹具](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/kiro/model/available_models.rs#L65) |
| Cursor、Qoder、Kimi · 已保存供应商选模 | Cursor、Qoder、Kimi 的管理 API 已在工作树中支持发现。固定模型编辑器只为 Buddy 和 Zen 接入动态选项，其余走文本框。现有 `fetch_models_for_config` 只接收 URL 与 Key，无法表达这些绑定账号的站点、代次及专用驱动。 | Cursor OAuth、Cursor SDK Key、Qoder、Kimi 的固定模型编辑器通过已保存的 App、供应商修订和运行时指纹读取目录。切换未保存的绑定会停用旧结果，可继续手工编辑。Qoder 展示公开名及路由键，选中后只更新草稿。 [Web 命令](../../src/api/invoke/handlers.rs) · [编辑控件](../../web-src/src/server/providers/bundles/SavedModelSelector.tsx) [编辑器](../../web-src/src/server/providers/bundles/ProviderBundleEditor.tsx#L1674) · [普通文本回退](../../web-src/src/server/providers/bundles/BuddyModelSelector.tsx#L72) · [旧发现命令](../../src/api/invoke/handlers.rs#L413) · [Web API](../../web-src/src/lib/api/providers.ts#L499) |

### 实施前的本地复现

- **Share 目录。** 使用修复前工作树编出的库、正式签名路由、模拟账号和本机上游。三个产品各测旧记录、固定上游 `chosen-upstream` 和显式透传，共 9 次。旧记录返回 `configured-only, mode, single`，固定策略多返回 `chosen-upstream`，透传返回 `configured-only, mode, passthrough`。9 次均为 HTTP 200，每次读取期间模拟目录调用增量为 0。另以相同样本核对两条 Google 通道的正式目录客户端，两者各解析出全部 6 行；Copilot 目录客户端从模拟席位回执解析出 `returned-by-account`。这些样本分别检验目录展示和上游字段解析，生成授权由专用转发回归覆盖。[签名发现入口](../../src/api/mod.rs#L1484) · [本地模型来源](../../src/api/models.rs#L367) · [Copilot 目录解析](../../src/clients/oauth/copilot_models.rs#L276)
- **Gemini 管理 API。** 以隔离配置启动修复前的二进制，创建指向本机模拟上游的 Custom Gemini Native，通过 `POST /api/providers/:id/fetch-models` 给出 6 种回执。两页仅返回第一页的 `first`。显式空数组、`{}`、缺 ID 的单行和带 `error` 的对象均返回空列表。两个同 ID 行返回两个 `same`。6 次均为 HTTP 200、`outcome=success`、`source=upstream`、`stale=false`，各发一次目录 GET。Google 官方 Key 的影响按同一驱动和路径推导，线上分页次数待账号观测。[驱动与 Profile](../../assets/contract/provider-registry.json) · [目录 URL](../../src/proxy/adapters.rs#L617) · [成功响应](../../src/api/providers.rs#L1002)
- **Gemini Share。** 另建启用透传的 Custom Gemini Native，给 `embed-only`、`text-only` 两个模型分别返回 `["embedContent"]` 和 `["generateContent","countTokens"]`。管理 API 的原始行保留了两组区别。签名 `GET /v1beta/models` 和 `GET /v1beta/models/embed-only` 对嵌入模型均返回 `["generateContent","streamGenerateContent","countTokens"]`；List 还列出 `models/mode` 与 `models/passthrough`。两个 Share 请求期间模拟上游调用增量为 0。[Gemini List/Get 入口](../../src/api/mod.rs#L6648) · [响应构造](../../src/api/models.rs#L64)

Claude OAuth 的 requested/effective effort、Codex 的 WS 协商和重置券、Grok direct 超时、Qoder 三种凭据的续轮，以及 Buddy 两产品两站的终态和用量已有本地实现。下一批实号取证优先验证 Cursor/Kimi 同账号目录撤权与实际生成、Grok 同窗两模型的限流范围，以及 Buddy 同站点的额度跨周期扣减。Trae SOLO 图片、Ollama Cloud 原生 Responses、Kimi 国际域和 Copilot Decisions 分别按自己的操作门槛验收。242 条操作记录均为 `live_pending`，实验标签按对应 Profile 的真实操作回执评审。[逐类矩阵](#各账号类型的后续验收) · [账号取证顺序](#账号取证顺序) · [操作证据](../../assets/contract/provider-conformance-evidence.json)

## 分析开始时已有的后端与 Web 改动（2026-12-02）

开始本次对照时，以下改动已在工作树中。产品合同含 29 个 ProviderType、49 个 ProviderType/App 组合和 93 个 Profile。下表记录各改动的正式入口和已有回归。上轮目录与选模的改动另表记录。[已有目录改动](#上轮已实施的目录改进) · [产品覆盖](coverage.md)

| 供应商 | 触发条件与当前行为 | 实现与验收 |
| --- | --- | --- |
| DeepSeek Web 导入账号 | 已发出生成的流式、整包和工具请求共用一条请求记录。截断或终态后追加正文结算为 502，客户端取消结算为 499，已观察到的 token 标为估算。FINISHED 后最多等待 750 毫秒收齐引用，超时到达时跳过尚未收完的行。 | 12 组尾帧组合及 3 组取消用例各只生成一次。重读转发路径落盘的数据后，请求 ID、终态、token 总数和 Share 的一次扣量仍吻合。[转发](../../src/proxy/forwarder.rs) · [回归](../../src/proxy/forwarder/deepseek_settlement_tests.rs) |
| Claude OAuth | 主动查询的 1% 与生成响应头的 0.01 均表示已用 1%。按模型返回的 Fable、Opus、Sonnet 周窗独立展示。具备原始主动回执的旧快照可以重算。Share 的账号周期继续取账号级周窗。 | 核对主动、被动、模型专属周窗、旧数据恢复，以及请求和实际推理等级的 Share 导出。[额度](../../src/domain/accounts/claude_quota.rs) · [Share 周期](../../src/domain/sharing/quota_cycle_source.rs) · [推理等级](../../src/proxy/forwarder/claude_effort_tests.rs) |
| GitHub Copilot | 同一席位回执决定套餐标签、premium 精确余量及展示状态。缺消费读数、无限、组织池可用分别显示，已明确的组织池耗尽单独标记。只有当前账号、域名及短票代次的官方回执能提供 Share 月界，回执的有限额度和结束时间都要与缓存档位相符。 | 检查精度、过期和重复回执，并用“缓存有月界、原始回执缺月界”作为反例。旧快照只在原始凭据范围和取数时刻相符时重算。[回执解析](../../src/domain/accounts/copilot/quota.rs) · [Share 月界](../../src/domain/sharing/quota_cycle_source.rs) · [卡片](../../web-src/src/components/CopilotQuotaFooter.tsx) |
| Kimi Code OAuth、静态 Kimi Coding Plan | 新旧回执共用一个解析器。5 小时、1 天、7 天、月总及月代码各有独立窗口。相容的次数和比例可以并存，例如显示 40/100 次、40.12%。只有唯一、有效的账号级七天结束时间能同步 Share。重放和重启保留已扣用量。 | 两种凭据各自取数，OAuth 供应商卡按绑定账号与代次查询。旧 OAuth 快照可按原回执和原时间重算。只有月窗、模型周窗或互相矛盾的周界都有回归。[统一窗口](../../src/domain/providers/coding_plan/kimi.rs) · [Share 重放](../../src/domain/sharing/shares.rs) · [供应商卡](../../web-src/src/server/providers/bundles/ProviderBundleCard.tsx) |
| Kimi Code OAuth 模型发现 | 管理端原先将陌生上游 ID 列成可选项，某些缺少目录数组的响应也会显示为成功空目录。现主动查询绑定账号，返回已适配的上游 ID、显示名与原始描述。签名 Share 使用同一份目录展开别名，刷新得到空数组时立即撤下旧选项。 | 分别核对授权头、设备头、目录时间、上游请求数和账号观察。账号重建、换票或换设备时丢弃迟到的目录或旧缓存。排队的刷新在取得账号锁时复核原凭据。静态 Kimi Coding Plan 仍按套餐 Profile 发现。[管理入口](../../src/api/providers.rs#L4137) · [回环](../../src/api/mod.rs#L4998) · [推理选模](../../src/proxy/kimi.rs#L51) |
| OpenAI / Codex OAuth | 五小时已用 90% 在倒计时 15,300 和 15,301 秒下都显示 90%。读取主动与被动额度时沿用上游的已用百分比。仅有相对重置时间时按本次观测时间换算。旧主动快照按原始字段、当时会触发翻转的条件和取数时间校正。 | 限流标志、七天窗口与重置券确认各自取证。重复兑换回执只触发一次 Share 周期重置。[主动额度](../../src/clients/oauth/quota.rs) · [被动与旧快照](../../src/domain/accounts/codex_quota.rs) · [兑换对账](../../src/state/account_reset/reconciliation.rs) |
| Antigravity IDE | `retrieveUserQuota` 只有区间 [0, 1] 内的数值能成为已测余量。剩余 0、0.25、1 分别显示已用 100%、75%、0%。缺失、非数值、越界模型进入“待观测”，混合回执保留可测模型；所有具名桶缺少有效读数时清除旧汇总。 | 覆盖模型容量、旧快照、Web 与 Share。Agy 的 Summary 和 IDE 的模型目录各有独立解析与回归。[IDE](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/domain/accounts/antigravity_quota.rs) · [Web](../../src/api/subscription_quota.rs) · [Share](../../src/domain/sharing/router_contract.rs) · [Agy](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/quota/agy.rs) |
| Kiro、Amazon Q | 实际匹配的停止序列可跨纯用量尾帧及重复的停止通知保留。上游明确拒答时，以拒答结束并清除匹配串。 | 两个独立 Provider 通过 Messages 正式入口接收 AWS EventStream。交换停止与用量顺序，覆盖缺串、重复和拒答，检查非流响应和 SSE 末帧的匹配串及生成次数。两条请求的最终日志各记 9 个输出 token。[终止状态](../../src/proxy/kiro/response.rs) · [转发回归](../../src/proxy/forwarder/kiro_feature_tests.rs) |
| Cursor OAuth、SDK Key | 原管理端对两个绑定的模型拉取都可能返回 501。OAuth 现在用绑定账号查询 `AvailableModels`，保留大小写、effort 和 `-fast` 后缀。上游空目录返回零项。SDK Key 主动刷新写入该凭据的目录缓存。 | OAuth Share 标注本地选择器来源，SDK Share 从同一份目录派生别名。账号重建、取数时换票、空目录和撤权有独立断言。[控制面](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/cursor_models.rs) · [正式入口回归](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/providers/cursor_catalog_tests.rs) |
| Qoder Global OAuth、Global PAT、CN OAuth | 管理员拉取原本也走到 501，签名 Share 和推理已有 COSY 账号目录。管理入口现复用绑定账号、站点及凭据代次相同的目录，给出公开名称和实际路由键。 | 同一份目录下 `glm-5.3` 的路由键为 `gmodel`。chat 屏蔽的模型及只出现在 app 场景的模型不会进入可选项，空目录保持为空。既有目录有效期内，管理和 Share 读取产生一次上游目录请求。[管理入口](../../src/api/providers.rs#L4207) · [目录投影](../../src/proxy/qoder_runtime.rs#L260) · [三通道回归](../../src/api/mod.rs#L6325) |

Buddy 国内与国际的 SSE 错误、Ollama/Kimi 的 Chat 尾帧、Google Key/Custom 的 Gemini 分段、Grok direct 的读取超时、Antigravity/Agy 的工具签名以及 MiniMax 双窗口已列入整体现有回归。Cursor 的 SDK 与 OAuth、Qoder 三种凭据、Trae IDE/SOLO 和其他静态绑定沿用各自的请求入口。[已有修复及样本](#工作树已有的修复) · [所有账号的逐项验收](#各账号类型的后续验收)

### 上轮验证记录

Kimi 的 69 项定向后端测试已通过。此前整套回归中唯一失败的 403 用例现按独立 SQLite 状态分别断言上游 403 和本地 409。目录专项回归覆盖带空格与加号的分页 token、仅嵌入方法的签名请求、撤权、账号隔离，以及按模型缺省的 Kiro 上下文上限。Web 选模按管理命令、TypeScript 类型检查和生产构建验收。实号状态以操作证据记录为准。[本地 Gemini 回环](../../src/api/gemini_bound_catalog_tests.rs) · [操作证据](../../assets/contract/provider-conformance-evidence.json)

### 专项复核

- **Cursor 的管理端 501。** 基线的管理入口已通过驱动能力检查，随后调用通用发现。该路径只能为常规上游协议拼出目录 URL，Cursor 的 `Special` 协议返回空值并触发 501。两个凭据现分别走账号 OAuth RPC 和 SDK 公共 API。只有 SDK 的新鲜目录会影响推理时传递完整 `-fast` ID 的决定。[原错误出口](../../src/proxy/provider_ops.rs#L1002) · [通用 URL](../../src/proxy/adapters.rs#L617) · [管理发现](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/api/cursor_models.rs) · [推理使用目录的条件](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/agent_driver.rs#L194)
- **Kimi 的发现与推理权限。** `codex.kimi_code` Profile 默认固定上游模型，显式选择 `passthrough` 后，未登记的 ID 在本地返回 400。没有 Profile 的旧记录可能从本地目录推导出固定模型，分析请求时需查看编译后的 `model_policy`。成功空目录会撤下 Share 的所有别名，并写入当前无可选模型的观测。能力面板记录该身份的取数时刻，有效期 24 小时。对已经登记的模型，生成入口仍然按别名构造出站请求。将目录缺项升级为发包前的拒绝条件，需要先查清同一账号的目录是否完整、撤权多久可见，以及当时生成端点的结果。临时失败返回的旧目录带取数时间；协议漂移和权威空数组可以在管理及 Share 输出中区分。[旧记录的固定模型](../../src/domain/providers/model_routing.rs#L109) · [本仓模型映射](../../src/proxy/kimi.rs#L51) · [账号目录](../../src/state.rs) · [管理与 Share 回归](../../src/api/mod.rs#L5609)
- **Codex 的过载与 WS。** 取两种正式 Responses 输入：HTTP 503 带 `Retry-After: 326`，以及成功建立 SSE 后的同一过载错误。等待超过本地重试预算时，两者都向调用方返回 326 秒且只发送一次。原生 WS 已测已发出的 `response.create` 遇过载不转 HTTP 重放。参考 CLIProxyAPI 在明确为终止性过载时发送错误负载和 1013 关闭帧。本仓若在已开始输出或可继续使用的会话上主动断开，会改变客户端的重连条件；是否需要新增 1013 仍需指定客户端版本的重连与生成次数样本。[本仓退避](../../src/proxy/forwarder/codex62_tests.rs) · [原生 WS](../../src/proxy/forwarder/codex_r4_tests.rs) · [参考关闭码回归](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/sdk/api/handlers/openai/openai_responses_websocket_overload_test.go#L179)
- **Kiro 图片。** 用现有离线测量连续五次处理同一张 768×768 合成 PNG。未优化测试构建的单次耗时中位数为 1.353 秒，范围 1.346–1.356 秒。输入、输出 base64 字段分别为 2,360,592 和 263,636 字节，请求预算记录的峰值为 26,523,451 字节，每次释放后归零。目前同一请求仅保留最后一次重复图片，跨请求会重新处理。在这五次刻意重复的输入上，若保存首次输出，后四次具备复用条件，每条缓存至少占用该输出字段的字节。是否值得启用进程级缓存，还需实际图片重复率与保留时长。[本仓测量](../../src/proxy/kiro/image.rs) · [参考缓存](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/image_resize.rs#L150)
- **其余请求入口。** Cursor 已有凭据轮换、热续接与并发冷重建的隔离回归。Qoder 的三种凭据分别验证可消费额度与 Share 准入。Trae raw 和 SOLO 分别验证多模态输入和权益。Bedrock 两种静态凭据、Zen 空闲取消及静态套餐按独立驱动走回环。所用输入和各通道的待验操作详列在矩阵中。[Cursor](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/agent_driver.rs) · [Qoder](../../src/proxy/forwarder/qoder_http_tests.rs) · [Trae](../../src/proxy/forwarder/trae_r6_tests.rs) · [静态供应商](../../src/proxy/provider_ops/static_r5_tests.rs) · [逐类验收](#各账号类型的后续验收)

## 上轮实施前的对照（2026-12-02）

以下对照记录的是开始本批实施前的输入、输出和验收设计，以 `main@7149228` 及当时的未提交工作树为基线。20 个本地参考仓的提交、入口和取证范围见下表。[参考仓与提交](#参考快照与基线验证) · [逐类对照和验收](#各账号类型的后续验收)

Rust 账号清单有 22 类。15 类原生 OAuth 加上 DeepSeek 导入账号共 16 类，由 Account 持有推理凭据。Cursor SDK Key、Ollama Cloud、Bedrock、NVIDIA、DeepSeek API 的推理凭据由 Provider 持有。另有退役 Gemini CLI 的历史记录。再核对官方 API Key、Custom、OpenCode Zen、隐藏 Web 和静态 Coding Plan，产品要求覆盖 29 个 ProviderType、42 个 ProviderType/App 组合，Registry 有 40 个 family、93 个 Profile。42 个组合中有 2 个 Gemini 入口，分别为 Antigravity OAuth 和 Google Gemini API Key。显式 Custom 通过 Registry 的 Profile 提供第 3 个 Gemini 入口，其可用操作由绑定驱动决定。[账号清单](../../src/domain/accounts/managers.rs#L1052) · [产品覆盖](coverage.md) · [Registry](../../assets/contract/provider-registry.json) · [Gemini 入口](../../src/domain/providers/gemini_ingress.rs)

### 合入顺序

| 优先级 | 工作与范围 | 完成条件 |
| --- | --- | --- |
| P0 · 恢复构建 | 修复 DeepSeek 非流式响应的编译错误，在同一构建上验证普通流、带工具的流和非流式请求的结算。 | 原工作树通过编译。对截断、非法尾帧、正常收尾和取消，每次生成只留下一个符合实际结果的请求记录，Share 用量与记录一致。 |
| P1 · 验收已有 Claude / Copilot 改动 | 复测 Claude 主动与被动额度、模型周窗和旧快照，复测 Copilot 的 premium 余量、未知额度和组织池。 | 账号卡、Share 周期及导出使用对应身份和窗口。Claude 模型子额度单独展示。Copilot 只采纳当前凭据代次对应的月度重置时间。 |
| P1 · Kimi Code 与 Kimi Coding Plan | 先核准两种凭据下的窗口字段与单位，再统一筛选可供 Share 使用的账号级周窗。 | 两条凭据路径对同一份受支持回执显示相同窗口。只同步唯一有效的周界。重复刷新保留 Share 已用量，冲突时沿用上次可信周期及其到期时间。 |
| P1 · OpenAI / Codex OAuth | 核对主动查询的五小时已用百分比，消除单靠剩余时间翻转数值的歧义。 | 同一窗口的主动回执与被动事件可对账。限流、已确认兑换和重放兑换回执各有独立断言。 |
| P1 · Antigravity IDE | 缺失、越界、显式为零的模型桶分别处理，贯穿账号汇总、能力观测和 Web 展示。 | 缺少有效分数的桶显示未知，明确耗尽的桶显示已用 100%。IDE、Agy 和模型目录三种响应各有自己的夹具。 |
| P2 · Kiro 与共用解码器的 Amazon Q | 收到纯用量元数据时保留先前已收到的停止序列。 | 交换终止元数据与用量元数据的顺序，Messages 整包与 SSE 末帧均保留实际匹配串和用量。 |
| P2 · 需要账号回执的能力 | Cursor OAuth 的账号目录、Grok 429 的作用域先取证，再决定是否调整发现或准入。Trae SOLO 图片、Kimi 国际站、Ollama Cloud Responses 和 Gemini 自动续段按独立通道排在其后。 | 每项均能指出绑定账号、实际入口和模型，并有一次成功及相应的撤权、截断或取消对照。[各通道验收](#各账号类型的后续验收) |

### DeepSeek、Claude 和 Copilot 的工作树状态

- **DeepSeek Web。** 当前 `forward_claude_deepseek_metered` 已在发送生成请求时建立 `DeepSeekGenerationLog`，聚合失败调用 `fail`，下游取消由守卫结算。工具流和整包共用聚合，普通流与聚合共用解码器，在 FINISHED 或 DONE 后启动固定 750 毫秒的尾读。OmniRoute 的实现为搜索引用保留同样的等待窗口。原工作树运行库测试时，在整包分支 `axum::Json(message).into_response()` 因缺少作用域内的 `IntoResponse` 报 E0599，测试尚未执行。恢复编译后应核对生成计数、最终日志、已观察 token 的估算标志、取消后的 Share 计量，以及引用落在期限内外的结果。[上游发送与结算](../../src/proxy/forwarder.rs#L26336) · [整包返回](../../src/proxy/forwarder.rs#L26498) · [统一解码与尾读](../../src/proxy/deepseek/mod.rs) · [参考计时器](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/deepseek-web-done-terminator.ts)
- **Claude OAuth。** 主动查询已按百分数除以 100，模型范围的周窗按 `limits[].scope` 提取，持久化兼容逻辑可用旧回执重算，生成响应头另走比例解析器。下一步验同账号主动 1% 与被动 0.01、模型专属周窗与账号级周窗的不同结束时间、旧快照重载，以及 Share 本周期累计值。请求/实际推理等级已在 `7149228` 单独实现。[主动窗口与旧数据](../../src/domain/accounts/claude_quota.rs#L80) · 桌面参考 `55f5db084:src-tauri/src/services/subscription.rs:551` [来源](../../SOURCE_PROVENANCE.json) · [生成响应头](../../src/proxy/claude_quota_headers.rs) · [Web 的 1% 回归](../../src/api/subscription_quota.rs#L514) · [推理等级及 Share 导出](../../src/proxy/forwarder/claude_effort_tests.rs)
- **GitHub Copilot。** 模型权益和额度标签已共用 `usage_tier`。premium 解析优先精确余量，按回执区分有限、缺消费数据、无配额、无限及组织池可用／耗尽。Share 月界另核对当前身份、短票代次、官方原始回执与有限窗口。用 magpie 的 Pro、Max 和企业样本回归。重点复测组织池未知数值的 Web 文案、付费超额许可与套餐内已用量的区别，以及旧月份或上一代短票的回执晚到。缺消费数字的窗口应投影为带来源的提示。[套餐判定](../../src/domain/accounts/copilot.rs#L106) · [premium 解析](../../src/clients/oauth/quota.rs#L4748) · [Share 条件](../../src/domain/sharing/quota_cycle_source.rs#L336) · [Web 展示](../../web-src/src/components/CopilotQuotaFooter.tsx#L182) · [参考席位回执](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/copilot_usage_test.go#L48)

### Kimi 的同一份回执在三条路径上得到不同结果

OAuth 走带设备身份的 Bearer 请求，静态套餐走 Provider 的 `x-api-key`。二者都读取 `/coding/v1/usages`，返回值分别进入 `AccountQuota` 和 `CodingPlanQuotaView`。当前只有静态解析器读取 `usages.limit_*`。两条路径又共用只检查顶层 `usage` 和 `seven_day` 的 Share 周界提取器。cli2api 的账号执行器和 magpie 的套餐适配器都读取嵌套的比例窗口。magpie 的实际回执样本还同时含有按次数和按比例报告的五小时窗。[OAuth 入口](../../src/clients/oauth/quota.rs#L1843) · [静态凭据请求](../../src/clients/coding_plan_quota.rs#L668) · [静态解析器](../../src/domain/providers/coding_plan.rs#L695) · [Share 周界](../../src/domain/sharing/quota_cycle_source.rs#L450) · [cli2api 账号实现](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/kimi/quota.go#L32) · [magpie 回执](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/planquota_test.go#L462)

| 输入与作用域 | OAuth 账号 | 静态套餐 | 对 Share 的影响 |
| --- | --- | --- | --- |
| 只有 `usages`。5h、7d、月总、月代码的 `used_ratio` 依次为 0.125、0.75、0.90、0.10，7d 有合法的未来 `reset_time` | 解析出 0 个窗口。刷新记录未知观测，已有读数保留原时间 | 显示 12.5%、75%、90%、10%，保留两个不同的月范围 | 首次绑定无法从这份回执建立周界，已有周期仍取决于此前取得的证据 |
| 旧 `usage` 只有 `limit="100", used="12", resetTime` | 已用 12% | 缺 `remaining`，整份解析失败 | 独立的周界函数能识别该时间，但静态刷新先失败，无法发布这份新快照 |
| `limits[]` 声明 300 分钟已用 40%、1 天已用 99% | 两个按位置命名的桶，缺名称时显示 Rate limit 1 / 2 | 两项都当作 FiveHour 候选，显示最大值 99% 的“五小时” | 两个短窗都不构成账号周界 |
| 顶层次数周窗和 `usages.limit_7d` 给出不同结束时间 | 只取顶层 | 有顶层周窗即跳过嵌套周窗 | 当前只采纳顶层时间，漏掉来源冲突 |

**实施与验收。** 将字段单位、窗口时长、月总／月代码范围及样本时间解析为同一套领域数据，分别投影到账号卡、静态套餐和 Share。两种凭据各自鉴权和写入。合法次数能从 `used` 或 `remaining` 推导，已知比例保留精度。按窗口声明区分五小时与一天，无法表达的新时长先保留原始范围。对同一窗口补全相容的次数、比例和重置时刻，有歧义的字段保留来源。Share 只取唯一、未过期的账号级七天边界。增加旧格式、显式零、只有月窗、混合时长和相互矛盾的回执，以及正常刷新、重启和重复回执后 Share 的已用量对照。[现有静态单位回归](../../src/domain/providers/coding_plan.rs#L1626) · [缺窗口的账号回归](../../src/proxy/forwarder/kimi_r7_tests.rs#L328) · [参考窗口时长](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/planquota.go#L617)

### Codex 的短窗已用百分比会随倒计时翻转

主动 `/wham/usage` 把 `allowed`、`limit_reached` 单独保存。计算五小时窗口时，只要剩余时间比例超过 85%、报告的已用比例超过 50%，且两者相差不足 25 个百分点，就把 `used_percent` 改为 `100 - used_percent`。被动 `rate_limits.updated` 按原百分比读取。以 18,000 秒的窗口为例，已用 90%，剩余 15,300 秒时主动读到 90%，多一秒则读到 10%。已用 100%、剩余 17,940 秒时主动读到 0%，被动仍是 100%。原单测特意覆盖了最后这种“刚重置”的解释。codex2api 将 `UsedPercent` 原值和重置时刻分别保存，magpie 也独立处理消费比例与准入标志。[本仓主动取值](../../src/clients/oauth/quota.rs#L5257) · [原有断言](../../src/clients/oauth/quota.rs#L9498) · [被动窗口](../../src/domain/accounts/codex_quota.rs#L281) · [codex2api 主动取值](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/proxy/usage_wham.go#L703) · [magpie 窗口](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/subscription_usage.go#L1554)

**实施与验收。** 保存上游已用值、窗口长度、重置时刻和取数时间。需要兼容旧上游报告剩余额度的情况，须能由独立字段或已确认回执识别该格式。两种状态可以有相同的倒计时。重放 0%、1%、90%、100%，覆盖 85% 阈值两侧、耗尽标志和主动/被动乱序。上述模拟输入均未兑换重置券。Share 周期沿用独立的七天窗口和已确认的兑换回执，验同一兑换只归零一次，并核对兑换后的第一笔请求。[Share 周窗提取](../../src/domain/sharing/quota_cycle_source.rs#L611) · [重置券对账](../../src/state/account_reset/reconciliation.rs#L364)

### Antigravity IDE 的未知模型桶会显示为零使用

IDE 的 `retrieveUserQuota` 返回一个具名模型桶、只给 `resetTime` 时，额度展示将缺失的 `remainingFraction` 填为 1，汇总得到已用 0%，同一响应生成的 `model_capacity` 为 `Unknown`。显式剩余 0 对应已用 100% 和 `Unsupported`。越界的 -0.25 也被判为已用 100% 和 `Unsupported`，而 1.25 被判为已用 0% 和 `Supported`。Agy 的 `retrieveUserQuotaSummary` 已要求比例在 0 到 1 之间。Antigravity-Manager 在 `fetchAvailableModels.quotaInfo` 目录接口上有 proto3 省略零值的样本，用非空重置时刻识别耗尽。该约定的证据限于这个目录接口。CLIProxyAPI 的 Summary 测试则能区分缺字段和显式 0。[IDE 与 Agy 分派](../../src/clients/oauth/quota.rs#L2755) · [IDE 展示](../../src/clients/oauth/quota.rs#L5584) · [能力判定](../../src/clients/oauth/quota.rs#L2855) · [Agy 的范围校验](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/quota/agy.rs#L125) · [目录协议样本](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/modules/quota.rs#L1730) · [Summary 对照](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/api/handlers/management/plugin_quota_test.go#L1126)

**实施与验收。** IDE 的账号窗口和能力观测使用同一组有效分数。单桶缺失或越界时投影为未知，多桶保留各自的已知值与不完整状态。所有桶的耗尽均有证据时才报告全部耗尽。Web 数值层目前会把 `None` 也投影为零，要验实际订阅卡、Router 导出和能力详情。以缺字段、仅有 reset、显式 0、0.25、1、两侧越界为输入，再混入另一个已知桶。目录字段省略代表耗尽的规则，待该端点的账号回执确认后单独处理。[Web 数值投影](../../src/api/subscription_quota.rs#L426) · [目录描述符](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/antigravity_models.rs#L614)

### Kiro 的用量尾帧会清空停止序列

`metadataEvent` 给出 `stopReason=STOP_SEQUENCE, stopSequence="END"`，随后一帧仅含 `tokenUsage.outputTokens=9`。本仓保留了原因 `stop_sequence`，却把匹配串覆盖成空。两帧换序则得到 `"END"`。整包和流式末帧都从同一个状态对象读出匹配串。kiro.rs 将元数据中的用量、截断原因和拒答分开处理，只在收到相关原因时更新状态。参考夹具验证了截断原因，匹配串的对照来自本仓。Amazon Q 共用解码器，真实 AWS 返回的具体顺序仍需按其账号验证。[本仓停止序列状态](../../src/proxy/kiro/response.rs#L10) · [SSE 末帧](../../src/proxy/kiro.rs#L2699) · [整包输出](../../src/proxy/kiro.rs#L3830) · [两产品分派](../../src/proxy/forwarder.rs#L2895) · [kiro.rs 元数据处理](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/anthropic/stream.rs#L2025)

**实施与验收。** 按事件实际携带的终止字段更新状态，沿用已有的拒答优先级。回归从 AWS EventStream 进入实际 Messages 转发，分别在停止帧前后追加纯用量、空元数据、相同的重复停止帧，另验与拒答冲突的输入。直接断言 JSON 的 `stop_sequence` 和 SSE 的 `message_delta.delta.stop_sequence`、输出 token 数及最终日志。[现有流式与整包回归](../../src/proxy/kiro/enhancement_tests.rs#L62)

### 实施前的验证范围

| 检查对象 | 结果 |
| --- | --- |
| 原工作树 `7149228` 加现有本地改动 | 产品覆盖和 Web 矩阵两项审计通过。离线库测试编译在 DeepSeek 整包出口报 E0599，退出码 101。可用 `cargo test --locked --offline --lib --no-run` 单独复验编译。下文较早的全量通过数对应当时的源码。 |
| 同一工作树的独立副本 | 只在副本给 `axum::response::IntoResponse` 增加导入，另加测试观察点及模拟上游。共运行 45 项定向 Rust 测试，其中 41 项为已有回归、4 项为临时诊断，全部通过。覆盖 Claude 的老快照与 Share 推理等级、Copilot 有限 premium 周期、Buddy 失败流、Codex、Gemini、Cursor SDK、Grok、Kiro、Amazon Q、Qoder、Trae、Ollama、Kimi、DeepSeek，以及 Bedrock、Zen 和 MiniMax 的代表路径。 |
| 额度对照 | 将相同 JSON 分别送入正式解析函数。Codex 6 组、Antigravity IDE 5 组、Kimi 5 组。Kimi 的旧格式对照包含 100 次限额、剩余 70 次及有效周界，两种凭据的解析均得 30%，周界一致。表中的冲突例只将第二个周界向后移 100 秒。 |
| DeepSeek 本机 HTTP 回环 | 从固定账号的 Messages 转发入口执行 3 种尾部 × 流/整包 × 有/无工具，共 12 组。截断或 FINISHED 后追加正文的 8 组都生成一次，最终各有一条 `502/upstream_error`。其中两组无工具普通流先返回 HTTP 200，再在读流时失败。FINISHED 后保持连接 4 秒的 4 组均在 3 秒观察上限内结束，各有一条 `200/completed`。12 条记录均标记为本地估算。这组验证读了请求日志，Share 账单、水位、取消及重启对账仍列在合入条件。 |
| Kiro 停止序列 | 单独编译工作树原有的 `StopReason` 实现。单帧停止、停止后跟用量、用量后跟停止三组匹配串依次为 `"END"`、空、`"END"`。追加拒答的第四组以 `refusal` 结束。流与整包消费该状态的位置已核对。 |

复核依据为本地源码、固定提交的参考实现、合成回执和本机转发。操作证据索引的 242 条均标为 `live_pending`，其中 233 条是夹具、9 条是历史证据。正式合入应在原工作树完成编译与全量回归，再按对应账号和操作补真实回执。[操作证据](../../assets/contract/provider-conformance-evidence.json) · [仓库验收约定](../../AGENTS.md)

## 上轮故障样本与原验收方案

以下两批记录的是 Claude、Copilot 和 DeepSeek 后续源码改动前的观察，供重放原样本。对应修复列于既有改动记录。[实施结果](#分析开始时已有的后端与-web-改动2026-12-02)

### 第一批 · 账号额度和失败请求记录

**P1 · Claude OAuth 主动查到的 1% 用量会显示为 100%。** `/api/oauth/usage` 的 `five_hour.utilization` 是百分数，生成响应上 `anthropic-ratelimit-unified-5h-utilization` 是比例。sub2api 将主动窗口写入比例缓存时除以 100，首选仓 CLIProxyAPI 对生成响应头直接判读 0.50 与 1.0。本仓的响应头走专用解析器，主动查询按数值是否大于 1 推测单位。用正式解析器设单个五小时窗口，输入 0、0.5、1、1.01、25、100，账号汇总依次得到 0%、50%、100%、1.01%、25%、100%。刚开始使用的窗口跨过 1 时，显示值会骤降。现有测试还把主动 JSON 的 0.5 固定为比例 0.5。[本仓主动查询](../../src/clients/oauth/quota.rs#L2374) · [窗口解析](../../src/domain/accounts/claude_quota.rs#L81) · [现有断言](../../src/clients/oauth/quota.rs#L8199) · [响应头解析](../../src/proxy/claude_quota_headers.rs#L118) · [sub2api 主动与被动窗口](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/account_usage_service.go#L674) · [CLIProxyAPI 头部边界](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/helps/claude_ratelimit_test.go#L343)

按字段来源转换一次。主动窗口检查百分数后除以 100，响应头继续使用比例，持久化的 `AccountQuotaTier.utilization` 继续按比例读取。旧快照可用带来源的原始用量重算，缺原值时等下一次刷新。验收对照上面六个边界、同一时刻主动 1% 与被动 0.01、账户汇总、Web 投影及重启后的旧记录。同一周窗内刷新不得改动 Share 周期或归零已用额。Claude 已在 `7149228` 记录请求和实际推理等级，该字段有独立 Share 导出回归。[账号汇总](../../src/domain/accounts/store.rs#L334) · [主动与被动投影](../../src/domain/accounts/claude_quota.rs) · [Share 周窗](../../src/domain/sharing/quota_cycle_source.rs#L245) · [推理等级回归](../../src/proxy/forwarder/claude_effort_tests.rs#L105)

**P1 · GitHub Copilot 的有限额度、套餐标签和重置时刻可能互相矛盾。** magpie 在同一官方用量接口上分别读取席位 SKU、有限额度、组织共享池和重置时刻。它接受数字或数字字符串，优先用精确的 `quota_remaining`，另有 Business、Enterprise 及 Max 的样本。本仓已按账号、GitHub 域和凭据代次核对模型权益。额度使用独立的数据结构和标签解析，错误时会保留原始用量作为部分更新。相同账号可以得到正确的模型筛选和错误的额度显示。[参考解析](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/subscription_usage.go#L1603) · [参考席位样本](https://github.com/yetone/magpie/blob/caae3c14a286d6f325cfe424eabd6c85125d375b/internal/provider/copilot_usage_test.go#L48) · [本仓额度 DTO](../../src/domain/accounts/copilot/quota.rs#L6) · [模型权益](../../src/domain/accounts/copilot.rs#L99)

| 单个 premium 窗口的输入 | 当前解析结果 | 修复后的验收值 |
| --- | --- | --- |
| `entitlement=100, remaining=99, percent_remaining=99` | 已用 1 次，汇总显示 100% | 已用 1 次，1% |
| Business 的 `entitlement="1000", percent_remaining=5.5, has_quota=false` | 整个 premium 对象反序列化失败，报告缺额度 | 容量 1000，已用 94.5%。取不到精确次数时可单列百分比 |
| Max 的 `entitlement=20000, remaining=19999, quota_remaining=19999.9, percent_remaining=99.9`，SKU 为 `free_github_star_quota` | 已用 1 次，汇总约 10%，标签为 Free | 已用约 0.1 次，汇总约 0.0005%，按已知 plan/SKU 显示 Max |
| 有限窗口使用 `quota_reset_date_utc`，其中一个样本还给出桶内 `quota_reset_at` | 窗口没有重置时间，不能从这份快照提取 Share 月周期 | 识别桶内合法时间和顶层 UTC 回退。单独验证过期、冲突与旧格式日期 |
| 只有有限总额，或组织 premium 同时报 `unlimited=true, has_quota=false` | 前者汇总为 0%。后者在数字形状下显示 Unlimited、已用 0% | 缺少消费证据时显示未知。组织池单独表达耗尽情况，有限余额与共享池各自验收 |

先修 Copilot 字段解析及来源优先级，再复用同一个套餐判定生成账号标签。显式零、未知、无限和组织池耗尽分别保留。旧 `remaining`、免费席位的 `monthly_quotas` 继续按原格式读取。免费席位仅有月总额、缺少剩余额时，单验当前 `unwrap_or(0)` 导致的满额推断。以数字与字符串、额度不足与允许超额、套餐升降级、短票轮换和短票过期后的官方刷新作为对照。只有可信的有限 premium 窗口和有效重置时间才能进入 Share 周期。同一回执重放后用量一致。[取数及部分更新](../../src/clients/oauth/quota.rs#L5814) · [百分比与标签](../../src/domain/accounts/copilot/quota.rs#L199) · [Share 条件](../../src/domain/sharing/quota_cycle_source.rs#L336)

**P1 · DeepSeek Web 的工具流在交付前失败，原请求记录仍为 `200/pending`。** 在固定绑定的 Claude Messages 转发入口，模拟上游先返回正文。第一组随后关闭连接，缺少业务终态。第二组在 `FINISHED` 后又追加正文。两组带工具的流都生成一次、返回 502、未给客户端发送正文。读取请求日志时，两组各只有一条 `200/pending`。同样的截断发给无工具流，客户端先收到 200 和正文，再收到读取错误，日志更新为 `502/upstream_error`。无工具整包在这条转发路径返回 502，未写入请求记录。原因在于流式分支先登记 pending，再通过可提前返回的调用聚合工具输出，负责结算的守卫在聚合之后才建立。重启恢复对残留 pending 的归类是 interrupted，无法还原当时已知的 502。[共用驱动分派](../../src/proxy/forwarder.rs#L2917) · [登记、聚合与守卫的顺序](../../src/proxy/forwarder.rs#L26445) · [非流式聚合](../../src/proxy/forwarder.rs#L26604) · [重启恢复](../../src/domain/usage/store.rs#L818)

在上游开始生成后为这次尝试确定唯一请求记录，覆盖积攒工具片段、解析工具参数、写出响应以及取消各个出口。已知截断、非法尾帧、客户端取消分别结算，保留已观察用量及本地估算标志。使用流式和整包、带与不带工具、错误和取消作对照，每次均检查生成数、同一请求 ID 的终态、Share 记录和导出。正常工具调用应能继续第二轮。沿用原有记录更新与计量接口。[本仓使用记录](../../src/proxy/usage.rs) · [工具解析](../../src/proxy/deepseek/tools.rs) · [正常工具及会话夹具](../../src/proxy/forwarder.rs#L49567)

### 第二批 · 流收尾、模型窗口与发现

**P2 · DeepSeek Web 已给出 FINISHED，连接保持打开时仍等待 EOF。** 两个本仓读取循环都在上游流关闭后才结算。回环覆盖普通流、整包和带工具的流。上游给出正文、FINISHED，30 毫秒后给出搜索引用，随即关闭时三组全部返回了正文与引用。将关闭改成保持打开，三组均超过诊断设定的 1.5 秒。普通流交付过正文，但还没有发 `message_stop`。其余两组尚未返回响应。1.5 秒是本地观察上限，试验在该时刻取消请求。OmniRoute 在 FINISHED 后给引用留 750 毫秒，并有只执行一次的结束回调。[流式读取](../../src/proxy/deepseek/mod.rs) · [整包与工具聚合](../../src/proxy/deepseek/mod.rs) · [参考等待窗口](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/deepseek-web-done-terminator.ts#L9) · [参考事件处理](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/deepseek-web.ts#L338)

先统一 DeepSeek 的日志结算，再为两条读路径增加从业务终态起算的尾部等待上限。有效引用在窗口内并入回答，窗口中的重复终态或迟到正文继续报错。普通心跳不得无限延长等待。用可控制的时钟检验窗口内外引用、正常 EOF、持续心跳、用户取消、没有 FINISHED 或 DONE 的断流。三条路径都应只生成一次，并及时释放固定账号的请求名额。实际等待值用带搜索的账号样本决定。

**P2 · Claude OAuth 会漏掉按模型返回的周额度。** 桌面参考仓在 `55f5db084` 的 `src-tauri/src/services/subscription.rs` 第 551 行读取 `limits[]`，以 `kind=weekly_scoped`、`group=weekly`、空 surface 和模型显示名识别 Fable、Opus、Sonnet。本仓遍历顶层窗口，对数组取不到 `utilization`。在已识别的 Max 20x 样本中，五小时额度旁另附一个 Fable 37.5% 周窗，输出只有 `five_hour`。按模型展示时可能缺窗，账号周周期仍来自账号级 `seven_day`。[参考仓来源](../../SOURCE_PROVENANCE.json) · [本仓主动窗口](../../src/clients/oauth/quota.rs#L4490) · [Fable 权益](../../src/domain/accounts/claude_subscription.rs#L36) · [额度投影](../../src/domain/accounts/claude_quota.rs)

沿用第一批确定的单位处理，为范围明确的模型周窗补充解析。有效 scoped 行与同名旧窗口合并为一项。重复行相互冲突时记录歧义并保留可核对的旧值。逐项验证过期、明确 0%、空重置时刻、未知模型及不同 surface。已知 Max 与不具备 Fable 权益的账号分别验收。模型专属结束时间只更新对应模型窗口。

**P2 调研 · Cursor OAuth 的模型发现仍返回静态别名。** OmniRoute 的 Cursor 分支可用已登录账号调用 `AiService/AvailableModels`，会过滤禁用行。它还会自行追加 `auto` 等选择器。本仓在 SDK Key 下已有按凭据作用域缓存的 `/v1/models`、空目录撤权和精确模型 ID 校验，OAuth 的静态别名只能说明客户端可填写哪些名称。先在现有绑定账号上核对原始目录、可见模型及一次实际生成。确认接口后，在 OAuth 发现响应中区分上游返回的 ID 和本地别名，保留带 effort 后缀的精确名称，处理空目录、短票轮换、旧快照和仅返回 protobuf 的情况。验收要求两个账号的目录互相隔离、撤权模型不再由旧目录授权、SDK Key 仍走自己的查询入口。[OmniRoute 目录读取](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/src/lib/providerModels/cursorAvailableModels.ts#L144) · [参考目录补项测试](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/tests/unit/cursor-available-models.test.ts) · [本仓发现合同](cursor.md#evidence-and-public-discovery) · [SDK Key](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/clients/oauth/cursor.rs#L335)

### 当时的实施依赖与上线验收

第一批的 Claude、Copilot 和 DeepSeek 各可单独合入。Claude 与 Copilot 在同一额度模块分别按自己的接口确定单位，Kimi 的字段按其来源另验。DeepSeek 的三条生成路径先统一失败记录，再合入尾部等待上限。每项以表中可重建的输入作改前、改后对照，同时核对客户端、账号视图、Share 请求 ID 和已知用量。涉及状态持久化时复用既有域方法和重启回归。[开发约定](../../AGENTS.md) · [协议证据](protocol-evidence.md)

实号取证优先安排会改变现有准入或额度决策的操作。先验 Claude 主动/被动窗口、Copilot 企业席位和 Cursor OAuth 目录，再验 Kiro ToolSearch 的第二轮实际选用、Grok 同窗口的限流范围。Kimi 国际区、Trae SOLO 图片、Ollama Cloud 原生 Responses 和 Gemini 自动续段按各自通道排期。每份回执注明账号类型、站点、模型、入口、操作、终态及用量来源，并覆盖一次拒绝、取消或恢复。当前操作证据索引的 242 条均为 `live_pending`，其中 233 条为夹具、9 条为历史证据。升级某个 Profile 的实验标签应使用该 Profile 对应操作的实号回执。[操作证据索引](../../assets/contract/provider-conformance-evidence.json)

### 工作树已有的修复

| 供应商 | 已落地的行为与本地验收 |
| --- | --- |
| CodeBuddy / WorkBuddy（1） | 两产品、两站点、Chat / Responses / Messages 各测流式与整包。24 组字符串错误码均按上游错误结束，另 24 组数值码 11102 均保留 403。每组只生成一次，失败日志保留 8 个非缓存输入、3 个缓存读、7 个输出 token。包含这些组合和目录撤权、刷新及用量夹具的 Buddy 后端测试 267 项通过。[解码器](../../src/proxy/codebuddy.rs) · [Share 矩阵](../../src/proxy/forwarder/codebuddy_http_tests.rs) |
| Ollama Cloud、Kimi Code（2） | Ollama 的 Chat、Responses、Messages 和 Kimi 的 Chat、Responses 均已走回环。客户端先读到正文，再放行迟到文本、工具参数、冲突 finish、缺 finish、缺 DONE 或独立 usage。每组只有一次生成，合法尾部用量为 7 / 3。Kimi 原生 Messages 仍以自身协议验收。[Chat 终态](../../src/proxy/openai_chat_compat.rs) · [Ollama](../../src/proxy/forwarder/ollama_r5_tests.rs) · [Kimi](../../src/proxy/forwarder/kimi_r7_tests.rs) |
| Antigravity IDE、Agy CLI（3、模型目录） | 两通道的工具续轮识别两个顶层及两个嵌套签名别名。冲突的候选不能提供签名，各轮仍按账号与凭据代次隔离。发现 API 同时给出规范等级、上游字段和冲突标记，保留未知标量；例如目录枚举 100 对应 xhigh。该值只用于发现。[续轮发包](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs) · [目录解析](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/antigravity_models.rs) |
| Google Gemini API Key、Custom Gemini Native（4） | 同一候选以 CONTINUATION 交棒时，有可用检查点则传给客户端、日志记 incomplete。缺少本候选的有效检查点按协议错误结束。整包和逐帧路径均已覆盖，只有调用方明确续段才产生第二次生成。[候选状态](../../src/proxy/gemini_semantics.rs) · [两种绑定的续段回环](../../src/proxy/forwarder/r5_timing_tests.rs#L1468) |
| OpenAI / Codex WebSocket（5） | 原生 WS 和同账号 HTTP SSE 回退在缺少业务终态时，都用本次实际交付的响应 ID 构造失败帧。发送成功后才登记身份，同一 socket 开始新一轮即清除上一轮身份。33 项 WS 专项回归通过。[成功发送后记录 ID](../../src/proxy/forwarder.rs#L19899) · [同连接下一轮](../../src/proxy/forwarder/codex62_tests.rs#L255) |
| Kiro（6）、MiniMax 国内与国际静态套餐（7） | Kiro 在压缩、构造历史前对不兼容的调用 ID 和结果 ID 作成对映射，检测碰撞或无唯一配对的映射结果，Amazon Q 独立。MiniMax 在倒计时为零时接受合法的未来绝对结束时间，正倒计时优先，过期、负数、超界值仍按错误处理。两项均已进入全量回归。Kiro 上游对原始 ID 的实际接受范围仍需账号样本。[Kiro 适用产品](../../src/proxy/kiro.rs#L791) · [配对、压缩及碰撞](../../src/proxy/kiro/enhancement_tests.rs#L425) · [MiniMax 双窗口及缓存](../../src/domain/providers/coding_plan.rs#L1814) |
| Grok OAuth direct 的读取超时 | 回环设空闲上限 200 毫秒，下游收到正文后停读 400 毫秒，恢复读取能得到正常终态和 200 日志。只有心跳的首段前超时，以及首段后仅有心跳的 504，仍可识别。持续正文正常完成，每组只生成一次。范围是 direct 文本流。[读取计时](../../src/proxy/forwarder.rs#L6109) · [四种时序](../../src/proxy/forwarder/grok_timing_tests.rs#L1239) |

在 DeepSeek 整包出口等后续改动之前，这一版工作树的全量 Rust 结果为 5,031 项通过、8 项按仓库设置跳过。其中库测试 4,886 项，二进制和集成测试合计 145 项。完整 Node 审计 2,093 项通过。产品覆盖和 Web 矩阵检查通过。探针另取同一工作树的临时副本，执行 6 组 Claude 输入、7 组 Copilot 输入和 10 组 DeepSeek 回环。只使用模拟账号与本机上游。两类额度用例复用正式额度解析器及账号汇总函数，DeepSeek 通过 `forward_for_test_surface` 进入 `forward_with_attempt` 的专用驱动。从下述已有用例可重建输入和观察点。[Claude 回归入口](../../src/clients/oauth/quota.rs#L8334) · [Copilot 回归入口](../../src/clients/oauth/quota.rs#L8713) · [DeepSeek 固定账号入口](../../src/proxy/forwarder.rs#L1445)

## 基线 7149228 复现的七项问题与原验收方案

以下保留修复前的线格式、生成次数、参考提交及原验收设计，便于复现和查阅。本节的 3 项 P1 和 4 项 P2 均以基线提交为准，这七项当时的实现见工作树修复表，最新构建状态见文首。[基线提交](https://github.com/Xiechengqi/tokenswitch-client/commit/7149228e5efb3a4bec6441861b2b65947551c917) · [工作树已有的修复](#工作树已有的修复)

### 基线上的协议差距

#### 1 · P1 · CodeBuddy / WorkBuddy 会吞掉带非数值错误码的 SSE 错误

两个产品、国内和国际、Chat / Responses / Messages、流与整包共 24 种组合。回环上游依次发送正文、`finish_reason:"stop"`、带 `event: error` 的 `{"error":{"type":"upstream_error","code":"upstream_stream_error","message":"fixture"}}`、`[DONE]` 后正常关闭。24 次均返回 200，最终日志也都是 200，其中 12 次流式请求全部记为 `completed`。对照组在相同位置发送只有 `data:` 行的 `{"error":{"code":11102,"message":"missing model"}}`。这 24 次最终日志都是 403，整包返回 403，流式保留已交付的正文并报告错误。每组只有一次生成。Hub 向 Chat 客户端输出同名字符串错误码，随后关闭连接。此处借鉴的是错误对象形状。腾讯上游实际发送该形状的频率尚待实号验证。[本仓错误分类](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/codebuddy.rs#L92) · [SSE 字段解析及调用顺序](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/codebuddy.rs#L531) · [Hub 错误帧](https://github.com/niyouqianma/workbuddy2api-hub/blob/9990a7a98684cceb64daa40e90575a01b8317c31/wb_proxy.py#L17230)

解码器跳过 SSE 的 `event:` 字段，只从 JSON 中递归提取数值业务码。遇到仅含错误对象、且缺少可解析数值码的帧，后续清理会将其作为空 chunk 丢弃。实施时在清理空 choice 前识别明确的顶层错误信封和 SSE 错误事件。已知数字码沿用现有映射，未知错误按通用上游失败结束。用成功 choice 的业务正文含有 `error` 字样、`error:null`、中途与尾部错误、带 usage 的错误、同块和分块到达作正反对照。验收看一次生成、一次最终失败、已交付前缀、日志和已观测用量。验证两站的数值错误仍可区分鉴权、额度及模型问题。[数值码和数字字符串](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/codebuddy.rs#L1564) · [清理 choice](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/codebuddy.rs#L743) · [两产品的正式转发夹具](../../src/proxy/forwarder/codebuddy_http_tests.rs#L3706)

#### 2 · P1 · Kimi Code 与 Ollama Cloud 的原生 Chat 和协议桥对同一条流作出不同判定

25 次回环分别测试正常结束、缺 finish、结束后追加正文、`stop → length`、结束后只追加 usage，每次一次生成。下表列出客户端实际收到的内容和最终日志。HTTP 流头已提交的样本均为 200。CLIProxyAPI 在 Chat → Claude 的转换中等到 finish 才把 usage 当作尾部，在 Kimi 的原生 Responses 驱动也单独处理缺失业务终态。后者与本仓 Kimi 以 Chat 为上游的路径分别验证。[本仓直通检查的启用条件](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/stream_transforms.rs#L230) · [Ollama 终态记录](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/ollama.rs#L16) · [参考 Chat 转换](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/translator/openai/claude/openai_claude_response.go#L402) · [参考 Kimi 断流测试](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/runtime/executor/kimi_executor_stream_test.go#L757)

| 上游均为 Chat SSE | 正文后只有 DONE | stop 后又给正文 | stop 后改报 length |
| --- | --- | --- | --- |
| Kimi → Chat | DONE 交付，日志 `completed/200` | 迟到正文交付，`completed/200` | 最终按 length 记为 `incomplete/200` |
| Ollama → Chat | 报错，日志 502 | 迟到正文交付，`completed/200` | `incomplete/200` |
| Kimi → Responses、Ollama → Responses / Messages | 三个入口均报错，日志 502 | 三个入口均拦截迟到正文，日志 502 | 三个入口均报协议错误，日志 502 |

正常 stop 和仅有尾部 usage 的对照均成功，后者的日志均为输入 7、输出 3。Ollama 原生 Chat 已要求 finish 和 DONE，Kimi 原生 Chat 尚未启用这一校验。可复用现有协议桥对业务终态的检查，补入两家的原生 Chat。在允许的 choice 范围内跟踪结束原因，结束后允许独立计量，遇迟到正文、工具参数或冲突终态即结束并记错。客户端若已收到正文，后续只交付本协议的失败。验收要延迟放行尾帧，并分别覆盖合法 `length`、`tool_calls`、空 choice 的计量和缺 DONE。公共 Chat 正规化器也服务于任意 Custom 上游，扩大强校验范围前应按驱动单测其协议约定。[本仓 Chat 正规化器](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/openai_chat_compat.rs#L74) · [已有迟到帧校验](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/stream_transforms.rs#L3661) · [Responses 收尾](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/stream_transforms.rs#L5336) · [官方 Ollama 的结束原因投影](https://github.com/ollama/ollama/blob/b68b112bd8868d6278250d7d4bdfafa5cbf035c8/openai/openai.go#L380)

#### 3 · P1 · Antigravity IDE、Agy CLI 的工具续轮遗漏嵌套驼峰签名

两条 OAuth 通道各做三组双轮请求。第一个候选先返回 `functionCall(call-a, lookup)`，再在同候选独立 part 上携带签名及 STOP。第二轮提交对应工具结果，并检查上游实际收到的 `/request/contents/1/parts/0/thoughtSignature`。顶层 `thoughtSignature` 和嵌套 `extra_content.google.thought_signature` 均能补回。嵌套 `extra_content.google.thoughtSignature` 在两条通道都缺失。每组恰好两次生成。CLIProxyAPI 已读取四种位置。本仓读签名及计算历史指纹时都遗漏同一个别名。[本仓读取](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/antigravity_replay.rs#L689) · [历史归一化](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/antigravity_replay.rs#L644) · [参考别名读取](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/internal/translator/antigravity/interactions/interactions_antigravity_response.go#L955) · [已有两轮回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L383)

让签名读取、历史消息指纹和续轮请求体识别相同的四种字段写法。只有能唯一归属到候选和工具、通过既有校验的上游原值才可补回。空别名之后有有效值、两个有效值冲突、签名来自另一候选、凭据轮换、工具参数中恰有同名业务字段都应单验。验收以第二轮实际发包字段和用户原始业务参数为准。Manager 的单候选聚合可对照基本字段，跨候选归属已有本仓回归可直接复用。[原始业务字段回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_replay.rs#L2505) · [Manager 聚合](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/proxy/mappers/gemini/collector.rs#L114)

#### 4 · P2 · 公开 Google Key 与 Custom Gemini Native 把待续的一段记作整轮完成

两个绑定各测 JSON 与 SSE，每个入口各发 STOP、MAX_TOKENS、带检查点及不带检查点的 CONTINUATION，共 16 次。正文始终为同一段，输入 11、输出 3。八个 CONTINUATION 样本全部回传原始结束原因，带 token 时客户端也收到原 token，日志却一律为 `completed/200`。四个 STOP 的日志为 completed，四个 MAX_TOKENS 为 incomplete，每次上游只收到一条生成请求。上一轮修正了 v1internal 的分段判断，公开原生驱动使用默认的候选状态，在 `incomplete()` 中只将 MAX_TOKENS 算作不完整。[候选状态](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/gemini_semantics.rs#L235) · [JSON 判定](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/forwarder.rs#L7457) · [SSE 判定](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/terminal_detector.rs#L128)

OpenCode 的 Gemini 传输会在 CONTINUATION 携带检查点时以同一请求体续段，缺 token 报协议错误，MAX_TOKENS 即使有 token 也结束。先修正两条公开原生路径的交付和日志语义。有可用检查点时，将其交给原生客户端，日志记为 `incomplete`。缺有效检查点时，整包返回 502，已提交的流使用 Google RPC 错误收尾，最终日志记失败。检查点按候选隔离，保留已经交付的正文和可归属用量。新增夹具覆盖检查点早于终态、并行候选、取消，以及调用方自行续段。代理自动追加生成需要相应通道的实号续接及用量证据，另行排期。[OpenCode 分段与续接](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/src/protocols/gemini.ts#L798) · [缺检查点与长度对照](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/test/provider/gemini.test.ts#L2261) · [现有 IDE/Agy 回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L446)

#### 5 · P2 · Codex 下游 WebSocket 中，合成的失败帧缺少已交付的响应 ID

一次请求经原生上游 WS，客户端先看到 `response.created(response.id="resp-committed")` 和正文，随后上游正常关连接但没有业务终态。另一次下游仍为 WS，上游握手不可用而回到同一账号的 HTTP SSE，已交付的 ID 为 `resp-interrupted`，正文后正常 EOF。两次均收到 `response.failed`，错误码 `upstream_closed_before_terminal`，其 `response.id` 字段均缺失。前者产生 1 次 WS 生成、0 次 HTTP 生成，后者为 0 和 1。两者都正确报告了失败，受影响的是客户端将失败关联到哪一次响应。直接 HTTP 面向客户端的路径已有身份观察器及已通过的同类测试。[本仓 WS 失败帧](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/forwarder.rs#L20557) · [回退错误出口](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/forwarder.rs#L18100) · [HTTP 对照](../../src/proxy/forwarder.rs#L52752) · [codex2api 已交付身份](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/proxy/handler.go#L3653)

在两条 WS 出口按**每轮、每次尝试**记录经最终转换并成功写给下游的生命周期 ID 和已知模型。复用 HTTP 的字段约束，合成本地失败时只填已观察值。测试续轮在同一 socket 上开始、客户端写失败、重试丢弃的前缀、已带 ID 的上游失败和 interrupt 确认，避免把工具 ID 或前一轮 ID 带入本轮。CLIProxyAPI 对已确认的过载还单测了 Retry-After 和 1013 关闭码，可作为独立的 WS 兼容测试。本轮这两例都是缺业务终态，1013 的适用范围需另外核实。源码中的 `ResponsesWebSocketPool` 复用符合会话和握手条件的上游 Responses WebSocket。此次丢失 ID 的位置是下游失败帧构造器。[已有身份约束](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/response_semantics.rs#L115) · [WS 写出](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/forwarder.rs#L19938) · [上游 WS 复用](../../src/proxy/forwarder.rs#L683) · [参考过载与关闭码测试](https://github.com/router-for-me/CLIProxyAPI/blob/1c0d1cd5fea1cb2aeda5a06358bf74ae9277a3cd/sdk/api/handlers/openai/openai_responses_websocket_overload_test.go#L173)

#### 6 · P2 · Kiro 历史工具调用 ID 缺少出站兼容处理

在正式请求构造器中放入一对 `tool_use` / `tool_result`，分别使用普通 ID、64 字节、65 字节和 `call:relay.1`。四组的历史 `toolUseId` 与当前回执的 `toolUseId` 均逐字保留。本仓已有工具**名称**映射和结果配对。kiro.rs 对超出 64 字节或含 `[A-Za-z0-9_-]` 以外字符的非空 ID 作确定性映射，调用与回执共用结果。codex2api 移植了这一处理，两者属于同一证据来源。本轮确认了请求构造差异。真实 Kiro 端点对这些 ID 的接受情况仍待验证。[工具调用出站](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/kiro.rs#L1910) · [结果 ID 出站](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/proxy/kiro.rs#L1849) · [kiro.rs 映射及边界](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/anthropic/converter.rs#L1908) · [codex2api 的移植来源](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/docs/KIRO.md#L5)

先以同一 Kiro 端点对照原始与成对映射的 ID，验证工具结果被模型消费。确认约束后，在出站前统一映射，合法 ID 和客户端持有的 ID 均原样保留。单独处理映射后与已有合法 ID 的碰撞、空 ID 和未配对回执。覆盖两个并行工具、长 ID 的相同前缀、压缩历史、当前结果及历史结果。Amazon Q 虽共用构造器，应先用自己的端点验证 ID 约束。**ToolSearch 需要模型行为证据。** kiro.rs 保留结构化 `tool_reference`，codex2api 记录其在一次真实上游验证中被静默丢弃，改用含工具名的文本。本仓在 Kiro 出站保留结构化引用，在 Amazon Q 出站前返回 400。用同账号、区域、模型分别发两种表示，观察模型下一轮是否能调用刚发现的工具。仅看到请求体中有字段或 HTTP 200 都不足以选择表示。[kiro.rs 引用处理](https://github.com/ZyphrZero/kiro.rs/blob/9b56eba494ea6f082e5dcc20f24e4459a54c3289/src/anthropic/converter.rs#L1477) · [codex2api 记录](https://github.com/james-6-23/codex2api/blob/1ba6a9ed2bd8f3fd7f39459ec2ef30eddd42013c/docs/KIRO.md#L67) · [本仓 Kiro 与 Amazon Q 回归](../../src/proxy/forwarder/kiro_feature_tests.rs#L441)

#### 7 · P2 · MiniMax 静态 Coding Plan 会因零倒计时丢失一份可解析的额度快照

在 `general` 桶固定剩余 75%、合法的 `end_time = observed_at + 60_000`。省略 `remains_time` 或填 60,000 时解析出已用 25% 和同一重置时刻。填 0 或负值时整份报错。CN 与国际两个静态套餐共用解析器。OmniRoute 对正倒计时使用观测时间加时长，其余情形检查绝对结束时间。本仓控制面把解析失败归为 `invalid_response`。已有缓存是否还能展示取决于其时效。[本仓窗口解析](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/domain/providers/coding_plan.rs#L1198) · [控制面](https://github.com/Xiechengqi/tokenswitch-client/blob/7149228e5efb3a4bec6441861b2b65947551c917/src/clients/coding_plan_quota.rs#L164) · [参考绝对时间回退](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/services/usage/minimax.ts#L64)

先只兼容零倒计时与合法、仍有效的绝对结束时间同时出现的形状。沿用有效时间范围检查。负倒计时含义待确认，先按异常输入处理。分别覆盖超界、过期、缺绝对值、周窗口和旧缓存。金额、重置时刻以及模型级用量有不同来源。参考仓也处理具名模型桶。多模型桶合并到账户总额前要有同站点套餐的对账证据。cli2api 的 MiniMax Code 积分包及逐包到期来自另一种凭据与接口，应单列。[本仓额度回归](../../src/domain/providers/coding_plan.rs#L1598) · [参考具名桶](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/services/usage/minimax.ts#L80) · [MiniMax Code 积分包](https://github.com/caigee-cmd/cli2api/blob/b45063780d05e4bb9864f5005fe183385919f421/internal/providers/minimaxcode/quota.go#L111)

### 基线的实施次序与退出条件

| 顺序 | 工作范围与依赖 | 完成交付的判据 |
| --- | --- | --- |
| 第一批 · 失败误报和迟到正文 | 第 1 项修改 Buddy 共用解码器，第 2 项限定 Kimi/Ollama 的原生 Chat 驱动。两项可独立交付。 | 重放两产品两站三入口、两类 Chat 和原有协议桥。已提交的正文只交付一次，错误事件有唯一归属，日志与客户端的终态一致。正常工具、稀疏 usage 及明确零值继续通过。 |
| 第二批 · 多轮正确性 | 第 3 项统一工具签名别名，第 4 项统一 Gemini 原生分段的结果分类，第 5 项补齐 Codex WS 单轮失败身份。签名按候选归属，WS 身份按已交付尝试归属。 | 观察第二次生成的真实请求体、四类 Gemini 的分段日志，以及两条 WS 路径的失败 ID。每项包含用户取消、轮换或重连的负例，核对账号、Share 和生成次数。 |
| 第三批 · 出站兼容和额度可读性 | 第 6 项先验证 Kiro 端点的 ID 约束，再决定成对映射的适用范围。第 7 项补 MiniMax 绝对重置时间回退。二者可独立实施。 | 合法 ID 原样通过，映射后的调用与回执一一配对。两站额度沿用固定端点，零时长与有效绝对时刻并存时，重置时间和 25% 已用额都能读取，非法时刻仍显式报错。 |
| 另行取证 · 用量、权益和新端点 | 优先核实 Kiro ToolSearch 的真实工具第二轮，再核实 Kimi 国际区、Ollama Cloud 原生 Responses、Trae SOLO 图片及 Grok 的限流范围。Gemini 自动续段须按绑定通道核对每段用量。当时建议先补 Antigravity 的目录思考档位，字段限于发现用途。 | 每项注明账号来源／区域、准确模型、调用入口及操作，保留一次成功、一次拒绝或恢复及可核对的用量。操作证据索引目前 242 项均为 `live_pending`（233 项夹具、9 项历史）。评估移除实验标签时，按对应 Profile 和操作核对真实回执。[证据索引](../../assets/contract/provider-conformance-evidence.json) |

实施时沿用 Rust Registry 的 Profile/Driver 边界，优先扩展上表链接的转发测试。涉及持久化时通过既有状态域方法提交，追加相应协议证据并复核产品覆盖。上线后可按供应商和入口对照截断／协议错误、已交付的正文、重试次数和已知用量。[开发约定](../../AGENTS.md) · [协议证据](protocol-evidence.md) · [覆盖要求](coverage.md)

### 参考快照与基线验证

按 `/data/projects/proxy` 中各供应商目录的 `AGENTS.md` 选取首选仓。同一仓在多个目录下的符号链接只计一次。Gemini、GitHub Copilot、Kimi 和静态套餐在此工作区没有独立同名导航目录，按上游协议选取多供应商仓的对应执行器、官方实现及夹具。以下为实际读取的本地提交。相对首轮，CLIProxyAPI、codex2api、kiro.rs、workbuddy2api-hub、cli2api、magpie 和桌面参考仓的本地版本前移。OmniRoute、sub2api、9router 有未提交的跟踪文件，引用核对到所列 Git 对象。CodeBuddy 导航中提及的 workbuddy-cliproxy 在本地该目录缺席。

| 供应商目录 | 本轮参考仓与本地提交 |
| --- | --- |
| Antigravity、Claude、Codex | CLIProxyAPI `1c0d1cd5f`、Antigravity-Manager `148838519`、codex2api `1ba6a9ed2` |
| Cursor、Grok、Kiro、Qoder | OmniRoute `443d66996`、Grok/grok2api `8535932b0`、sub2api `ab99d56e9`、kiro.rs `9b56eba49`、qoder2api-hub `2b0981c99` |
| CodeBuddy（按站点与功能分工） | workbuddy2api-hub `9990a7a98`、cli2api `b45063780`、workbuddy-switch `22b318c1f`、codebuddy2openai `8804ad6a7`、WorkBuddy-Daily `71bc8fe42` |
| Trae、Ollama、OpenCode | trae2api-hub `f7b757876`、ollama `b68b112bd`、zen-gate `58fa1b7bd`、opencode `cd0d037d6` |
| Copilot、Kimi、静态套餐补充 | magpie `caae3c14a`、桌面参考仓 `55f5db084`、9router `eb712ca82`。[桌面仓来源](../../SOURCE_PROVENANCE.json) |

此前在基线提交 `7149228` 的独立临时副本中，仅在测试模块加入模拟上游和观察点，走现有构造器或正式转发入口。7 个诊断用例覆盖 **105 组输入**。其中 97 组使用本机 HTTP/WS 回环，8 组直接调用正式请求构造器或额度解析器。下表的生成数只计模拟推理端点。39 项已有 Rust 回归通过，两项产品／UI 覆盖审计通过。运行结果说明给定输入下的行为。线上出现频率、模型接受性和实际扣费仍需相应账号验证。

| 可按正文重建的样本 | 组数 | 实际观察点 |
| --- | ---: | --- |
| Buddy 字符串错误与数值错误对照 | 48 | 2 产品 × 2 站 × 3 入口 × 2 模式 × 2 种错误，每组生成 1 次。检查客户端及最终日志。 |
| Kimi / Ollama Chat 终态 | 25 | Kimi 两入口、Ollama 三入口，各五种尾部，每组生成 1 次。检查迟到正文、失败、usage 与日志。 |
| Antigravity IDE / Agy 工具签名 | 6 | 两通道各三种字段形状，每组 2 次生成，读取第二次真实发包的工具 part。 |
| Google Key / Custom Gemini Native 分段 | 16 | 两绑定 × JSON/SSE × 四种终态，每组生成 1 次。检查原始字段、计量和日志。 |
| Codex WS 缺终态 | 2 | 上游原生 WS、同账号 HTTP 回退，各有一次生成。读取客户端已经看到的 created、正文以及本地合成的 failed。 |
| Kiro 成对 ID、MiniMax 倒计时 | 8 | 各四种输入，检查出站 JSON 及解析后的利用率、重置时间或错误。另直接运行了所列 OmniRoute 提交的时间函数，同四种输入均取到 `1800000060000` 毫秒。 |

复核时先运行以下已提交的对照，再按每项中的输入替换本仓对应模拟上游帧。公开协议的输出、上游生成次数和最终请求日志应分别断言。上文 105 组来自基线临时诊断。其后纳入工作树的常规回归见文首修复表。

```bash
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
RUST_MIN_STACK=67108864 cargo test --locked --offline --lib buddy_share_preserves_sparse_usage_and_rejects_unfinished_choices_on_all_surfaces
RUST_MIN_STACK=67108864 cargo test --locked --offline --lib gemini_finished_candidate_rejects_late_content_on_four_ingresses
RUST_MIN_STACK=67108864 cargo test --locked --offline --lib codex_failed_stream_keeps_only_the_delivered_attempt_response_identity
```

## 首轮分析与已交付工作

以下保留首轮的历史基线、修复前实测、实施结果及原验收记录。后续工作按绑定凭据逐项验收。[逐类验收](#各账号类型的后续验收)

2026-12-02 将 `tokenswitch-client` 与 `/data/projects/proxy` 下的 20 个本地参考仓逐项对照。分析起点为 `8335f2be4276`，当时工作区已有部分供应商修复。分析沿着固定账号的实际请求路径，核对登录与刷新、模型准入、发包、流结束、工具续轮、错误恢复及用量。11 月已经修复的 Qoder 流终态、公共 SSE 行尾、Copilot 输出上限和 Grok 429 窗口作为回归对照。[基线提交](https://github.com/Xiechengqi/tokenswitch-client/commit/8335f2be4276acfe3ca4a63ca217e14f13f49eb6) · [前轮实施记录](../history/provider-enhancement-ledger.md#enhance-subscriptions-20261130) · [产品覆盖](coverage.md)

## 2026-12-02 实施结果

基线与工作区共复现 11 项问题。9 项 P1 影响生成内容、工具续轮、Share 可用性或用量记录。2 项 P2 分别影响 Copilot 的套餐预判和 Codex 断流后的响应关联。下表按请求路径给出修复及回归入口。当前集成基线为 `89c7350`，相对于分析起点 `8335f2b` 新增的提交是独立的租户工作区聊天删除。

| 供应商及问题编号 | 已实现的行为 | 离线复核入口 |
| --- | --- | --- |
| Antigravity IDE、Agy CLI、Google Gemini Key、Custom Gemini Native（1、5、9、11） | 逐候选验证流终态。IDE 与 Agy 继续读到 EOF，同一候选的迟到正文、工具或矛盾终态触发协议错误，其他候选、引用和用量可继续到达。续轮只从可唯一归属、正常停止的候选恢复签名。v1internal 原生分段保留检查点，日志记为 `incomplete`。缺检查点或投影到 Claude 时报告协议错误；已交付的前缀保留。累计用量逐字段合并，显式零生效。 | [四入口分块转发](../../src/proxy/forwarder/r5_timing_tests.rs) · [两通道续轮、分段与稀疏用量](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs) · [先读正文再放行尾帧](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_native_tests.rs) |
| CodeBuddy、WorkBuddy 国内与国际（2、3） | 一次生成须收到合法 choice 结束原因、唯一 DONE 及正常 EOF。缺结束原因时，整包返回 502，流保留前缀并交付失败事件，最终日志均为 502。两产品 × 两站 × 三入口 × 两模式分别重放缺终态和分帧用量，共 48 组。原始输入 11、缓存 3、输出 7，对应非缓存输入 8、Responses 总计 18。 | [48 组 Share 转发](../../src/proxy/forwarder/codebuddy_http_tests.rs) · [工具执行前参数校验](../../src/proxy/codebuddy/tool_contract.rs) · [WorkBuddy 本地金额账本](../../src/proxy/forwarder/workbuddy_value_tests.rs) |
| Kiro、Amazon Q（4） | Kiro 工具结果保留文本与具名引用的顺序，复用普通工具的名称映射。当前引用校验声明，历史引用可在后来移除 schema 后重放。Amazon Q 的端点缺少原生引用证据，收到这种请求时在生成前给出 400。 | [当前轮、历史轮与长名称](../../src/proxy/kiro.rs) · [两个端点的实际发送次数及正文](../../src/proxy/forwarder/kiro_feature_tests.rs) |
| Grok OAuth（6） | 上游 502、503 只影响当次请求。两个 Share 依次访问同一账号时，第二次可直接恢复。上游明确返回 429 时，仍按该账号的 Retry-After 或耗尽窗口阻断所有相关 Share。 | [两份 Share、两次请求及多窗口对照](../../src/proxy/forwarder/grok_r6_tests.rs) |
| Qoder Global OAuth、Global PAT、CN OAuth（10） | 明确禁用的资源包保留在明细中，可支配余额、容量、耗尽和限流恢复只看可用桶。桶全部禁用时余额未知，保留有效限流。旧字段缺省沿用既有行为，新的耗尽快照保留原有的较晚期限。 | [可用与禁用桶矩阵](../../src/clients/oauth/quota.rs) · [三条凭据路径、序列化重读与 Share 准入](../../src/clients/oauth/qoder.rs) |
| GitHub Copilot（7） | 模型目录保留 `billing.restricted_to`。按账号、GitHub 域及凭据代次读取官方计划和 SKU，同账号的并发查询合并。已知不匹配的模型从发现结果移除，发送前重新检查已准备的请求；权益仍未知时，对外报告 `planStatus=unverified`，由已认证上游裁决显式请求。 | [目录冲突与套餐](../../src/clients/oauth/copilot_models.rs) · [并行发现、生成次数和准备后降级](../../src/proxy/forwarder/copilot_native_tests.rs) |
| Codex HTTP OAuth（8） | 仅从本次尝试最终交付的 Responses 生命周期事件采集 ID 和模型。在 EOF、传输错误及容量错误的本地 `response.failed` 中按已知字段回填。工具 item、被丢弃的重试前缀和其他响应不参与。 | [中断前后与容量重试转发](../../src/proxy/forwarder.rs) · [缺字段及冲突 ID](../../src/proxy/response_semantics.rs) |
| Claude OAuth | 为 Messages 增加 `safeguard_results` 的兼容性回归，核对整包字段、SSE 的 `message_delta.delta`、工具 ID、出站 safeguards 及 beta。 | [Claude 原生端到端夹具](../../src/proxy/forwarder/claude_r5_tests.rs) |

Cursor、Trae、Ollama、Kimi、DeepSeek、OpenCode Zen，以及静态套餐和其余账号类型的依据逐项列在下方矩阵。自动续段、跨区或原生新端点、实际 credits 扣费和实验标签的升级继续使用「需补证的能力」中的逐操作条件。参考仓版本、离线测试和账号线上权益分别记录。[逐类对照](#逐类对照) · [需补证的能力](#需补证的能力) · [协议证据](protocol-evidence.md)

### 整体复核

- **Copilot 套餐与目录。** 发现 API、内部模型 ID 列表和发包前检查都消费同一套餐判断。复核时发现只过滤 API 描述符会留下内部模型 ID。现在对外返回的两份列表同时过滤，原始目录仍以该账号和凭据代次为键保留，套餐升级后可重新筛选。[目录过滤](../../src/clients/oauth/copilot_models/resident.rs#L78) · [发现、生成与降级回归](../../src/proxy/forwarder/copilot_native_tests.rs#L1366)
- **工具和流错误。** Amazon Q 的回环使用含 `defaultModel` 的本账号目录，分别计数目录查询和生成，确保 400 确实来自工具引用检查。Buddy 的有效工具样本带 `finish_reason=tool_calls`，另用缺业务终态样本核对失败。Gemini 的候选校验一旦拒绝非法尾帧，之后的收尾也报告失败。[Amazon Q/Kiro 回环](../../src/proxy/forwarder/kiro_feature_tests.rs#L441) · [Buddy 工具夹具](../../src/proxy/codebuddy/tool_contract.rs) · [Gemini 候选校验](../../src/proxy/gemini_semantics.rs)
- **既有兼容性用例。** 更名后的 Router 使用 `tokenswitch-router-ingress-v2`，Server 的 v1 兼容窗口使用同前缀的 v1 域。两个固定测试向量仍按旧域计算。按相同的测试密钥和载荷独立重算两份向量。SQLite 的旧写入测试继续执行 v10 形状的插入与更新，重复迁移后与仓库声明的当前版本核对，再验证失败请求的统计。[签名向量](../../src/clients/router/ingress.rs#L396) · [SQLite 历史写入](../../src/repository/server_sqlite/history_tests.rs#L124)

### 离线验收

| 检查 | 结果 |
| --- | --- |
| 完整 Rust 测试 | 最终工作区运行 `RUST_MIN_STACK=67108864 cargo test --locked --offline --jobs 1 --no-fail-fast -- --test-threads=4`。5,016 项通过，0 项失败，7 项按仓库默认设置跳过。通过项包括 4,871 项库测试、1 项二进制测试、142 项 API 合同，以及 Cursor 夹具和租约协议各 1 项。跳过项涉及 Ollama 实号、隔离内存环境、指定 Bun 运行时和性能基准。 |
| 编译、格式与静态分析 | `cargo check --locked --offline`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`、对含 `include!` 文件的全量 rustfmt 检查及 `git diff --check` 均通过。 |
| 后端静态审计 | `node --test scripts/audit/*.test.mjs` 通过 2,093 项。Provider Phase 0 的 6 项包含在此总数内，另将 `TOKENSWITCH_ROUTER_ROOT` 指向本地 `tokenswitch-router` 仓库，校验了 19 个写入点及 Router 兼容清单。 |
| 产品与文档 | 产品覆盖生成物、静态 UI 注册矩阵、协议桥接、Token Market 解耦、文档索引和来源审计通过。按本地 Git 提交逐一核对了文中的 107 个固定提交链接。 |

本轮验收使用本地 HTTP/SSE 回环、内存或临时 SQLite 库和静态合同。线上计量与权益的验收条件列在文末。[需补证的能力](#需补证的能力)

### 产品覆盖口径

| 核对口径 | 当前值和解释 |
| --- | --- |
| 账号、Provider 与 App | 账号管理枚举 22 类。16 类持有推理凭据（15 类原生 OAuth 加 DeepSeek 导入），6 类账号记录用于兼容元数据（Cursor SDK Key、Ollama Cloud、Bedrock、NVIDIA、DeepSeek API 的推理凭据由 Provider 持有，另有只读的退役 Gemini CLI）。产品要求覆盖 29 个 ProviderType、42 个 ProviderType/App 组合，其中 Claude 22、Codex 18、Gemini 2。UI 审计另报 46 个 UI 组合、15 个账号中心条目。[账号枚举](../../src/domain/accounts/managers.rs#L1052) · [覆盖表](coverage.md) |
| 产品族与 Profile | Registry 登记 40 个 family、93 个 Profile、30 个 driver。69 个 Profile 允许创建（65 个可见、4 个隐藏 Web），另有 24 个仅供既有记录。标为 experimental 的 67 个由 44 个可见可创建项、4 个隐藏可创建项、19 个历史项组成。[Registry](../../assets/contract/provider-registry.json) |
| Gemini 客户端 API | 可创建且可用的三类为 Antigravity OAuth、Google Gemini API Key、Custom。前两类各占一项 ProviderType/App 组合，Custom 通过 Profile 和 driver 的组合额外开放。Custom 的四种上游是 Gemini Native、Anthropic Messages、OpenAI Chat、OpenAI Responses，计数、嵌入等动作按绑定驱动判断。旧计划的 61 个组合已随入口收敛而过时。[绑定和动作](../../src/domain/providers/gemini_ingress.rs) |
| 验证等级 | 操作证据索引共 242 条，233 条夹具、9 条历史，242 条均为 `live_pending`。按操作分为 232 条 forward、8 条 test、2 条 discovery。本文另列模拟上游的实际观察。[操作证据](../../assets/contract/provider-conformance-evidence.json) |

## 实施前的工作区快照

| 项目 | 开始实施时的源码与离线结果 | 当时确定的验收工作 |
| --- | --- | --- |
| 1 · Antigravity 工具签名 | 流与整包已按候选索引收集，普通 `STOP` 才允许补签。按工具历史匹配出多个候选时放弃回填。两条 OAuth 通道均已通过“下一次上游实际收到哪个签名”的回归，重复调用 ID、候选缺终态或被过滤也有覆盖。[收集](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_replay.rs#L1241) · [唯一匹配](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_replay.rs#L574) · [两通道回环](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L383) | 保留这组回归。第 5 项改读取时机、第 9 项区分分段后，再验候选签名按时发布及取消后的缓存。 |
| 2 · Buddy 结束判定 | 解码器要求合法 `finish_reason`、唯一 `[DONE]` 和干净 EOF，整包聚合器移除了默认 stop。用基线的 24 组缺终态输入复测，12 个非流请求得到 502，12 个流请求交付前缀后发出错误，日志均记 502，每组只生成一次。[解码器收尾](../../src/proxy/codebuddy.rs#L433) · [合法结束原因](../../src/proxy/codebuddy.rs#L879) | 将两产品 × 两站点 × 三入口 × 两模式的异常样本纳入常规回归，覆盖已交付的前缀和完整工具参数。 |
| 3 · Buddy 分帧用量 | 整包聚合器已按字段合并。重放 24 组 11 / 3 / 7 样本，三入口的日志均有非缓存输入 8、缓存读 3、输出 7，Responses 总量恢复为 18。[累计快照合并](../../src/proxy/codebuddy.rs#L1240) · [嵌套字段合并](../../src/proxy/stream_transforms.rs#L3555) | 固化显式零、重复快照、消费记录与 Share 对账。金额验收要有可归属的扣减记录。 |
| 5 · Gemini 候选终态 | 单测验证同一候选结束后拒绝迟到正文、接收独立引用和 usage。四入口的正式转发回归仍失败。IDE / Agy 另有按单帧终态提前结束读取的分支，分块到达的元数据会受影响。[候选校验](../../src/proxy/gemini_semantics.rs#L156) · [四入口回归](../../src/proxy/forwarder/r5_timing_tests.rs#L1358) | 先修读取结束条件。各入口的分块实测见下表。 |
| 4、6、7、8 · Kiro、Grok、Copilot、Codex | 当前构造器仍将工具引用文本化，Grok 仍把普通 5xx 写作账号限流，Copilot 描述符仍省略套餐约束，Codex 两个本地失败帧构造器仍缺少已交付的身份。[Kiro](../../src/proxy/kiro.rs#L1745) · [Grok](../../src/proxy/grok.rs#L1470) · [Copilot](../../src/clients/oauth/copilot_models.rs#L314) · [Codex](../../src/proxy/forwarder.rs#L34100) | 按第 4、6、7、8 项的正反例分别实施。 |

**第 5 项的分块结果。** 上游发出候选 0 的正文及 `STOP`，确认第一个客户端数据块已经交付后，才放行一个尾帧。与把若干帧写进同一块的测试相比，这个次序能检出转发器是否继续读取。五种尾帧各测四个入口，共 20 组，每组上游生成 1 次。错误发生时 HTTP 头已经提交，表中的 502 是 RPC 错误码和最终请求日志的状态。[正式转发夹具](../../src/proxy/forwarder/r5_timing_tests.rs#L1358) · [已有整块 grounding 夹具](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L59)

| 单独到达的尾帧 | Google Gemini Key、Custom Gemini Native | Antigravity IDE、Agy CLI 的 Gemini 入站 |
| --- | --- | --- |
| 同一候选的新正文，或将结束原因改为 `MAX_TOKENS` | 均拦截，发出 Google RPC 错误，日志 502 | 客户端只看到首块，尾部无 RPC 错误，日志 `completed/200` |
| 独立 `usageMetadata`，输入 11、输出 7 | 客户端收到两字段，日志也记录 11 / 7 | 客户端和日志均缺少两字段 |
| 已结束候选的独立 `citationMetadata` | 引用 URI 送达 | 引用 URI 未送达 |
| 候选 1 的正文及 `STOP` | 候选 1 送达 | 候选 1 未送达 |

公开 Google Key 与 Custom 的 `http.gemini_native` 驱动都启用了等待 EOF 的观察器。v1internal 经过通用终态探测器时，只要单个上游事件中出现的候选都带结束原因，探测器就能置位 `Completed`。流主循环随后可直接进入收尾，因此后续网络读取没有发生。修复位置包括主循环和探测器。在现有取消、空闲和总时限内继续读取其他候选和合法元数据。独立保留已完成候选的提前签名发布条件。验收时对同一组输入分别采用合块、分块、跨事件边界切块，并核对客户端收到的字节、RPC 状态和最终日志。[公开 Native 选择](../../src/proxy/forwarder.rs#L4676) · [等待 EOF 的分支](../../src/proxy/terminal_detector.rs#L351) · [单事件终态判定](../../src/proxy/terminal_detector.rs#L369) · [主循环结束读取](../../src/proxy/forwarder.rs#L6050) · [既有提前续轮](../../src/proxy/forwarder.rs#L42673)

## 基线提交上复现的八项问题

以下实际结果对应提交 `8335f2be4276`。前表记录了同一条件在实施起点的变化。基线代码链接固定到该提交。

### 1. Antigravity 两条 OAuth 通道混合不同候选的工具签名 · P1

一次 Gemini 响应可用 `candidate.index` 标识候选，每个事件中的数组位置可以重新从 0 开始。本仓主解析器按索引维护结束状态。签名收集器每次取 `candidates.first()`，把各事件的 parts 合并到同一份 content。后到的独立签名可以补给紧邻的无签名工具调用，所取候选带非空 `finishReason` 即可提交缓存。账号、凭据代次和 Share 校验都能通过，因为这次混合发生在**同一请求内**。[候选结束状态](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/gemini_semantics.rs#L85) · [签名归属](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/antigravity_replay.rs#L689) · [收集入口](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/antigravity_replay.rs#L1315) · [发布缓存](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/providers/antigravity/mod.rs#L645)

回环使用 `0: functionCall(call-a, lookup)` → `1: 独立签名 + STOP` → `0: STOP`。两条 OAuth 通道均在下一次 `functionResponse(call-a)` 的**上游请求体**中发出了候选 1 的签名。对照组把签名和 STOP 都放在调用所属的候选 0，只需两帧即可正确恢复。两种通道 × 两种签名归属共四组，每组两次生成。断言位置是第二次发包的 `/request/contents/1/parts/0/thoughtSignature`。CLIProxyAPI 的结束探测和 Manager 的收集逻辑也会读数组首项，不能直接拿这段代码修复。[参考结束条件](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/antigravity_reasoning_replay.go#L750) · [参考收集](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/proxy/mappers/gemini/collector.rs#L114)

**实施与验收**　让流式与整包回放共用候选键和可发布终态。按上一轮的候选及可用的工具 ID、名称、参数匹配续轮，只补回能唯一归属的签名。单候选缺省索引兼容现有回复。多个候选归属不明时跳过自动补签，对稀疏或极大索引按缓存预算设限。保持单候选已完成但连接仍开着时的续接，以及缓存限额、过期和代次校验。回归覆盖候选交换顺序、同名调用、同一 ID 在不同候选重现、未结束和过滤候选、刷新后迟到的帧。验收直接检查下一次上游请求体。[原有提前续接回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L42670)

### 2. CodeBuddy / WorkBuddy 会把缺少结束原因的回复交付为成功 · P1

上游返回一个含 `delta.content="partial"`、`finish_reason=null` 的 choice，再发 `[DONE]` 和正常 EOF。两种产品、两个站点各测三种入口和两种响应模式，共 24 组，每组只产生一次上游生成。HTTP 均为 200。三个非流式入口都把缺少业务终态的回复标为成功，流式入口之间也出现分歧。[解码器收尾](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/codebuddy.rs#L423) · [整包默认 stop](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/codebuddy.rs#L1100)

| 客户端入口 | 非流式实际结果 | 流式实际结果 |
| --- | --- | --- |
| Chat Completions | 聚合器补出 `finish_reason="stop"` | 转发片段和 `[DONE]`，没有 choice 结束原因，请求日志记 `completed` |
| Claude Messages | `stop_reason="end_turn"` | 已交付文本，随后发 `error` |
| OpenAI Responses | `status="completed"` | 已交付文本，随后发 `response.failed` |

Hub 的聚合器也把默认 finish 设为 stop，cli2api 以 DONE 结束读取。本仓的 Ollama Chat 已能区分 choice 结束和传输结束，提供了更合适的内部对照。[Hub 聚合](https://github.com/niyouqianma/workbuddy2api-hub/blob/b14108926feb5bf8b00755692d59944a38faff37/wb_proxy.py#L20989) · [cli2api 聚合](https://github.com/caigee-cmd/cli2api/blob/845a4953814d497f13825255e2d8b52c4a84e98d/internal/providers/workbuddy/sse.go#L39) · [Ollama 双重终态](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/ollama.rs#L11)

**实施与验收**　在 Buddy 共享解码层同时要求合法的 choice 终态、唯一 DONE、干净 EOF。对 stop、tool_calls、length、content_filter 逐项保留原义，继续允许独立 usage 尾帧。缺少业务终态时，非流式返回上游协议错误，已提交的流通过所属协议报告失败，日志记失败并保留已观测用量。现有单测允许纯 DONE 后正常 EOF，要同步调整该断言，保留其对重复 DONE、DONE 后业务数据的检查。在上述 24 组外再验纯 DONE、role-only、工具参数未闭合和重复终态，上游生成始终为 1 次。[现有终态断言](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/codebuddy.rs#L1640) · [现有三入口回环](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder/codebuddy_http_tests.rs#L1264)

### 3. Buddy 非流式聚合覆盖先前的用量字段 · P1

同一合法文本回复先发 `finish_reason=stop`，再用两次 `choices=[]` 分别报告 `prompt_tokens=11, prompt_tokens_details.cached_tokens=3` 和 `completion_tokens=7`，最后 DONE 和 EOF。两产品、两站点、三种入口和两种响应模式共 24 组。[整块覆盖位置](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/codebuddy.rs#L1205) · [聚合调用链](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L22236)

| 观察位置 | 流式 | 非流式 |
| --- | --- | --- |
| Chat Completions | 两个独立 usage 帧都交付 | usage 仅剩 `completion_tokens=7`，输入和缓存字段缺失 |
| Claude Messages | 非缓存输入 8、缓存读 3、输出 7 | 输入 0、输出 7，缓存读 3 丢失 |
| OpenAI Responses | 总输入 11（含缓存 3）、输出 7、总计 18 | 输入 0、缓存 0、输出 7、总计 7 |
| 三入口请求日志 | 非缓存输入 8、缓存读 3、输出 7 | 输入和缓存读均为空，输出 7 |

非流聚合逐包替换整个 usage，最后一个仅含输出的快照覆盖前面的输入。金额还经过单独的 `raw_usage` 观测路径，本轮没有金额账本的差额证据。[原始计量观测](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L21672) · [Buddy 字段口径](codebuddy-oauth.md)

**实施与验收**　按字段合并同一次调用的累计快照，区分缺失和显式零，保留最新有效值。沿用 Buddy 已验证的缓存别名和包含关系，让客户端、请求日志和计量各自从同一组可归属字段投影。用上述 11/3/7 样本、重复整包、显式零、稀疏尾包、冲突字段、错误中携带用量分别验收。检查 Share 金额账本是否受影响，只能依据可归属的真实 token/credits 记录断言金额。Qoder 的逐字段写回和本仓 WorkBuddy 金额夹具可复用。[Qoder 累计快照](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/qoder.rs#L550) · [WorkBuddy 计量测试](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder/workbuddy_value_tests.rs)

### 4. Kiro 丢失 ToolSearch 结果中的工具引用 · P1

`tool_result.content=[{"type":"tool_reference","tool_name":"look"}]` 会被转成上游 `[{"text":""}]`。在引用前后加入文本，结果只有 `before\nafter`。使用正式请求构造器，当前轮、历史轮分别重放，两种输入的四个组合均得到该结果。工具调用与结果 ID 配对仍存在，因而调用方没有收到参数错误。kiro.rs 会保留结构和相对顺序，对当前轮的引用校验工具定义，同时允许历史轮在后续请求未重声明 schema 时回放。[本仓构造](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/kiro.rs#L642) · [文本化位置](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/kiro.rs#L1745) · [参考转换与校验](https://github.com/ZyphrZero/kiro.rs/blob/9e7718383f0c2c5c2cc4649d885f20873dcaa8a2/src/anthropic/converter.rs#L1526) · [参考历史回归](https://github.com/ZyphrZero/kiro.rs/blob/9e7718383f0c2c5c2cc4649d885f20873dcaa8a2/src/anthropic/converter.rs#L5390)

**实施与验收**　先将无法保真的输入显式报告给调用方。对已证实能承载引用的 Kiro 端点，复用本仓工具名称映射，在原位置写出具名引用。验证纯引用、混合文本、长名称映射、当前轮缺 schema、历史轮已卸载 schema、普通工具结果与图片。合法形状核对最终请求 JSON，拒绝形状的上游生成数为 0。Amazon Q 共用部分转换，分别取得其支持依据，再启用相应原生形状。[本仓工具映射](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/kiro/tool_bridge.rs) · [Q 区域与 origin](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/domain/providers/amazon_q.rs)

### 5. Gemini 原生流允许已结束候选继续产生正文 · P1

用 Google Gemini API Key 的正式转发入口发出 `index=0, text=early, finishReason=STOP`，再发同索引 `text=later`。两段均交付，日志为 `completed/200`。把第二帧改为同索引的 `MAX_TOKENS`，两种互相矛盾的结束原因均交付，日志变为 `incomplete/200`。对照中，第二个候选正常生成、全局 usage 单独到达，均正确完成。根因是 `GeminiTerminal::observe` 记录了 `finished`，后续仍可更新该候选，截断状态还会影响整个请求。[本仓候选状态](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/gemini_semantics.rs#L85) · [公开入口回环基础](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder/r5_timing_tests.rs#L960) · [参考 length/filter 语义](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/test/provider/gemini.test.ts#L1790)

**实施与验收**　把结束原因保存在候选索引下，提交异常帧前先校验。同索引晚到的正文、工具或矛盾终态应得到协议错误。保留其他候选的正常输出、全局 usage 及有原协议依据的迟到 grounding/citation 元数据。已发前缀保持可读，并产出 Google RPC 错误或相应下游失败事件。分别验公开 Key、Antigravity IDE、Agy 和 Custom 的 Gemini Native 绑定。整包、分块、跨 chunk 的状态一并复核。此项与第 1 项可以共用候选索引规则。[本仓聚合](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/streaming.rs#L83) · [晚到 grounding 的对照](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder/antigravity_r5_tests.rs#L58)

### 6. Grok 上游短暂 5xx 会让固定账号的下一次请求收到本地 429 · P1

direct OAuth 遇到任意 5xx 时，`parse_cooldown_until_ms` 给出两分钟时限。转发层把它写入绑定账号的 `rate_limited_until`。Share 在发送下一次独立请求前读取该字段，以 `account_rate_limit` 拒绝。健康探测侧已经能分别表示 `upstream` 和 `rateLimit`。[状态码映射](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/grok.rs#L1439) · [账号写入](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L20822) · [账号判定](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/domain/accounts/store.rs#L494) · [Share 读取](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/domain/sharing/model_health.rs#L522) · [健康类别](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/api/provider_health_scheduler.rs#L1594)

回环四次分别使用新的固定账号和 Share。每组同一模型连续发起两次独立的 Responses 请求，上游第一次返回表中状态，若收到第二次请求就返回成功。首个错误均无额度或 reset 提示。

| 首次上游状态 | 首次客户端状态 | 紧随其后的客户端状态 | 两次合计到达上游 | 首次请求后的账号期限 |
| --- | --- | --- | --- | --- |
| 502 | 502 | 429 | 1 | 约 120 秒 |
| 503 | 503 | 429 | 1 | 约 120 秒 |
| 400 | 400 | 200 | 2 | 无 |
| 429 | 429 | 429 | 1 | 约 60 秒 |

sub2api 区分服务故障、模型拥塞和额度超限。它对普通 5xx 也设两分钟冷却，随后允许调度其他账号。本仓固定单账号时，同样的冷却会直接中断服务并对客户端报告额度限制。参考价值在于错误分类及作用范围。[参考 5xx 分支](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_upstream_failure.go#L172) · [参考 team/model 窗口](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_team_rate_limit.go#L58)

**实施与验收**　没有账号级限额证据的普通 5xx 只进入请求错误与 Provider 健康记录。复跑表中四组，502/503 组的首次错误各交付一次，第二次独立请求应能发给同一账号并得到桩的 200。上游的 429 继续按有效 Retry-After、耗尽的 requests/tokens 窗口和既有兜底策略处理。另验凭据轮换、较晚旧期限、多 Share 共用账号，以及首段已交付后上游失败。历史期限若缺少可辨别的来源，按既有 TTL 自然到期，保留已有的真实限额。模型专属额度另外取证。[现有 429 回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder/grok_r6_tests.rs#L398) · [绑定代次写入](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/state.rs#L15880)

### 7. Copilot 模型准入遗漏账号套餐限制 · P2

magpie 的历史目录有同时满足 `policy.state=enabled`、`model_picker_enabled=true`、可用 Messages 端点的模型，另以 `billing.restricted_to` 指定套餐。其测试区分普通个人订阅、教育 SKU、Pro+、商业订阅。目标已有短期 token、域名、端点和目录新鲜度约束，但描述符未保留这组限制。额度刷新把 `copilot_plan/access_type_sku` 存进该账号的 `raw.copilotUsage`。[参考目录样本](https://github.com/yetone/magpie/blob/156725f8a20d3e22ba1d36a4f2cb5e932c26d965/internal/provider/testdata/copilot-models-2026-08-01.json) · [参考 SKU 判定](https://github.com/yetone/magpie/blob/156725f8a20d3e22ba1d36a4f2cb5e932c26d965/internal/provider/copilot_entitlement.go#L14) · [本仓描述符](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/clients/oauth/copilot_models.rs#L314) · [账号快照写入](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/clients/oauth/quota.rs#L5812)

回环让模型仅允许 `business/pro_plus` 且其余条件全部满足。在同一模拟目录下，`individual`、`individual + free_educational_quota`、`business` 三个绑定账号都向模拟 Messages 上游生成了 1 次，桩均回 200。本地提前拦截的预期是个人和教育两组生成 0 次，business 组生成 1 次。参考项目报告其真实上游曾回 400，本轮状态码来自模拟服务。[参考套餐对照](https://github.com/yetone/magpie/blob/156725f8a20d3e22ba1d36a4f2cb5e932c26d965/internal/provider/copilot_plan_models_test.go#L8) · [本仓推理计划](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/state.rs#L17557)

**实施与验收**　在账号目录描述符中保存受限套餐，使用同账号、同凭据代次的官方计划/SKU，以 SKU 区分教育等特例。受限模型遇到明确不匹配应在发现和生成两端一致排除。权益未知或过期时合并同账号的刷新。刷新后仍未知则标记“套餐待核实”，显式请求沿用现有已认证目录与端点准入，由上游确认权益。无限制模型沿用现有路径。magpie 的未知套餐对照同样保留已发现模型。冲突重复行、套餐升降级、GHES/public、目录撤权、准备后权益变化都要复核。明确拒绝的生成数为 0，匹配组为 1。管理页的显示名或根据额度推算的档位仅供展示。[目录去重与冲突](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/clients/oauth/copilot_models.rs#L267) · [现有发送前回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/state/copilot_inference_tests.rs)

### 8. Codex HTTP 流中途失败时丢失已交给客户端的响应 ID · P2

固定 Codex OAuth 账号的 `response.created` 已交付 `id=resp_research, model=gpt-probe`，随后发出可见文本。普通 EOF 和上游容量错误这两种结束方式均只生成 1 次、均返回 `response.failed`。合成失败事件的 `response` 对象均没有原 ID 和模型。按 ID 归集事件的 SDK/日志很难把失败归回本轮。codex2api 在自己的 HTTP relay 中只从实际交付的生命周期帧采集元数据，还测试了过滤、合并写和未交付的重试前缀。[参考记录点](https://github.com/james-6-23/codex2api/blob/bf61584192077c340e9c7f3cadf2f7631e3d6c21/proxy/handler.go#L3653) · [参考回归](https://github.com/james-6-23/codex2api/blob/bf61584192077c340e9c7f3cadf2f7631e3d6c21/proxy/stream_break_test.go#L61) · [本仓常规错误](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L34097) · [本仓容量错误](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/openai_capacity_shed.rs#L371)

**实施与验收**　在产生最终下游字节的这一层，记录本次尝试已对外发布且通过校验的响应标识，使两种合成错误共用。原样保留上游自带的失败终态。缺字段时按实际观察逐字段填充。用“仅 ID”“仅模型”“重试前丢弃的前缀”“不同 ID 冲突”“工具 item ID”“客户端取消”验证，不得引入额外生成。HTTP OAuth 先落地，API Key 和 WS 只在各自入口证实同一缺口时接入。[已有提交后不重放回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8335f2be4276acfe3ca4a63ca217e14f13f49eb6/src/proxy/forwarder.rs#L55667)

## 实施前工作区补充复现的三项问题

### 9. Antigravity 长回复的 CONTINUATION 被计为整轮完成 · P1

CLIProxyAPI 把 `CONTINUATION` 识别为当前生成分段结束。它为 Claude 桥接和原生客户端分别测试了带令牌的后续分段。OpenCode 的 Gemini 客户端也使用候选携带的 `continuationToken` 接回下一段，并区分缺令牌、客户端超时和真正的 `MAX_TOKENS`。Server 的候选状态只排除空值及 `FINISH_REASON_UNSPECIFIED`，Claude 桥把未识别的结束原因映射为 `stop_sequence`。这与工具结果发起的下一轮、Codex 的 `previous_response_id` 是三个独立操作。[CLIProxyAPI 分段判定](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/helps/antigravity_continuation.go#L167) · [Claude 整包对照](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/antigravity_continuation_test.go#L581) · [OpenCode 分段传输](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/src/protocols/gemini.ts#L798) · [Server 候选结束原因](../../src/proxy/gemini_semantics.rs#L20) · [Messages 映射](../../src/proxy/transforms.rs#L7670)

IDE / Agy × Claude / Gemini × SSE / 整包共 8 个组合。每组分别输入带令牌的 `CONTINUATION`、缺令牌的 `CONTINUATION`、同时有令牌的 `MAX_TOKENS`、正常 `STOP`，共 32 次。桩在首段放入可见正文。32 次均只发起 1 次上游生成，HTTP 状态均为 200。两种 `CONTINUATION` 在 Claude 侧都得到 `stop_sequence`，原生 Gemini 保留原原因及上游实际给出的令牌。两条通道的流日志均把该分段记作 `completed`。带令牌的 `MAX_TOKENS` 仍按长度结束。原生协议的调用方可以观察到分段，Claude 调用方收到的却是本轮已经结束的信号。[复跑入口与账号绑定](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L36) · [现有流式停止映射](../../src/proxy/stream_transforms.rs#L2618)

**实施与验收**　先让候选状态、日志和 Claude 投影区分“需要下一段”与整轮完成。原生 Gemini 保留上游令牌和分段原因，缺令牌且无法继续时报告协议错误。暂不接续的 Claude Messages 在响应提交前返回能识别分段原因的上游错误，已提交流保留前缀并发送一次 `error`。自动续段单独排期，在相应通道验证令牌往返后，仅在固定账号、同模型、同一候选能确定对应关系时开启。验收时逐段核对正文交付次数，签名仅由明确完成的候选发布。重复令牌、取消、超时或额度耗尽时停止。一次普通重试不得重发已交付的生成。若开启显式续段，两段成功的预期上游次数为 2，分别核对每段计量与客户端合并用量。公开 Google Key 与 Custom Gemini Native 单独取证。[OpenCode 缺令牌和长度对照](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/test/provider/gemini.test.ts#L2262) · [续段用量口径](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/src/protocols/gemini.ts#L517)

### 10. Qoder 把禁用资源包的剩余额度计入可用余额 · P1

cli2api 在计算可支配额度时排除 `available=false` 的资源包，详情仍保留其数值。Server 解析了 `available` 并在 `extra_usage` 记录它，但求 `positive_remaining`、总容量和总余额时遍历全部桶。有正余额的禁用包因此可以覆盖 `isQuotaExceeded=true`，并请求清除与本次重置时刻相等的既有账号限流。这会影响 Share 的本地准入判断，上游仍自行执行套餐限制。[参考求和](https://github.com/caigee-cmd/cli2api/blob/845a4953814d497f13825255e2d8b52c4a84e98d/internal/providers/qoder/quota.go#L38) · [参考禁用包用例](https://github.com/caigee-cmd/cli2api/blob/845a4953814d497f13825255e2d8b52c4a84e98d/internal/providers/qoder/quota_test.go#L83) · [本仓求和](../../src/clients/oauth/quota.rs#L1605) · [条件清除期限](../../src/domain/accounts/store.rs#L1567) · [Share 所用的账号判断](../../src/domain/accounts/store.rs#L548)

复用正式额度解析器，基础包为已用 100 / 总量 100，组织包总量 50、剩余 40。前三组只改变组织包的可用标志。当前 `false`、`true` 与省略标志均算出总量 150、剩余 40，报告 `available` 并请求条件清除限流。去掉组织包则报告总量 100、剩余 0、`exhausted`，设置到期时刻。若禁用包只有 `available=false`、没有数值，当前报告 `unknown`。这五组输入定位在控制面解析器，未向真实 Qoder 发起推理。[账号额度更新](../../src/clients/oauth/quota.rs#L1500) · [已有多桶对照](../../src/clients/oauth/quota.rs#L7082)

**实施与验收**　从同一组可支配桶得出容量、剩余量、使用率、耗尽标志和限流变更。保留所有桶的原始详情，以及当前对缺失值、个人零容量、冲突别名的处理。以上样本中，禁用组织包与去掉它应同为 100 / 0 且耗尽，可用组织包与旧版省略标志仍为 150 / 40。另验附加包被禁用、没有任何可判定桶、限流期限不同及较晚的旧快照。对 Global OAuth、Global PAT、CN OAuth 独立核对刷新结果、持久化及 Share 准入。付费生成与目录明确标价为零的模型是否共享账号阻断，需要独立的模型权益证据。[现有未知余额回归](../../src/clients/oauth/quota.rs#L7155) · [参考可支配桶条件](https://github.com/caigee-cmd/cli2api/blob/845a4953814d497f13825255e2d8b52c4a84e98d/internal/providers/qoder/quota.go#L26)

### 11. Antigravity 非流式聚合覆盖分帧上报的输入和缓存 token · P1

IDE 和 Agy 为非流式客户端从上游 SSE 聚合整包。候选状态内部逐字段观察用量，成功响应却用最后一次出现的整块 `usageMetadata` 覆盖前值，随后从成功 JSON 生成客户端输出和日志。Manager 也保留最后一个用量对象。已有的整份 usage 尾帧能通过，无法检出两帧各含一半字段的情形。[本仓顶层字段写入](../../src/proxy/streaming.rs#L1076) · [成功与错误用量路径](../../src/proxy/forwarder.rs#L30416) · [Manager 取最后一份 usage](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/proxy/mappers/gemini/collector.rs#L106)

用含文本、STOP 和 `promptTokenCount=11, cachedContentTokenCount=3` 的帧开头，再单发 `candidatesTokenCount=7`，最后发送候选 0 的引用元数据。两账号类型 × 两入口 × 两模式共 8 组，所有请求都只生成 1 次。Gemini SSE 交付两份 usage，整包只剩输出 7。Claude SSE 最终为非缓存输入 8、缓存读 3、输出 7，整包变为输入 0、输出 7。两种客户端的流式日志均记录原始输入 11、缓存读 3、输出 7，非流日志只保留输出 7。此样本的所有帧一起交给回环上游写出。网络分次送达的行为另见第 5 项。[聚合入口](../../src/proxy/forwarder.rs#L4746) · [既有完整用量回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L59)

**实施与验收**　按 Gemini 字段语义合并一次生成中的累计快照，保留可归属的未知扩展及计量明细，显式零覆盖，缺失字段沿用上次观测。同一快照重复两次，数值应保持一致。验上面的 11 / 3 / 7、整份快照、仅输出、先 usage 后引用、迟到错误、合法的另一候选以及上述样本切成多个网络块。原生响应、Claude 投影和两种日志都应保留相应口径，缺少官方 token 或 credits 时保持未知。Share 金额另按原始可归属账目核对。先改共用的 v1internal 聚合器，公开 Key / Custom 由各自实际调用路径决定是否受影响。[用量归一](../../src/proxy/gemini_semantics.rs#L102) · [已验证的另一种稀疏快照合并](../../src/proxy/qoder.rs#L550)

## 逐类对照

下表保留实施前的逐类判断，从凭据的持有者跟到实际发送请求的驱动。括号中的标识对应产品清单里的 ProviderType。相同表行中的产品仍要分别验收，尤其是不同站点、不同登录来源与带相同名称的模型。静态 Coding Plan、隐藏 Web、Custom 在 Profile 层区分。本轮已实施项按问题编号回查文首。[实施结果](#2026-12-02-实施结果) · [Provider 清单](../../assets/contract/server-provider-requirements.json) · [Profile 及绑定](../../assets/contract/provider-registry.json)

| 账号类型或入口 | 参考实现和当前实现 | 增强或复核条件 |
| --- | --- | --- |
| Antigravity IDE OAuth（`antigravity_oauth`）、Agy CLI OAuth（`agy_oauth`） | CLIProxyAPI 对回放区分会话和任务来源，Manager 收集签名时也取首个候选。本仓分别绑定产品、账号、项目、Share、会话及凭据代次。Agy 的额度另走 `retrieveUserQuotaSummary`。当前工作区的终态及签名收集均使用候选索引。 [CLIProxyAPI 回放](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/antigravity_reasoning_replay.go#L202) · [Manager 收集器](https://github.com/lbjlaq/Antigravity-Manager/blob/148838519e12b2f27aec227a4e789e9bacde2f49/src-tauri/src/proxy/mappers/gemini/collector.rs#L114) · [本仓候选回放](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_replay.rs#L1241) · [Agy 额度](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/clients/oauth/quota/agy.rs#L57) | 已有唯一补签回归。优先处理 IDE 与 CLI 延迟到达的尾帧、分段结束及非流式计量（5、9、11），同时保留多轮工具与轮换回归。参考仓的 Compact 使用自己生成的摘要封装，原生 Compact 仍需独立操作证据。[参考封装](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/helps/antigravity_compaction.go#L25) · [本仓 Compact 条件](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_compaction.rs#L7) |
| Claude 订阅（`claude_oauth`）、官方 API Key（`claude`）、Custom bearer（`claude_auth`） | CLIProxyAPI 把缺 `message_stop` 计为异常。codex2api 新增 `dangerous-tool-use-2026-09-03`。本仓 OAuth 已支持这个 beta，Messages 会按请求组装，count_tokens 单独清理生成字段，流检查内容块、工具 JSON 与结束顺序。API Key 和 bearer 另走静态凭据。[参考终态](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/claude_executor_stream.go#L465) · [codex2api 的 Claude OAuth beta 回归](https://github.com/james-6-23/codex2api/blob/bf61584192077c340e9c7f3cadf2f7631e3d6c21/proxy/claude_auto_mode_test.go#L19) · [本仓 beta](../../src/proxy/claude_oauth.rs#L1957) · [本仓消息状态](../../src/proxy/anthropic_semantics.rs#L325) | 为客户端升级增加 JSON 与 SSE 的 `safeguard_results` 响应字段断言，连同现有 advisor 生成与计数用例验收。参考仓 Claude → Chat 的工具参数增量只适用于实际发生该方向转换的入口。[参考计数测试](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/claude_executor_beta_policy_test.go#L447) · [参考增量](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/translator/claude/openai/chat-completions/claude_openai_response.go#L327) |
| OpenAI/Codex 订阅（`codex_oauth`）、OpenAI API Key 与兼容端点（`codex`） | 订阅驱动使用 Responses HTTP 或 WS。代码中的 `ResponsesWebSocketPool` 专指符合会话和握手条件时复用的**上游 Responses WebSocket**。codex2api 为 HTTP Responses relay 的已发起响应保留标识，本仓常规错误帧和容量错误帧有各自的构造点。[参考断流](https://github.com/james-6-23/codex2api/blob/bf61584192077c340e9c7f3cadf2f7631e3d6c21/proxy/handler.go#L3653) · [本仓 WS 复用](../../src/proxy/forwarder.rs#L683) · [本仓协商回归](../../src/proxy/forwarder/codex_r6_tests.rs) | 修复客户端可见的失败响应关联。HTTP OAuth、API Key 直通和 WS 桥分别验收。关于 Claude 历史中的 `commentary/final_answer`，参考仓会按模型和消息位置推断。本仓已经记录有损投影，在取得同一模型的对照前保留现有行为。[参考 phase](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/translator/codex/claude/codex_claude_request.go#L69) · [本仓 phase](../../src/proxy/responses_phase.rs#L42) |
| 公开 Google Gemini Key（`gemini`）、旧 Gemini CLI（`gemini_cli`）、Custom | OpenCode 的 Google 测试区分生成截断、过滤候选及 prompt 层阻止。本仓公开 key 走原生协议，旧 CLI 已退役。Custom 可将 Gemini 入站桥接到 Messages、Chat、Responses，也可选 Gemini Native。[参考候选夹具](https://github.com/anomalyco/opencode/blob/cd0d037d68f389230c6452f846b3a43635cf2bf9/packages/ai/test/provider/gemini.test.ts#L1784) · [本仓候选语义](../../src/proxy/gemini_semantics.rs#L85) · [当前入口及操作](../../src/domain/providers/gemini_ingress.rs) | 公开 Key 与 Custom Gemini Native 已通过第 5 项分块正反例。只在实际承载原生候选的路径上改状态机。另外三种 Custom 上游继续按各自协议验收。旧 CLI 的登录、刷新和新建维持退役政策。[兼容说明](gemini-cli.md) |
| Cursor OAuth（`cursor_oauth`）、Cursor SDK Key（`cursor_apikey`） | OmniRoute 合并同一 key 的并发换票，活跃 h2 流承接工具结果，冷启动由完整历史重建。本仓的 SDK Key 归 Provider，OAuth 属绑定账号。凭据缓存和挂起工具分别有作用域，重名或过期的工具 ID 有专门处理。[参考换票](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/services/cursorApiKeyAuth.ts#L147) · [参考 h2 续接](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/cursor.ts#L1335) · [本仓凭据范围](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/credential_cache.rs#L36) · [本仓工具会话](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/session.rs#L1324) | 既有回归覆盖取消时关闭 h2 两端、相同会话 ID 按作用域并存、挂起工具会话自然过期。后续在 OAuth 与 SDK Key 上分别验证热续接、冷重建、并发工具和换票后的用量归属。[取消回归](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/lifecycle_tests.rs#L162) · [挂起与过期](https://github.com/Xiechengqi/tokenswitch-client/blob/da751ef7033235ffe4e46277f0a5309f6ff685a0/src/proxy/cursor/session.rs#L1156) |
| Grok OAuth（`grok_oauth`） | sub2api 按 requests、tokens 解析 reset，grok2api 的 Build 流按真实生成进展计空闲时间，慢读期间停止该时钟。本仓 direct 的多维 429、无效提示回落、代次隔离已有回归。实测普通 502/503 会写两分钟账号冷却，下一次独立请求在发包前收到 429。[参考窗口](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/pkg/xai/quota.go#L165) · [Build 计时](https://github.com/chenyme/grok2api/blob/8535932b0783db2033657f36e2e1a84196c4e151/backend/internal/infra/provider/cli/semantic_streamidle.go#L39) · [本仓错误分类](../../src/proxy/grok.rs#L1470) · [本仓 429 验证](../../src/proxy/forwarder/grok_r6_tests.rs#L520) | 将基础设施短暂故障与账号额度的作用域分开验证。team/model 窗口要取得同账号 A 限流、B 成功的对照，Build 和 Web 的观察分别留存。[参考作用域](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_team_rate_limit.go#L58) |
| Kiro（`kiro_oauth`） | kiro.rs 保留 ToolSearch 的结构化引用，区分当前轮和历史轮，还能成对映射非兼容工具 ID。本仓按 CLI/IDE origin 生成请求，EventStream/CRC、推理、工具、缓存用量已有处理。工具结果数组在请求构造时被压成文本。[参考引用转换](https://github.com/ZyphrZero/kiro.rs/blob/9e7718383f0c2c5c2cc4649d885f20873dcaa8a2/src/anthropic/converter.rs#L1476) · [参考 ID 映射](https://github.com/ZyphrZero/kiro.rs/blob/9e7718383f0c2c5c2cc4649d885f20873dcaa8a2/src/anthropic/converter.rs#L1922) · [本仓请求](../../src/proxy/kiro.rs#L1736) · [本仓响应](../../src/proxy/kiro/response.rs) | 优先消除静默丢失。ID 长度/字符边界另做请求与结果成对回放，确认实际端点的要求后再改 ID 映射。 |
| Amazon Q（`amazon_q_oauth`） | 与 Kiro 共用部分消息构造和事件解码。Q 有自己的 `ListAvailableModels`、usage、CLI origin 和区域清单。kiro.rs 的 tokenUsage 是一次调用的快照，可供解码对照。[参考 metadata](https://github.com/ZyphrZero/kiro.rs/blob/9e7718383f0c2c5c2cc4649d885f20873dcaa8a2/src/kiro/model/events/metadata.rs) · [Q 合同](../../src/domain/providers/amazon_q.rs) · [本仓发现](../../src/clients/oauth/amazon_q_runtime.rs#L540) | Q 另验 ToolSearch 是否接受相同结构。对缺证据的形状在发送前返回明确错误。保留区域隔离、权威空目录和分页总时限的对照。 |
| Qoder（`qoder_cosy`） | qoder2api-hub 分别把 length 和 content_filter 投影成 Responses 的不完整原因。本仓已有 Global OAuth、Global PAT、CN OAuth 三种通道，目录约束、用量逐字段合并、成功终态后发布续接及取消不发布均已有实现。[参考映射](https://github.com/shuishuipingan/qoder2api-hub/blob/2b0981c99166d681cdc8c9b38629c8c1b7306634/qoder_proxy.py#L10886) · [参考 Messages 拒答](https://github.com/shuishuipingan/qoder2api-hub/blob/2b0981c99166d681cdc8c9b38629c8c1b7306634/qoder_anthropic_web.py#L444) · [本仓 COSY 解码](../../src/proxy/qoder.rs#L550) · [本仓取消回归](../../src/proxy/forwarder/qoder_http_tests.rs#L1884) · [终态后立即续接](../../src/proxy/forwarder/qoder_http_tests.rs#L1960) | 保留三种凭据独立的拒答、长度截断、取消、并发领取续接与稀疏用量对照。额度控制面补上禁用组织包、附加包的可支配余额判定（10），并在 Share 准入处验证。 |
| CodeBuddy（`codebuddy_oauth`）、WorkBuddy（`workbuddy_oauth`） | Hub 分桌面、CLI 和 VSCode 出站身份。cli2api 的推理以 CLI 通道为主，目录含模型级 reasoning。codebuddy2openai 提供国内 Chat 最小对照。workbuddy-switch 的用量扫描处理截断的 total 和边界重复。本仓已区分产品和站点，按账号保存刷新状态，用量历史扫描也处理截断。[参考身份](https://github.com/niyouqianma/workbuddy2api-hub/blob/b14108926feb5bf8b00755692d59944a38faff37/wb_identity.py#L472) · [CLI 目录](https://github.com/caigee-cmd/cli2api/blob/845a4953814d497f13825255e2d8b52c4a84e98d/internal/providers/workbuddy/catalog.go#L16) · [最小 Chat](https://github.com/HanHan666666/codebuddy2openai/blob/8804ad6a774be236c32647a08980866557d9b3dd/converter.py#L357) · [官方用量扫描](https://github.com/changexbc/workbuddy-switch/blob/22b318c1f44b335c2222e444abcc2d0f74e160f7/crates/wb-switch-core/src/modules/official_usage.rs#L403) · [本仓控制面](../../src/clients/oauth/codebuddy.rs#L1329) | 现有工作区已通过两种产品 × 两站的终态和稀疏用量样本（2、3）。将这些发包、日志和错误投影断言固化。相同 UID、共享模型名及同一份模拟回包均不能推定两种产品权益互通。 |
| Trae 国内 SOLO（`trae_solo`）、国内 raw（`trae_raw_chat`）、国际 raw（`trae_raw_chat_intl`） | trae2api-hub 将两站 raw_chat 与国内 SOLO 的 llm_utils_chat 分开。本仓 SOLO 验证结构化工具，raw 的工具模拟须显式开启。国内动态目录、国际显式模型各有准入规则。[参考 SOLO](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_proxy.py#L6325) · [参考 raw](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/trae_client.py#L669) · [本仓 raw](../../src/proxy/trae/raw.rs#L28) · [本仓目录](../../src/proxy/trae_runtime.rs#L419) | raw 图片、SOLO 拒绝图片、目录撤权与国际显式模型作为三路对照。评估 SOLO 图片要用同一 `function`、账号和模型验证图片理解。参考仓本地图片桩仅能验证编解码。[参考图片测试](https://github.com/shuishuipingan/trae2api-hub/blob/f7b75787680c7aded6b277aee05ddfc7fbac4ba8/test_issue_solo_images.py) · [本仓四桥接图片测试](../../src/api/providers/trae_enhancement_tests.rs#L435) |
| Ollama Cloud（`ollama_cloud`） | 官方 daemon 的 `/v1/responses` 注册在自己的中间件和 ChatHandler 上。9router 的 Ollama 转换输入是本地 NDJSON。本仓两种入口以 Provider 持有的 Cloud key 走 Chat 桥，要求 finish_reason 后才接受 DONE，另有稀疏 usage 与并行工具回归。[官方路由](https://github.com/ollama/ollama/blob/b68b112bd8868d6278250d7d4bdfafa5cbf035c8/server/routes.go#L1925) · [NDJSON 转换](https://github.com/decolua/9router/blob/eb712ca821f0ba6bc41043fbd14494c5af5daba5/open-sse/translator/response/ollama-to-openai.js#L20) · [本仓终态](../../src/proxy/openai_chat_compat.rs#L12) · [本仓 Cloud 回归](../../src/proxy/forwarder/ollama_r5_tests.rs) | 如引入 Cloud 原生 Responses，固定直连 Cloud origin、key 和模型，验工具的第二轮、长度终态及实际用量。可复用现有 Ollama 终态约束完善 Buddy。 |
| GitHub Copilot（`github_copilot`） | CLIProxyAPI 以绑定账号的目录选择 Messages、Chat 或 Responses，Decisions 单独确认。magpie 用模型的 `billing.restricted_to` 和权益 SKU 解释可用性。本仓已按短期凭据、GitHub 域名、origin 和模型能力限制发包，目录描述符缺套餐限制。[参考端点](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/auth/copilot/catalog.go#L292) · [套餐样本](https://github.com/yetone/magpie/blob/156725f8a20d3e22ba1d36a4f2cb5e932c26d965/internal/provider/copilot_plan_models_test.go#L8) · [本仓目录](../../src/clients/oauth/copilot_models.rs#L314) · [发送前校验](../../src/state.rs#L17557) | 优先处理当前支持端点的模型准入。Decisions 另作为非流式操作研究，先确定产品是否有调用方、账号是否明确声明，以及请求/结果的独立契约。 |
| Kimi Code（`kimi_code`） | 桌面参考项目按地区配对授权域名与推理域名。本仓设备授权固定在 `auth.kimi.com`，生成、发现、用量固定在 `api.kimi.com`。Claude 用 Messages，Codex 经 Chat 投影。K3 稀疏根 usage、显式零与未知已有测试。参考位置为桌面仓 `9efcac594` 的 `src-tauri/src/services/kimi_oauth/mod.rs:31`。[桌面仓来源](../../SOURCE_PROVENANCE.json) · [本仓域名](../../src/domain/kimi_cli.rs#L11) · [本仓推理](../../src/proxy/kimi.rs#L246) | 国际 `.ai` 与原生 Responses 各需要同账号的授权、刷新、发现、生成资料。分别核对 K3 与其他模型。静态 Kimi Coding Plan 的 key 另见下表。[K3 用量对照](../../src/proxy/forwarder/kimi_r7_tests.rs#L467) |
| DeepSeek 网页账号（`deepseek_account`）、DeepSeek API Key（`deepseek_api`） | OmniRoute Web 按推理和正文路径解码，识别 FINISHED 后的尾部。本仓 Web 支持凭据导入，缓存按账号、凭据代次与会话隔离，PoW 有取消处理。静态 key 有独立 Messages/Chat 路径。[参考 Web 流](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/deepseek-web.ts#L218) · [本仓 Web 会话](../../src/proxy/deepseek_runtime.rs#L28) · [本仓 Web 协议](deepseek-web.md) | 缓存会话失效与 401 分开计创建次数、生成次数和可见输出。复用/重建已有回归。OmniRoute 已为部分静态 key 配置 Responses URL。评估本仓直连要拿到同账号模型的一次完整工具续轮、失败终态和可核对用量。[会话失效与 401 对照](../../src/proxy/forwarder.rs#L46615) · [参考静态配置](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/deepseek/index.ts) · [既有研究证据](../../assets/contract/r7-conditional-research.json) |
| AWS Bedrock（`aws_bedrock`）、NVIDIA（`nvidia`）、OpenRouter（`openrouter`） | Bedrock 按 AK/SK SigV4 或 bearer 进入 Converse，基于 messageStop 解码。NVIDIA 使用兼容 Chat。OpenRouter 的 Claude/Codex Profile 分别使用 Messages/Responses。参考仓的 OpenRouter 默认 Chat 配置不能代表本仓所有 Profile。[参考 Bedrock](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/bedrock.ts#L584) · [NVIDIA](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/nvidia/index.ts#L3) · [OpenRouter](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/openrouter/index.ts#L5) · [本仓 Bedrock](../../src/proxy/bedrock.rs#L128) · [本仓 Registry](../../assets/contract/provider-registry.json) | Bedrock 双凭据保留 CRC、签名 thinking、guardrail、stop_sequence 和碎片工具验收。NVIDIA/OpenRouter 的未知模型或模型级拒绝按该模型记录。 |
| OpenCode Zen（`opencode_zen`） | 目录推荐 zen-gate。其免费模型筛选及多协议结束帧可供对照。本仓无需订阅凭据，按目录和模型选实际协议，有界聚合并等待干净 EOF。[参考免费目录](https://github.com/LAGcomcom/zen-gate/blob/58fa1b7bd98662696ff92777c3c7e4957058b111/internal/lane/catalog.go#L48) · [参考 Messages](https://github.com/LAGcomcom/zen-gate/blob/58fa1b7bd98662696ff92777c3c7e4957058b111/internal/gateway/anthropic.go#L303) · [本仓路由](../../src/proxy/opencode_zen/catalog.rs#L490) · [本仓流](../../src/proxy/opencode_zen/stream.rs) | 保留目录撤下、取消、暂停、截断及有界续接的本地验收。其他免费来源、付费 API Key、跨账号切换不能当作本仓 Zen 通道的能力。 |
| 隐藏 Web 和兼容 Profile | Grok Web、Perplexity Web 各有 Claude/Codex 两个隐藏可创建 Profile。Web SSE 中可出现替换旧文本的快照。本仓先读完有界响应再生成客户端输出。另有旧 Google OAuth、历史 Gemini 与三种 `legacy_compat` Profile。[参考 Perplexity 补丁](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/executors/perplexity-web/protocol.ts#L449) · [本仓 Web 聚合](../../src/proxy/web_session.rs#L434) · [Web 合同](../../assets/contract/web-session-registry.json) | Web 流优化先测首段延迟、保留字节、取消，再用替换/撤回样本证明哪些文本可以提前输出。旧数据的读取、删除与新建/转发分别按 Registry 测试。 |

### 账号刷新与额度

- **Claude 与 Codex OAuth。** CLIProxyAPI 在 Claude token 轮换后保留已知的账号与组织身份，在 Codex 用文件锁避免重复使用已被轮换的 token。本仓提交原生刷新结果时比对账号身份代次与 token 刷新代次。回归时分别计数换票请求与生成请求，检测两个并发请求只使用最终有效身份，以及已交付内容的请求不会因随后发生刷新而重新生成。[Claude 刷新](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/claude_executor_auth.go#L149) · [Codex 并发轮换回归](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/codex_executor_auth_test.go#L1211) · [本仓旧结果丢弃](../../src/state.rs#L12493)
- **Codex 的 429、重置券与 Share 周期。** CLIProxyAPI 分别测试账号和模型的额度错误。本仓 Share 周期提取器在 `rate_limit` 内寻找唯一的 604800 秒窗口，限流时点、重置券操作及 Share 周期分别有各自的证据来源。以后调整错误投影或套餐展示时，验同账号短窗口单独耗尽、七天窗口移动、旧快照晚到及重置券操作重复送达。同一张券的重复回执只应作用一次，最终检查周期边界和该周期的已用额。[参考额度范围](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/internal/runtime/executor/codex_executor_retry_test.go#L14) · [本仓周窗口](../../src/domain/sharing/quota_cycle_source.rs#L599) · [重置券处理](../../src/state/account_reset.rs#L873)
- **Qoder 与 Buddy 的站点身份。** Qoder Global PAT 通过独立端点换取 job token，设备登录另有刷新与身份回执。CodeBuddy/WorkBuddy 的产品、站点、套餐和官方请求用量各有来源。验证用两站相同 UID、并发刷新和旧响应晚到，将凭据提交、目录刷新、生成和账本分别计数。这样可检出错用另一种登录来源或把不完整用量扫描写成完整结果。[Qoder 交换](../../src/clients/oauth/qoder.rs#L636) · [Qoder 刷新回执](../../src/clients/oauth/qoder.rs#L984) · [Buddy 资源扫描](../../src/clients/oauth/codebuddy.rs#L1127) · [参考逐请求记录](https://github.com/changexbc/workbuddy-switch/blob/22b318c1f44b335c2222e444abcc2d0f74e160f7/crates/wb-switch-core/src/modules/official_usage.rs#L403)

### 静态 Coding Plan

每种产品或区域各有 Claude、Codex 两个 Profile，共 20 个。Claude 全部走 Messages。下表的额度来源和 Codex 实际上游来自相应 Profile 的 manifest。用同一模型 ID 在两个地区进行测试仍需两份凭据。[套餐与逐 Profile 来源](../../assets/contract/coding-plan-registry-manifest.json) · [本仓固定 URL 校验](../../src/domain/providers/coding_plan.rs#L230)

| 产品或地区 | Codex 上游 | 参考差异及验收 |
| --- | --- | --- |
| Kimi Coding API Key | Chat | Provider 持有套餐 key，额度适配器为 `kimi`。分别验 Messages/Chat、缓存计量及额度快照过期。[参考静态配置](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/kimi/coding-apikey/index.ts) |
| 智谱 GLM 国内、国际 | Chat | 固定 `open.bigmodel.cn` / `api.z.ai`，各用 `zhipu` 额度适配器，分别验区域 origin、模型和缓存周期。[参考 Z.ai](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/zai/index.ts) |
| 百炼 Coding Plan 国内、新加坡 | Chat | 国内和国际固定不同 DashScope 域名，额度适配器为 `unavailable`。按各区域测 Messages/Chat。只有取得同套餐官方用量接口才能显示余额。[参考套餐](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/bailian-coding-plan/index.ts) |
| MiniMax 国内、国际 | Responses | `minimax` 适配器按域名取用量，参考仓按模型处理不同窗口。对账要包含到期时刻、重叠窗口与空返回，尤其区分无观测和用量零。[参考 remains](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/services/usage/minimax.ts#L19) |
| 火山引擎北京 | Responses | `volcengine` 额度在固定控制面读取，生成 key 和额外计量凭据各按用途校验。用缺少计量凭据、正常推理的组合检验两者独立。[本仓控制面约束](../../src/domain/providers/coding_plan.rs#L381) · [参考火山配置](https://github.com/diegosouzapw/OmniRoute/blob/443d66996d69d7ecf887fd61158404a3cca1b192/open-sse/config/providers/registry/volcengine/index.ts) |
| 小米 MiMo 中国、新加坡 | Responses | 两个区域均为 `unavailable` 额度。9router 的 OpenAI 出站选 Chat，而本仓选 Responses。每站用固定 key 实测工具 ID、工具参数时序与终态，再决定是否调整协议。[参考路由](https://github.com/decolua/9router/blob/eb712ca821f0ba6bc41043fbd14494c5af5daba5/open-sse/executors/xiaomi-tokenplan.js#L12) |

## 原实施顺序与验收条件

| 批次 | 改动与依赖 | 交付条件 |
| --- | --- | --- |
| 一 · 已交付正文与计量 | 优先修 IDE / Agy 的过早收尾（5）和非流原生 usage 聚合（11），再在同一套候选语义上识别分段（9）。保留已经具备的唯一补签（1）。Buddy 的终态和用量（2、3）可以独立补上常规转发回归。 | 四种 Gemini 入站分别通过分块正反例。候选 1、usage 和引用均可迟于候选 0 的 STOP。同一候选的迟到正文只产生一次错误。两种账号、两种输出模式均能对上 11 / 3 / 7。长回复分段不再伪装成 Claude 停止序列。 |
| 二 · 固定账号的可用性与请求内容 | Grok 按错误来源写冷却（6），Qoder 按可消费额度桶更新账号状态（10）。两者分别测试 Share 准入。Kiro 的 ToolSearch 引用（4）可独立修正，Amazon Q 单验端点。 | 502 / 503 后的新请求能抵达原 Grok 账号，上游 429 的限流窗口生效。Qoder 禁用包保留展示、从可用额剔除且不会误清有效期限。Kiro 正例检查发送的工具引用及顺序，拒绝用例的上游生成数为 0。 |
| 三 · 准入和诊断 | Copilot 目录与发包前共用同账号套餐判断（7）。Codex 在已交付生命周期事件中取回 id / model（8）。 | 已知套餐不匹配时发现和生成一致拒绝。未知权益保留已有路径。中途断流的失败和已发响应可按 id 关联，重试前丢弃的事件不污染下一次尝试。 |
| 四 · 需要真实上游证据的能力 | 第 9 项的自动续段在确认相应通道后独立启用。Kimi 国际区、Ollama Cloud 原生 Responses、Trae SOLO 图片及其他条件项见下表。 | 每项给出对应账号、区域、模型、客户端入口、实际操作及恢复对照。达到该操作的条件后再调整 Profile 能力或成熟度。 |

实施时将每节的输入加入仓库夹具，分别断言上游生成次数、客户端实际输出、请求日志和 Share 计量。账号写入复用 `state.rs` 域方法，以绑定代次拒绝迟到的更新。第一批可分别交付候选读取、累计用量和分段判定。对已交付正文的同一请求，仅在实施经验证的显式续段时追加上游生成。每批更新协议证据并核对产品覆盖要求。[协议证据](protocol-evidence.md) · [产品覆盖](coverage.md) · [账号写入约定](../../AGENTS.md)

### 需补证的能力

| 能力 | 能改变实施决定的最小证据 |
| --- | --- |
| Antigravity IDE、Agy 自动续段 | 在对应通道用同一账号、模型和候选取得真实 `CONTINUATION`，以收到的检查点请求下一段。核对两次生成、一次交付每段正文、逐段用量和取消后的行为。两个通道分别验收。[两通道分段回环](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder/antigravity_r5_tests.rs#L446) |
| Amazon Q 原生工具引用 | 在该产品和区域的绑定账号上完成 ToolSearch 和实际被引用工具的下一轮调用，核对时序、工具名和配对 ID。当前 Kiro 的原生请求样本与 Amazon Q 的本地拒绝均可对照。[两产品的请求与生成计数](../../src/proxy/forwarder/kiro_feature_tests.rs#L441) |
| Copilot Decisions | 绑定账号目录明确声明 `/v1/decisions`，真实非流请求及结果可与现有客户端的需求对应。只有 Decisions 的模型继续从普通聊天目录中排除。[参考非流处理](https://github.com/router-for-me/CLIProxyAPI/blob/52532d8f3d082d21360a192c6d76c8783847de97/sdk/api/handlers/openai/openai_decisions_handlers.go) · [现有端点枚举](../../src/domain/accounts/copilot.rs#L6) |
| Antigravity Compact、Codex phase | 前者需要目标通道的请求/结果和续轮可用证据。后者要用同模型、同一段 Claude 工具历史，验证相位恢复前后的实际效果。两者分别决策。[本仓 Compact 门控](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/antigravity_compaction.rs) · [本仓 phase 观测](../../src/proxy/responses_phase.rs) |
| Grok Build 语义超时、team/model 429 | 对同一通道分别注入纯心跳、持续正文、下游慢读，记录首段与空闲时点。缩小额度作用域要有同账号、同窗口、不同模型的拒绝与成功对照。[参考 Build 时钟](https://github.com/chenyme/grok2api/blob/8535932b0783db2033657f36e2e1a84196c4e151/backend/internal/infra/provider/cli/semantic_streamidle.go#L39) · [参考 team/model](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_team_rate_limit.go#L58) |
| Kimi 国际区及原生 Responses、Ollama Cloud 原生 Responses、Trae SOLO 图片 | 分别取得同一产品/地区/账号/模型的发现及实际操作结果。工具含第二轮，图片含依赖图片内容才能答对的样本。每项单独决定是否开放。[本仓条件研究](../../assets/contract/r7-conditional-research.json) · [Trae 合同](../../assets/contract/r6-trae.json) |
| Buddy 跨周期 credits、付费套餐 quota 和实验标签 | WorkBuddy-Daily 用 `CapacityType` 及对应的周期/到期字段区分月包和逐笔到期资源，本仓已解析精确余额。用同站点且跨重置边界的套餐、资源包和官方逐请求记录对账，分别验证余额、到期和本次扣减。其他套餐按各自额度来源验证。评估实验标签时逐 Profile、逐操作附真实回执、负例和错误恢复结果。[WorkBuddy 到期判定](https://github.com/L0NE-6/WorkBuddy-Daily/blob/71bc8fe42a02c00e94b069c9da518f9c13422bf4/credits_report.py#L247) · [本仓余额](../../src/clients/oauth/quota.rs#L923) · [操作证据](../../assets/contract/provider-conformance-evidence.json) |

## 复核方法与证据边界

以下路径相对于 `/data/projects/proxy`。有供应商导航的目录按其 `AGENTS.md` 选择首选项目。Gemini、Kimi、Copilot 等没有同名专项目录的类型按具体协议定位。链接使用本地读到的 Git 提交，指向同一子仓的符号链接只计一次。

| 目录 | 本轮读取的参考项目与提交 | 对照用途 |
| --- | --- | --- |
| `Antigravity/` | CLIProxyAPI `52532d8f3`、Antigravity-Manager `14883851` | 签名回放、候选和分段结束、Compact、SSE 聚合用量 |
| `Claude/`、`Codex/` | 同一 CLIProxyAPI、codex2api `bf615841` | Claude OAuth 的 beta、生成与计数，Codex 的 HTTP 流、响应身份和 WS 协商 |
| `Cursor/` | OmniRoute `443d66996d` | SDK Key 换票、h2 工具续接。另读其静态套餐、DeepSeek 与隐藏 Web 的实现 |
| `Grok/` | grok2api `8535932b`、sub2api `ab99d56e9` | Build 时钟、direct OAuth 错误、限流维度与作用范围 |
| `Kiro/` | kiro.rs `9e77183` | ToolSearch、工具名称/结果转换与 EventStream |
| `Qoder/` | qoder2api-hub `2b0981c`、cli2api `845a4953` | 首选 Hub 核对 COSY 到 Messages / Responses 的拒答和截断。额外交叉核对 cli2api 的禁用资源包与账户可用余额 |
| `CodeBuddy/` | workbuddy2api-hub `b141089`、cli2api `845a4953`、workbuddy-switch `22b318c`、codebuddy2openai `8804ad6`、WorkBuddy-Daily `71bc8fe4` | 分别用于出站身份与聚合、CLI 数据面、登录与官方用量、国内 Chat、到期额度。指南另列的 workbuddy-cliproxy 在本地供应商目录缺失 |
| `Trae/` | trae2api-hub `f7b7578` | 国内 SOLO、两站 raw_chat、图片和工具 |
| `Ollama/` | 官方 ollama `b68b112b` | daemon 的 Responses 路由及 Chat 处理器 |
| `OpenCode/` | zen-gate `58fa1b7`、opencode `cd0d037d68` | Zen 免费目录与多协议终态，Gemini 候选、安全反馈及续段检查点 |
| `magpie/`、`9router/`、桌面参考仓 | magpie `156725f8a`、9router `eb712ca8`、桌面参考仓 `9efcac594`。[桌面仓来源](../../SOURCE_PROVENANCE.json) | Copilot 套餐与 SKU、Ollama NDJSON 和小米套餐、Kimi 地区及域名 |

共 20 个去重的本地参考仓，含额度工具 WorkBuddy-Daily。基线与当前工作区分别使用本地夹具和隔离副本核对。真实账号中这些边缘帧的出现频率、生产端套餐开放范围及实际扣费仍待实测。

### 基线提交的离线验证

| 验证项目 | 结果及覆盖内容 |
| --- | --- |
| 产品与 UI 两项审计 | 覆盖清单和 UI 矩阵均通过。两套审计分别核对产品声明、UI 注册及账号中心。 |
| 已有 Rust 定向回归 | 55 项全部通过。包括 Antigravity 终态提前续轮与晚到 grounding、Claude beta/计数、Codex WS 握手、Cursor h2 取消、Grok 多维 429、两种 Buddy、Copilot 目录限制、Qoder 续接、Trae、Kiro/Amazon Q、Ollama、Kimi 及静态凭据等。首次用默认测试线程栈运行，在 Trae 图片用例栈溢出。以 64 MiB 测试线程栈重跑同一组通过。 |
| 隔离副本中的定向诊断 | 9 个临时用例、71 组输入。Buddy 48 组，Antigravity 6 组（4 组两轮 HTTP、2 组收集器对照），公开 Gemini 4 组，Grok 4 组两次独立请求，Kiro 4 组请求构造，Copilot 3 组，Codex 2 组。这 71 组记录修复前行为，已有回归的 55 项单独统计。 |

复查时可从仓库根目录运行下列命令。两条审计可直接重跑。后两个 Rust 用例是 55 项里的代表性现有回归，其中 Grok 用带明确限额响应头的模拟上游作对照，Buddy 覆盖合法终态下混合 SSE 行尾。Antigravity 的终态提前续轮回归已随推理退役删除。基线八项异常的输入和待断言字段列在第 1 至 8 项，实施时应把这些样本写入相应的测试模块。[Grok 回归](../../src/proxy/forwarder/grok_r6_tests.rs#L398) · [Buddy 回归](../../src/proxy/forwarder/codebuddy_http_tests.rs#L1591) · [退役前 Antigravity 回归](https://github.com/Xiechengqi/tokenswitch-client/blob/8aef7c25e69cceeb803778f6bf34ab8098a3c63e/src/proxy/forwarder.rs#L42847)

```bash
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
export RUST_MIN_STACK=67108864
cargo test --locked --offline --lib grok_direct_429_cools_the_bound_account_until_its_exhausted_windows_recover
cargo test --locked --offline --lib codebuddy_mixed_sse_line_endings_reach_all_surfaces_without_losing_usage
```

### 实施前工作区的复测

| 样本 | 结果 |
| --- | --- |
| 两项静态审计 | 产品覆盖和 UI 矩阵均通过。29 个 Server ProviderType，23 个账号类型，17 个账号中心条目。 |
| 正在改动的三组模块 | 工作区的 12 项定向 Rust 回归通过 11 项。`gemini_finished_candidate_rejects_late_content_on_four_ingresses` 在 IDE 入站断言缺少 Google RPC 错误。隔离副本逐入口继续验证了 Agy 的相同表现。 |
| 其余既有行为 | 16 项定向回归通过，涵盖 Claude advisor 计数、Codex WS 协商、Cursor h2 取消、Grok 429、Qoder 续轮终态、Trae 模型撤权、Ollama 工具及长度终态、Copilot 发包限制、Kiro CRC、Amazon Q 空目录、Kimi 推理强度、DeepSeek 401、Bedrock CRC、Zen 终态、隐藏 Web 和静态 Profile 路由。 |
| 隔离副本的新增核对 | 共 113 组不同输入。Buddy 缺业务终态及分帧用量 48 组。Antigravity 分段及 STOP / 长度对照 32 组。Antigravity 原生稀疏 usage 8 组。四种 Gemini 入站分块尾帧 20 组。Qoder 正式额度解析器 5 组。前 108 组每组观察到 1 次上游生成。分段样本重复读取停止字段只计一次。 |

上述诊断在临时副本中运行，只增加测试桩。复查 Gemini 入口终态和已通过的候选对照，可运行下列命令。当前四入口回归只循环 Google Key 与 Custom 两个入口，Antigravity 签名回归已随推理退役删除。第 9 至 11 项给出了复建临时样本所需的字段及断言。离线结果反映这些输入下的实现行为，线上出现频率、账号权限与实际扣费仍需对应操作的真实记录。

```bash
RUST_MIN_STACK=67108864 cargo test --locked --offline --lib gemini_finished_candidate_rejects_late_content_on_four_ingresses
RUST_MIN_STACK=67108864 cargo test --locked --offline --lib only_metadata_or_another_candidate_can_follow_a_gemini_finish
```
