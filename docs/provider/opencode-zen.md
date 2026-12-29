# OpenCode Zen 免 Key 反代

**当前使用条件（2026-12-20）**　[OpenCode 官方文档](https://opencode.ai/docs/console/models/#endpoints)要求在 OpenCode 客户端中使用免费聊天模型。这个驱动只接入免费通道。模型目录可读、curl 探测成功或历史 CLI 验收通过，都无法保证当前 Codex CLI 或 Claude Code 获得访问权限。使用这些客户端时，应选择允许相应用途的上游。收到 `free_lane_gate` 后请停止自动测试。

状态：单条公开免费车道；2026-11-18 已在 MY/HK/US 三节点的隔离 Server 上验证 HY4、DeepSeek 两种免费模型的 Claude/Codex 流式与非流式推理，以及 HY4 的三入口工具往返。Codex 客户端封装修复另在 US 隔离 Server 的签名 Share 路径上验证：完整 Codex 0.169 字段形状配合合成内容，两款模型流/非流 4/4 成功，HY4 工具往返 1/1 成功；这不是实际 CLI 会话或生产部署验收。验收仅覆盖这些操作；真实公网 Router 端到端链路、其他模型与可选能力仍为 `live_pending`。

不使用 OpenCode Go、付费 Zen API Key、账号池或出口轮换；不注册第四个 App。Claude/Codex 的 Profile 使用 `special.opencode_zen`，无用户凭据，固定 `https://opencode.ai`，配置不可覆盖端点。Gemini Surface 不开放。

## 管理端专项检测与有效期

常规模型检测仍只发起一次生成。管理卡片还提供两种按需检测。定时任务、批量检查和 Router 探测均不会自动调用它们。它们复用已保存的绑定、出站限制和正式转发路径，消耗公开通道用量。检测失败会保留上游等待时间，专项结果不写入常规模型健康快照。

| 操作 | 发送内容 | 通过条件 |
| --- | --- | --- |
| 工具往返 | 最多两轮，每轮上限 512 token | 首轮恰好调用一次合成工具并返回本次随机参数。Server 只回填本地生成的独立随机值，第二轮必须在相同协议下准确复述该值。不会执行模型指定的程序。 |
| PNG 输入 | 一轮、两张本地随机色卡，上限 512 token | 目录明确声明 PNG，模型正确识别工具结果与普通消息中的全部色块，真实模型、终态和当前绑定均通过核验。 |

系统生成的文本探测默认使用 256 token，专项探测默认使用 512 token。执行时按当前模型输出上限取较小值。文本少于 8、工具或图片少于 64 token 时，返回 `zenProbeBudget`，本次无法判定健康，不发送生成请求。用户传入的输出限制仍按原语义校验。

PNG 成功记录按基础模型、上游端点及当前协议版本在本机内存中保留 10 分钟。同一进程共享公开通道，记录在进程重启、目录刷新失败、模型下架或端点变更时失效。过期目录无法开启图片。检测例外仅适用于本次任务内两张合成色卡的摘要，不能通过 HTTP 请求头或自定义配置指定。用户图片不会进入检测记录。

验证通过后才发布图片能力。仅接受内嵌 PNG，每次最多 4 张，每张不超过 1 MiB，每边不超过 4096 像素，单张最多 8,388,608 像素。图片细节参数仅接受缺省或 `auto`。Messages 使用 base64，Chat 和 Responses 使用 data URI。保留工具调用 ID，跨协议转换前后校验图片摘要和顺序。拒绝远程地址、文件 ID、其他媒体和无法无损表达的图片控制。图片请求不续写。通过队列后和正式发送前，Server 都会复核目录、端点与 PNG 检测有效期。

管理目录分开显示目录声明、出站协议、本机最近 10 分钟成功的操作、冷却范围和到期时间。按模型、端点、操作和来源保留至多 512 组摘要，各组最多 31 个首语义耗时样本，展示数量和中位数。普通工具调用和两轮往返分别记录。阶段数据包括运行时准备、排队、等待响应头、从请求开始到首次可交付输出和结束的耗时。缺失项保持未知。可交付表示代理已准备好内容，无法证明客户端已读取。记录不含对话、参数、用户 ID 和请求 ID。

Share 的签名个人记录默认沿用 v1。仅在请求明确携带 `Accept: application/vnd.tokenswitch.zen-observations.v2+json` 时，返回 v2 的 `diagnostics`，包含可选的上游协议、阶段耗时及固定原因。保留原有用户隔离、10 分钟窗口与禁止缓存策略。读取不会触发新的生成。

## 线格式与协议转换

目录明确声明 `tools=false` 时，纯文本不添加默认工具、选择器或并行参数。需要工具的声明和历史在发送前失败。未知声明沿用既有兼容规则。最终编码前复核模型、上游端点、工具和输出上限。

- 现代目录的已知协议仅映射到固定路径：Chat `/inference/openai/v1/chat/completions`、Responses `/inference/openai/v1/responses`、Messages `/inference/anthropic/v1/messages`。旧目录继续使用 `/inference/v1/*` 与既有 Muse Spark/union-alpha 协议映射。未知协议、不同 origin 或未受审路径不可选；绝不直接跟随目录 URL。
- `Bearer public`；请求规范 `opencode-1.19.5-bun-1.4.4-v1` 使用成功捕获的 CLI 1.19.5 UA、CLI/session/affinity 头，不发未经需要证明的 `x-opencode-request`。冻结的本地系统提示及环境标签提供兼容前缀，后续明确交由调用方提供实际身份、指令与工具；调用方 system/history/tool schema 保留。前缀不包含捕获时的临时目录、内置 skill 或用户对话，会占用部分输入上下文；实际计量以上游 usage 为准。
- Session 是可解码时间戳前缀加随机尾部，6 天重铸。缓存键包含 Provider、Share、用户和下游会话；缺少会话时每次请求独立，不把全部用户折叠到 Provider ID。4096 条、哈希键、单条最旧铸造记录淘汰，不接受下游直接指定上游 session。
- 官方 `read`、`shell` 原文指纹；冲突工具改名并恢复，Chat 名称增量支持别名分片。缓存提示不注入上游，工具 schema 中的同名属性不删除。 Zen 专用工具适配对受影响的 `spawn_agent` / `wait_agent` 函数名（包括已转换的 namespace 与冲突后缀）使用稳定、可逆且避免碰撞的出站别名，不依赖另一工具是否同时存在。声明、强制选择和已完成调用历史使用同一映射；返回时恢复原名与 Responses 工具身份。工具描述、schema、调用 ID、参数和结果正文保持，历史工具不因改名获得当前声明权限。原生 Responses 的 namespace 容器、选择器和历史仍按其原有身份处理。
- Chat JSON 关闭 HTML 转义并保持 CLI 顶层字段顺序；缺省输出上限取 32000 与当前模型声明上限的较小值；显式超出声明的上限会在发送前拒绝。`tool_choice:none` 在出站前拒绝。

入口协议与模型的上游协议独立。使用 Server 自有 transforms 与 stateful stream bridge，覆盖 Messages/Chat/Responses 三入口 × 三上游协议 × 流/非流的 18 个基础组合。请求转换保留 system/instructions、工具调用 ID、工具结果与历史，响应转换遵循入口格式，Chat 的 created 使用统一兼容边界。

本 Driver 不实现 Responses 持久化资源；`store:true` 返回 400。有效的 `previous_response_id` 返回 409 `previous_response_not_found`，调用方须去掉该 ID 并提供完整历史。目录发布受审的文本和工具能力，图片遵循上面的独立检测规则。

Codex CLI 的 Responses 客户端封装与生成控制分别处理。`client_metadata` 只接受字符串值对象或 null，作为会话和窗口记账信息在出站前移除。`reasoning.summary=auto` 与 `text.verbosity=medium` 兼容上游默认行为。`include=["reasoning.encrypted_content"]` 是可选输出投影，仅在原生 Responses 保留。原生 Responses 在新鲜推理声明下保留 summary。显式推理摘要、JSON Schema 与 strict 工具按实际协议和模型能力校验。

本通道不提供托管 Web 搜索。Codex CLI 0.169.0 会默认附带顶层 `{"type":"web_search","external_web_access":false}`。仅当固定模型走 Chat、新鲜目录明确支持工具、选择方式为缺省或 `auto`、另有有效客户端工具、无搜索依赖时，Server 才会省略唯一一条这样的声明并记录 `cached_search_unavailable`。同名普通函数、命名空间、工具调用 ID 和结果保留。单独搜索、强制选择、额外选项、嵌套声明和搜索历史仍拒绝。

Codex CLI 0.177.4 在 `danger-full-access` 下可能默认发送 `{"type":"web_search","external_web_access":true}`。除上述固定 Chat 模型、工具和历史条件外，仅在流式 Responses 请求显式使用 `tool_choice="auto"` 和 `store=false`，且 Codex 普通回合元数据注明该权限模式、会话与线程及回合标识均匹配时，才省略这条可选声明并记录 `live_search_unavailable`。其他实时搜索仍拒绝。元数据仅用于识别请求格式，不能授予权限。相同权限模式下，显式开启实时搜索和默认设置可能生成完全相同的声明。此时模型仍无法使用托管搜索，需要搜索结果的任务应选择支持该能力的供应商。

Codex 的 `tool_search` 用于发现延迟加载的客户端工具。Zen 转换到 Chat 或 Messages 时，声明、`tool_search_call` 和 `tool_search_output` 都必须明确指定 `execution="client"`。服务端执行、缺失或无效的执行方在发送推理请求前返回 400。已完成的客户端搜索结果仍可加载函数，调用和结果按 ID 配对。

Zen 不提供 `image_generation`、`file_search`、`code_interpreter`、托管计算机操作或远程 MCP。声明或强制选择这些工具、携带无法回放的托管调用历史或引用时，Client 返回 400 并标明出错的参数。工具判断只读取协议字段。与托管工具同名的本地函数、函数参数、工具结果和普通文本保留。图片输入仍按模型的视觉能力独立校验。

卡片的 curl 检测仅检查模型连通性。推荐的 Codex 连接使用顶层 `web_search="disabled"`。自定义 Provider 的 `model_catalog_url` 指向同一个 Share 的 `/v1/models`，Codex 追加 `client_version` 后读取原生清单。有正档位时使用该 Share 的 `codexCli.models`，上下文和输出上限按当前模型的目录声明发布。元数据回退预警可以和后续请求成功或失败同时出现。

## Codex CLI 连接与 Responses Lite

Router Share 的「连接」弹窗提供新连接使用的 Codex CLI 命令。固定模式显示实际绑定模型，透传模式列出有效目录中可生成命令的免费模型，并注明其他模型的配置限制。用 Share API Key 设置 `TOKENSWITCH_API_KEY` 后即可运行启动或验证命令。

固定上游模型的 Responses 请求可以继续使用原有 Codex 模型别名、默认参数和会话。Server 校验客户端传入的档位类型、值与冲突。绑定后缀固定可用档位，其余请求优先使用模型声明的同名档位，或按 `minimal → low → medium → high → xhigh → max` 选最近的档位，等距取较低一档。HY4 把 `low` 和 `medium` 映射为 `high`。省略档位时采用绑定后缀或上游默认。显式 `none` 仅在原生 Messages 有新鲜的禁用能力声明时映射到 `thinking.type=disabled`。透传模式按目标模型的实际档位校验。

固定模式对 `low`、`medium`、`high` verbosity 使用上游默认，并独立校验 `text.format`。Codex 0.170.0 的 Responses Lite 可能携带 `reasoning.context` 和 `additional_tools`。Chat 在新鲜目录声明 `reasoning_content` 时，Server 验证明文推理出现在所需回合。`current_turn` 仅保留最近一轮的推理，`all_turns`、`auto` 或缺省允许回放完整明文历史。HY4 等缺少回放声明的 Chat 目标仅省略经过结构校验的明文推理项，并保留对话消息、工具调用标识和结果。作用域要求回放的密文、压缩历史和远端历史引用收到明确错误。依赖目录声明的适配在目录过期或刷新失败时返回可重试错误。

请求日志分别记录客户端请求的档位和实际发出的档位，Router 可显示 `low → high`。verbosity 回退与明文推理省略在调试日志中使用固定原因和计数。

当前审计过的 Codex 0.170.0 内置 `functions.exec` 声明可桥接到 Chat 目标。完整参数包含唯一的非空 `input` 字符串，源码和可选 pragma 由 CLI 在原有权限下处理。Server 在收到干净的 SSE 终态后交付完整工具调用，保留跨分片的普通工具名和 Code Mode 调用标识。遗失、冲突或无法验证的 Code Mode 参数和结果收到明确错误。

2026-11-20 使用实际 Codex CLI 0.170.0，在隔离的实际 Router Share 隧道、完整 Server 与固定 US IPv4 出口的真实 Zen 之间，通过 HY4 / DeepSeek 的 8 项 CLI 场景、10 次真实生成。原有 `gpt-6.2-sol` / `gpt-6.2-astra` 别名、默认档位和 verbosity 保持，覆盖 Code Mode 工具结果回传与会话恢复。另两组签名 Share API 的真实工具往返（4 次生成）验证了别名后的工具被正确选择、恢复为原始 namespace/函数身份，并接收模拟结果继续回答；没有启动实际子代理。该验收不代表已经更新生产服务。

Chat 向 Messages 或 Responses 转换时，跨增量的工具名和参数先完成有界组装与身份校验，确认干净终态后交付，避免工具名分片时提前出现占位名 `tool`。普通文本内容仍增量交付。

## Claude Code 连接与工具发现

在 Router Share 的「连接」弹窗展开 Claude Code 配置。Router 读取签名绑定上的 Zen 目录，固定模式显示绑定模型，透传模式可以选择当前可用模型。用 Share API Key 设置 `TOKENSWITCH_API_KEY`，再复制启动或 `claude -p` 验证命令。命令根据新鲜目录的模型声明选择可用推理档位，输出上限取声明值与 32,000 中较小的一个。已有 curl 继续用于测试模型连通性。

推荐连接命令设置 `CLAUDE_CODE_DISABLE_THINKING=1` 并显式选择 Zen 推理档位。使用原始 CLI 配置时，固定模型走 Chat 且新鲜目录明确支持推理，可将无预算的 `thinking.type=adaptive` 转为 `reasoning_effort`。保留合法显式档位，要求与模型后缀一致。未指定时使用绑定后缀或目录推荐档位。输出上限、预算和冲突仍严格校验。

Claude Code 2.1.329 默认使用 `display=updates`。该模式下，Server 记录 `native_updates_unavailable`，在 JSON 和 SSE 转换前移除 Chat 明文推理，不生成进度、签名或推理正文。Chat 拒绝 `display=omitted`、带签名、加密或涂黑的思考历史。上下文编辑只支持 `clear_thinking_20251015` 的 `keep:"all"`。只有新鲜目录声明 `reasoning_content` 时才能在 Chat 回放历史无签名文本思考。原生 Messages 的思考块沿用原有约束。

连接命令默认立即加载普通工具。需要 Claude 本地 `ToolSearch` 时可移除 `ENABLE_TOOL_SEARCH=false`。Server 验证搜索调用、`tool_reference` 与当前工具声明的配对，再转发已选工具及结果。搜索和工具执行由客户端完成。托管搜索与原生签名显示仍按各自的能力校验返回明确错误。

2026-11-19 使用 Claude Code 2.1.327，经隔离 Router Share 隧道和模拟 Zen 上游通过 8 项验收，覆盖 HY4 与 DeepSeek 的固定模型、透传、普通工具和延迟工具。另用固定 US 出口向真实 Zen 发起的两个模型请求均返回 HTTP 429 `free_usage_limit`，真实生成继续记为 `live_pending`。测试版本与细节见根目录 `docs/provider/protocol-evidence.md`。

## 专用出站传输

Zen 推理使用固定 Bun 1.4.4 的 `fetch`，不再通过共享 reqwest/rustls 推理。系统消息与传输是同机同模型差分确认的两个兼容条件；强制 TLS 1.3、换 UA 或回退旧端点均不能独立证明有效。目录请求仍使用共享 Rust HTTP client。

Server 在首个真实生成的计量之前准备运行时：从官方固定版本下载，分别验证 archive 与解压 binary 的 SHA-256，原子安装在 `<config-dir>/runtime/opencode-zen/bun-1.4.4/<platform>/bun`。Linux amd64 使用 baseline，覆盖 glibc/musl 与 arm64。同机具备两种动态加载器时，显式配置的 Bun 可使用任一对应本机架构的清单二进制，长度、执行权限和 SHA-256 均须匹配。运行时不会追随 latest，也不依赖安装 OpenCode CLI。离线部署可预置校验清单对应的 binary，并通过绝对路径 `TOKENSWITCH_ZEN_BUN_PATH` 指定；不匹配的 binary 会拒绝执行。下载失败或超时属于请求前检查失败，不产生已发送的生成计量。单个进程合并准备，后续请求复用已验证的 runtime。

每个上游请求使用独立子进程和有界 stdio 协议，不监听推理 HTTP 端口，不将请求写入磁盘。子进程环境只保留所需的信任库配置；出站只使用显式 `TOKENSWITCH_OUTBOUND_PROXY`，不继承环境中的其他代理或 OpenCode 凭据。上游地址与六条路径固定受审，不跟随重定向。Rust 校验 16KiB metadata，按 32KiB 增量读取，正常 EOF 还须子进程成功退出；失败不能伪装干净 EOF。取消任一阶段或丢弃未读响应都会杀掉子进程；stdout 背压、总 deadline、首语义/空闲超时与既有 Rust 解析和计量生命周期共用。

## 流式、终态与资源

首个上游语义事件和首次下游交付分别计时。转换后只有角色、协议开场、心跳、用量或被省略的推理，均不提交 HTTP 200。空开场最多暂存 256 帧，待交付缓冲最多 1 MiB，计入同一请求的内存预算。正文、可见推理或拒答增量可随开场按序发出。交付前失败返回相应 HTTP 状态，交付后只发送一次失败终态。纯推理空停、空答、断流和超时分别诊断。流式调用不自动续写。

原生 Responses 只转发已支持的事件与输出项。托管检索、图片生成、代码执行和远程 MCP 的进度不会发给客户端。从首次原生函数调用起暂存后续帧，核对索引、项目 ID、调用 ID、名称和参数增量，逐一比对已提供的参数完成帧、调用完成项及最终输出，直至干净 EOF。参数对象按 JSON 语义比较，允许空白与键序差异，拒绝重复键、身份或参数冲突。待验证数据仍受字节上限约束。

Chat 的单个 SSE 事件可以承载一条完整的 assistant 消息。此前不得已有业务输出，同一事件不能混用消息和增量。完整消息沿用 JSON 校验规则，SSE 仍须收到真实的 `[DONE]` 和干净的 EOF。单选增量允许空的可选角色和 null 索引，只有明确的结束帧才可省略增量对象。遇到冲突、非法角色或不支持的内容类型时，错误中的 `reason` 标明校验项，不附带模型输出。

SSE 增量解析，支持网络任意分片、UTF-8 分片、多行 data 与 CRLF。单事件及终态尾部各最多 1 MiB；非流式调用也向上游请求 SSE，校验终态及干净 EOF 后聚合为入口协议的 JSON；累计 SSE 最多 8 MiB，并受剩余请求内存约束。解析/转换临时空间预留预算，保留状态及输出 Bytes 跟随生命周期释放。

Chat 必须有合法 finish_reason 与 `[DONE]`；HY4 已确认会在完整用量尾帧中重复同一终态，仅允许一次无新增内容的相同终态用量尾帧并归一为 choices=[]，冲突终态仍拒绝；Responses/Messages 使用公共严格检查器。非 Chat 终态后不接受数据；错误事件、非法 JSON、残缺帧或缺失终态不能成为成功。成功终态输出保留至干净 EOF，无需等待终态校验的内容在 EOF 前增量交付；length/incomplete/max_tokens 保留不完整状态。

总 deadline 覆盖目录刷新、并发准入、上游头和完整响应；首语义 deadline 不因 role/usage/心跳重置。空闲时限只由上游字节推进，下游每 15 秒的 SSE 心跳不延长它。慢下游采用拉取背压；丢弃响应体时取消上游并记录 client_cancelled。账户/Share in-flight、请求预算和计量证据随响应体持有；响应从未被读取时也有取消收尾。

当上游遗漏或错标 Content-Type，Server 在前 8 KiB 内识别 SSE 的 data 字段，允许前置注释、event、id 和 retry 行，然后继续校验完整协议终态。首次交付下游帧前的结构化错误可返回相应 HTTP 状态和上游 Retry-After。交付后，Server 在当前客户端协议中发送失败终态并记录相同的冷却范围。只有开始交付后才发送下游心跳。

Chat 工具分片可用显式索引或稳定调用 ID 定位。同名并行调用分别保留各自的名称、参数和结果关联。缺少两者的续片必须能唯一归属，冲突、歧义和缺失最终调用 ID 会结束本次请求。

工具历史在桥接前核对名称、ID、调用类型和结果配对。Claude 并行结果按调用顺序放在用户回合开头，其余内容保持原相对顺序。重复或孤立调用、冲突的选择器以及普通函数的非对象参数都会失败。原生 Chat 和跨协议 Chat 都在组装完参数后再发布函数调用。

若上游对流请求返回单份 JSON，只有首个非空字节为左花括号时才进入文档路径。在干净 EOF 后校验文档，按同一状态机完成流式输出或缓冲聚合。文档与转换的事件序列分别限制为 1 MiB。截断、尾随数据、混合格式和错误终态都无法被转换成成功。上游流中途失败时，内部检测读取驱动的最终判定，避免把已提交的 HTTP 200 当作成功。

普通探测只有收到与模型匹配的有效文本才可成功。真实流量的完整成功可修正相同模型、配置修订和运行时指纹的失败快照，保护窗口 10 分钟。进行中的 401、403 和 429 仍遵守实际冷却时间。免 Key 通道的上游 401 或 403 按上游访问拒绝上报，保留已识别的地区限制和前置网关拒绝。模型级失败不封禁透传绑定中的其他模型，特定请求类型的拒绝也不封禁整条绑定。

## 一次非流续写与计量

Chat 上游正常结束且只有推理内容，或已有回答因输出上限截断时，缓冲模式可发起一次续写。缺少终态、缺少 `[DONE]` 或传输中断均按失败收尾。显式结构化输出、stop 或强制工具选择保留原有不完整结果。续写复用首轮的 Chat 历史、已映射的控制和目录快照，并要求实际 output usage、至少 512 剩余 token、上下文检查点符合本地保守上限且总时间尚有余量。第二次生成前还需确认当前目录仍允许同一免费端点及其能力。目录撤销端点时停止续写，保留有效的截断回答与首轮用量。第二段最多使用 8192 token，并受请求总预算约束。按首段实际输入和续写请求字节增量估算上下文，另留 256 token 余量。模型变更、拒答和异常结束不能拼接。第二次生成在断流前已上报的用量也归入该次 attempt，返回有效首段时保留两次生成已观察到的用量。

截断回答保留第一段并追加续写，不以第二段替换第一段。不同生成的 usage 相加，每段生成先归一化缓存、推理和输入输出计数的别名，按累计最高值处理拆帧和回退，拒绝负数、溢出以及同一帧相互矛盾的别名；Messages 采用 Exclusive 输入语义。续写失败保留有效首段及原有截断状态，无有效回答时返回失败。工具生成不会触发续写；续写意外调用工具会失败，不执行工具。

用量错误按字段类型、别名冲突、缓存分项、推理超过输出、单帧总量、跨帧冲突和溢出分类。错误仅附固定字段名、协议与格式，明确的上游拒绝优先。个人记录用生成次数及首次可交付时间区分出站与交付阶段。上下文超限只按上游明确错误识别，未以字节数推算首轮 token 来删减历史。

每次上游生成使用独立 USD attempt。证据沿用公开请求 ID 并递增 attempt；公开日志及 token 分享用量只汇总一次，`value_generation_usage` 单独保存当前生成值，不能把累计 usage 写入最后一个 USD attempt。未知发送/未知用量保持保守状态，不将网络错误冒充未发送。

签名 Share 的普通模型目录、CLI 连接信息和 Codex 模型清单按同一绑定策略选取模型。固定模型只发布其基础 ID，有效的固定推理后缀会收窄档位。透传遵循请求模型过滤器，目录过期时停止发布依赖新鲜声明的档位。Codex 可对明确支持关闭推理的 Messages 模型选择 `none`。连接清单的 `models` 只含正档位。`alternativesV2` 单列明确支持工具的 Codex 备选模式。仅有关闭档的 Messages 模型用 `none`，明确无推理的兼容模型用 `omit` 省略档位参数。无法生成命令的模型用 `unavailable` 标明工具、协议、输出上限或档位限制。上游为原生 Responses 时，Codex 默认命名空间工具尚无双向映射，即使有正档位也只显示协议限制，平面函数 API 仍按声明校验。Claude 仍需正档位和已知输出上限。API 可调用性、CLI 配置与实际操作记录分别判定。管理端选型仍可查看完整目录。Responses 工具结果与用户消息共用内嵌 PNG 检测规则。工具参数作为业务数据保留。

## 错误与模型目录

Zen 明确要求此类免费请求在 OpenCode 中使用时，直接拒绝和相应的本地冷却均返回 HTTP 429、`x-should-retry: false` 和 `error.details.retryable=false`。直接拒绝的 `details.category` 为 `free_lane_gate`。命中本地冷却时为 `local_cooldown`，并用 `details.cause=free_lane_gate` 说明起因。若有等待时间，`details.retryAfterSeconds` 与响应头 `Retry-After` 一致。等待时间结束不保证获得访问权限。普通限流沿用可重试提示。

Codex CLI 0.169.0 自行处理 HTTP 429，可能仍会等待重连。Router 的一次性验证命令及 Validator 的 Zen 内置 Codex 测试沙箱关闭流重试。交互命令保留默认行为。

本地校验拒绝时，已有的下游模型和策略选中的模型分别记入用量日志，`actual_model_source=opencode_zen.selected` 仅表示选中了目标。只有收到实际生成响应才填写审计的 `upstreamStatus`。本地参数错误、目录刷新或命中冷却不能用来推断上游返回了同一状态。

`FreeUsageLimitError`、`FreeTierError` 与地区拒绝保留受限类别，不把所有 429 解释为付费套餐额度耗尽。已审计的结构化 `FreeUsageLimitError` 若明确提示免费模型须在 OpenCode 中使用，归为 `free_lane_gate`，其 Retry-After 只冷却实际发出的模型和请求 profile。profile 根据出站协议、工具、控制和 system/developer 指令计算摘要，不包含用户对话正文或 Share/用户身份。相同 profile 的后续请求遵守冷却，其他 profile 可继续准入。普通或未知 429 保留模型级限流，401/403 保留公开车道级保护；不会因为改名或重铸会话忽略这些限制。缓存最多 512 条；请求 profile 缓存饱和不会将其拒绝提升为全模型或全车道冷却。

调试日志记录受限的原始触发请求 ID、上游请求 ID、profile 摘要及到期时间。本地冷却错误保留作用域、固定原因与不含业务词的关联摘要，避免诊断 ID 中的 `quota` 等词干扰健康分类。冷却只存于当前进程内存；修复发布后的正常进程替换会丢弃旧版本的宽作用域冷却，没有新增远程清除接口。模型测试将合法 Retry-After 单独传给 Web；本地冷却使用独立类别，明确本次未发送上游请求。429、403、401 不自动重放，分别保留对应 HTTP 状态；其他供应商错误映射为网关错误。客户端和日志不拼接上游原始正文/HTML，只保留固定类别、原状态、受限请求 ID 及合法数字或 HTTP-date Retry-After 提示，并通过公共错误元数据向客户端透传。已识别的参数/上下文错误映射为 400；不能识别的错误仍按网关错误处理。重铸 session 不会创造新额度。

公开目录、管理发现与生成准入共用缓存：8 分钟 fresh，失败后旧成功目录最多保留 24 小时；冷启动无可用目录则拒绝生成，不使用写死清单。单次刷新最多 15 秒、响应 1 MiB、512 个模型、每 ID 256 字节；并发 single-flight，失败至少退避 30 秒，遵守更长的 Retry-After。仅当没有可用快照、遇到网络错误或 5xx 且缺少 Retry-After 时，在同一 15 秒预算内延迟 200 毫秒重试一次目录 GET。生成请求不会随目录重放。模型类型、免费分类和协议共同决定准入；decision/image/未知类型及决策模型 `jev*` 不作为 Chat 模型开放。手动刷新可绕过 fresh，但受 30 秒最短间隔、并发合并和失败退避限制。

成功目录原子写入数据目录 `opencode-zen-catalog.json`；重启时仅恢复有效时间窗内、大小受限的版本化完整模型快照，兼容旧版免费 ID 快照，未来时间或过期数据无效。缓存保存失败不撤销上游成功结果。目录规范化 name/type、旧式 cost.input/output 与现代 cost.text.*、limit.context/output 及旧式容量声明。显式零价、收费、未知分开；正价（含阶梯、缓存和模式）优先于 free 名称，缺价不补零。Legacy ID 来源单独标注。成功空名单撤销旧候选，失败不清空；管理发现与生成只从同一快照派生可用子集。目录保留合法 context_window/max_output_tokens 声明；公开接口可投影这些声明，管理端明确列为 upstreamDeclared，不冒称实测能力。降级返回旧目录时管理发现标记 stale。

## 证据与验证

2026-12-29 使用实际 CLI、隔离的 Router 和 Server、受控 HTTPS 上游核对连接、工具往返、多轮、协议拒绝与等待时间。固定 Chat 和透传的推荐命令都可完成两款 CLI 的三项操作，OpenCode 自定义 Share 也通过。透传下默认的托管搜索、签名思考等不兼容控制仍会在本地被拒绝。详见[协议证据](protocol-evidence.md)。真实免费通道保持 `live_pending`。

2026-12-20 使用 Codex 0.169.0 与 Claude Code 2.1.329，经隔离 Router、Client 和受控 Zen HTTPS 端点测试固定模型 `deepseek-v4.1-flash-free`。原始模板和推荐连接分别完成两款 CLI 的基础对话、沙箱文件工具往返和同会话续聊。见[协议证据](protocol-evidence.md)。该轮真实免费通道仍为 `live_pending`。

参考身份和逐文件 SHA-256 见`docs/provider/protocol-evidence.md`，只读参考 `zen-gate` HEAD `58fa1b7`。外部仓库不参与构建、测试、发布或运行。

本仓回归覆盖协议矩阵、工具往返、逐字节分片、错误/终态、缓存恢复与冷启动并发退避；forwarder loopback 验证增量交付、未读取响应取消、续写拼接/用量及限流无重放。完整验证与 review 结果由实施回执记录，离线通过不代表厂商真实通过。

2026-11-18 本轮真实验收使用固定请求规范及 Bun 传输的完整 Server 二进制（SHA-256 `825386de4666283687c97007aabad4a6f8324eb62e311b46fd0eedeecc82c235`）。每个节点均通过 `hy4-flash-free` / `deepseek-v4.1-flash-free` × Claude/Codex × 流/非流的 8 项管理 HTTP 模型检测，合计 24/24；HY4 经签名 Share 入口完成 Chat/Responses/Messages 的工具调用与结果回传，每节点 3 组，合计 9/9。Share 验证使用独立临时身份和签名，不能冒称实际公网 Router 端到端验收。US 另通过显式认证 CONNECT 代理验证自动下载与推理，三节点均启用 IPv4 约束。临时服务和配置已清理，既有 Server 进程未被本轮验收重启；MY 的独立进程核对说明见根证据。本轮未替换生产二进制。该结果不扩展为 arm64/musl、其他免费模型、媒体或可选控制参数的实测证明。

2026-11-18 的整体 review 与验证快照：Rust 库 4574 通过 / 0 失败 / 5 忽略、API 契约 139/139、两个独立集成目标各 1/1；Zen 相关回归 66/66，另两项固定 Bun 进程测试显式运行 2/2 通过。完整静态检查通过，包含严格 Clippy、全部 src/include 格式、Node 审计 2205/2205 与 smoke 脚本回归 13/13、Web 类型检查及 61 文件 / 451 项测试。最终 check/build、本地 10 步 HTTP smoke、生成契约与文档索引通过；源码及传输资产摘要与真实验收版本一致。离线 readiness 的 failures=0，仍因未提供全产品真实输入及部署验收而为 `blocked_inputs`。完整命令、忽略项和验收边界见`docs/provider/protocol-evidence.md` 的 CLI request/transport rejection repair 条目。

2026-11-18 的整体 review 修正了无凭据 Profile 的创建与运行时准入、Responses 终态后数据校验、慢下游对空闲超时的影响、分片事件解析前的内存预留，以及续写准入失败时的 attempt 编号。SQLite loopback 同时核对一条公开日志的汇总用量与两个独立 USD attempt，防止最后一个 attempt 重复计入首段。Chat 错误帧按公共协议携带错误后以 `[DONE]` 结束；该分隔符本身不是成功证据，成功还须有效终态、干净 EOF 和完成日志。

2026-11-17 最终验证：Zen 相关 28/28、API 集成 138/138、Node 审计 2205/2205；严格 Clippy、check、build、完整格式检查与本地 HTTP smoke 通过。全量 Rust library 为 4479 passed / 2 failed / 3 ignored，两项为既有额度基线失败，完整套件未全绿；具体名称与最终源码摘要见 `docs/provider/protocol-evidence.md` 的 Zen 条目。离线 readiness 为 blocked_inputs，真实目录/推理及 Router/Share 验收继续 live_pending。

2026-11-20 工具准入修复完成整体 review：Rust 库 4607/4607、API 契约 139/139、两个独立集成测试各 1/1，默认保留 5 项 opt-in 忽略；其中两项固定 Bun 测试另行显式执行 2/2 通过。严格 Clippy、全量格式与 check、Node 审计 2205/2205、smoke 脚本测试 13/13、Web 测试 448/448 和 10 步本地 HTTP smoke 全部通过。实际 Router Share 的负向回归验证同一 profile 连续 3 次 429 后，其他 profile 仍可成功，且上游拒绝仅发生一次。离线 readiness 的 failures=0，缺全产品真实输入和生产部署验收时仍为 `blocked_inputs`，不替代上述定向真实 Zen 验收。生产更新后应通过一次正式模型检测确认恢复，并核对 Router 的最新健康结果。

## Bundle 管理与固定模型

Zen 的 `authScheme:none`、空凭据槽表示认证条件已满足，无须配置 API Key。该 Profile 不生成 S2 密文凭据或共享密文别名；管理视图 `credentialConfigured=true` 表示认证条件就绪，`credentialSlots=[]` 仍明确没有凭据。Share 的公开来源身份限定于同一显式 Zen Bundle，不能把所有免凭据供应商或不同 Bundle 当成同一账号。

Claude/Codex 均支持透传与固定上游模型，默认保持透传；允许全局或按应用配置。固定策略在目录准入和协议选择前由公共运行时策略执行：下游模型名保留为 requested_model，实际模型用于出站路径、免费目录校验、续写与 USD 计量。保存配置不调用真实目录；生成时仍拒绝付费或不在有效目录中的模型。

保存遇到服务端异常或传输中断时，保留输入并回读，但不自动重放。提示展示脱敏的保存/回读状态及受限错误码，不回显响应正文、凭据或任意异常 URL；回读 404 不再被直接解释为断网。

OpenCode 图标取自官方 `https://opencode.ai/favicon.svg` 的图形，内联 SVG 只保留静态几何，并使用 currentColor 适配主题。旧 Zen 预设持久化的 `custom` 占位在 Web 和服务端身份投影中解析为 OpenCode；其他明确自定义图标保持不变，其他供应商不受影响。

## 动态固定模型选择

切换到固定上游模型后，Web 自动调用受认证的 `fetch_opencode_zen_models`，新建与编辑均无需先保存 Provider。首次加载和编辑期间每 8 分钟刷新、手动刷新共用后端缓存；可搜索名称或精确 ID，也可直接输入自定义模型。默认仅列出可选免费模型；“显示全部模型”可查看付费、未知价格或未支持类型/协议，相关项禁用并说明原因。免费条目显示 Free 标记；声明不等于真实可用性或已验证能力。

全局与 Claude/Codex 按应用固定策略使用同一目录。读取、刷新、失败、下架和晚到结果不改写用户输入，不自动选择第一项，不自动保存。目录失败可保留手动模型并保存；实际调用仍必须通过后端准入。`requiresExplicitUpstreamModel` 表示该 Profile 没有静态默认模型，固定策略需显式填入模型；旧 chat-free 配置保留原值并提示，不自动替换。

2026-11-18 动态模型选择实施与整体 review 已完成。发布隔离树的 Rust 源码和重新构建的 Web 资产与已通过全量验证的冻结树一致：Zen 专项 35/35、库 4521 通过 / 0 失败 / 3 忽略、API 契约 139/139、两个独立集成目标各 1/1；完整静态检查、check/build 与本地 HTTP smoke 通过。本次另行复测 Web 类型检查、414/414 测试和生产构建，均通过。具体摘要、命令及真实验收边界见根 docs/provider/protocol-evidence.md 的动态模型选择条目。

## 逐模型能力、控制参数与检测

模型目录保留 reasoning/toggle/effort、结构化输出、采样、工具 choice/strict、输入模态与容量声明；管理接口的 `capabilities` 是声明，`effectiveCapabilities` 是当前驱动允许请求的子集，真实接受性仍为 `live_pending`。公开 `/v1/models`、管理发现及单次请求的准入、协议、容量全部从同一目录快照投影。过期回退目录如实标记 stale，保留基础免费模型准入，不开启可选推理/采样/schema/strict 能力；旧版缓存可恢复但不补造能力。

Messages、Chat、Responses 入口的推理强度、JSON Schema、temperature/top_p/top_k、stop 和并行工具控制按模型与上游协议校验、转换，再进入请求整形。无法表示的控制项、冲突的输出上限/推理强度、未声明的 strict 工具要求等在发送前明确拒绝，不经提示词模拟或静默降级。模型 effort 后缀与显式 effort 必须一致。图片需要额外的有效检测记录，音频和视频保持关闭。

工具别名只恢复协议位置，工具 input/arguments 作为业务数据保留，结果图片按协议提升到关联消息；原生 Messages 的历史 tool_use 同步改名。若上游调用为兼容指纹而注入、但客户端没有声明的 read/shell 工具，返回明确失败。非流成功响应校验 envelope、assistant、终态、工具参数和 usage；Chat → Messages 等待独立 usage 尾帧，避免提前结束丢失用量。Responses 流只公开已审核事件，并启用公共重复输出保护。

每个进程只有一条 public lane，所有 Provider/Share 共用并发上限；`TOKENSWITCH_ZEN_MAX_CONCURRENCY` 启动时读取，1..32，默认 4，最多排队 32。队列服从总 deadline，取消释放排队资格；SSE 响应体持有许可直到终结或取消。429 按模型冷却，401/403 按通道冷却，使用受限 Retry-After 或默认 30 秒；不自动重放，不轮换出口。一次非流续写沿用首次准入快照、控制参数和剩余输出预算，续写失败也记录冷却。

仅有 HTTP 429 时，检测结果归类为 `rateLimit`，表示请求受限；不能据此断言免费额度耗尽或具体重置周期。本地冷却和本地排队容量分别使用 `zenLocalCooldown`、`zenLocalCapacity`，不更新健康快照和失败次数。Router v2 把这两类未出站的结果归入 unknown。同一轮次读取持久化日志时，根据绝对到期时间重新计算剩余等待。Zen 的手动和自动模型检测均只尝试一次，不受全局检测重试次数影响，保留首次拒绝的原因。Web 的限流和额度提示适用于实际供应商，并保留脱敏错误详情，不套用其他服务的 Coding Plan 说明。

Registry 已开放正式 test/connectivity。固定模型策略是检测模型权威；透传策略必须显式配置或在检测时选择模型，不借用全局 Claude/Codex 默认值。配置检查不访问目录或生成；网络检测复用正式 driver，使用 256 token 上限，完整消费 JSON/SSE 并检查结构化终态，单个超时覆盖全部响应。Router modelProbe 使用同一模型与预算；没有检测模型时不发布虚假 probe。

网络检测的转发与响应读取分为可取消任务，超时或调用取消时中止未完成任务并收尾用量。调试构建的公共分发器单次 poll 栈帧超过 Tokio 默认 2 MiB，因此本地 debug 服务使用至少 8 MiB 工作线程栈，并保留显式配置的更大 RUST_MIN_STACK；release 的栈配置保持原行为。专项回归独立使用 8 MiB 工作线程，覆盖完整 JSON/SSE 与超时取消，避免仅依赖全量 fixture 的 64 MiB 测试栈掩盖问题。

2026-11-18 真实公开通道观察：最终 debug 二进制使用独立临时配置，通过完整管理员 HTTP 检测入口调用 `deepseek-v4.1-flash-free`，上游返回 429；随后的 Codex 检测命中同一模型的本地冷却，没有重复生成请求。默认启动的服务保持正常，生产配置未修改。该结果仅验证真实拒绝及冷却路径，成功生成、可选控制参数和 Router/Share 的真实验收仍为 live_pending。

2026-11-18 本轮实施及整体 review 已完成：合入后的 Rust 库 4566 通过 / 0 失败 / 3 项既有可选忽略，API 集成 139/139、独立集成 2/2；Zen 名称/模块匹配的 58 项回归通过。Node 审计与 smoke 脚本测试 2218/2218，Web 60 文件 / 429 项测试、类型检查与生产构建通过。严格 Clippy、完整格式检查、check/build、10 步本地 HTTP smoke、生成清单和文档索引均通过。review 同时修正免密钥运行时鉴权、受约束请求的续写条件和 debug 检测入口栈溢出；没有遗留本轮实现阻断项。源码摘要、二进制身份及离线 readiness 的真实输入边界见根 docs/provider/protocol-evidence.md 最新 Zen 条目。

提交前已纳入主分支 `907a178` 的分享 UI 更新并重建 Web 产物：类型检查、60 文件 / 436 项测试、生产构建和更新后嵌入资源的 cargo check 全部通过。Rust 源码与上述全量验证摘要一致；此前 429 项 Web 测试记录对应更新前的 UI 快照。

## 2026-11-27 R6 推理一致性、模块边界与资源基线

三个已支持的纯文本别名共用选择器：按 reasoning_content、reasoning_text、reasoning 的既有优先级选首个非空白值；只有空白分片时保留其原字节。每帧只取一个值，跨帧按顺序累加；空别名不遮蔽后续有效内容。Zen 在精确 delta 路径规范为 reasoning_content，转换、非流聚合、首语义、终态检查和既有一次续写都使用同一规则。工具参数中的同名业务值保持，未知对象不拼成推理文本。2026-12 增补的可选映射仅限新鲜的现代 Chat 目录明确声明相应 reasoning_field 且支持推理时，接受 thinking 纯字符串或只含 type=reasoning.text 和 text 的明文列表。已有非空别名优先，签名和密文不参与拼接。公开的其他 Chat 完整响应保留原 reasoning.summary 兼容边界。

缓冲解码生命周期移入真正的 Rust 模块 forwarder/opencode_zen_document.rs，初次请求与续写均调用其显式接口。解码函数主体在仅规范名称/引用路径后与迁移前一致；预算、deadline、终态、用量及返回 reservation 保留，不新增 state writer、重试层或性能承诺。

资源实验使用固定 Bun1.4.4 和生产 lane/stdio transport，回环上游；每轮独立 cgroup，hard max4GiB，正常 high=max 对照 high=384MiB。下表是正常轮采样峰值，MiB：

| 场景 | Rust测试宿主 | 同时存活Bun合计 | 最大观测child数 |
| --- | ---: | ---: | ---: |
| 单并发1 | 55.8 | 22.9 | 1 |
| 并发4 | 70.1 | 88.5 | 4 |
| 配置上限32 | 71.7 | 713.6 | 32 |
| 慢消费4 | 73.5 | 139.6 | 4 |
| 传输正文128MiB | 430.9 | 340.8 | 1 |

高压轮128MiB阶段到达现有30秒deadline，返回typed504；probe退出码101且probePassed=false，保留失败事实。该阶段外部采样宿主约201.5MiB、Bun约290.3MiB，cgroup high计数8377，OOM/max事件均0。两轮均无存活进程、无强制清理，私有cgroup已移除；逻辑预算拒绝独立验证零child。

宿主含回环夹具，合计RSS会重复计算共享页；内/外采样目标5/10ms会遗漏瞬时峰值。启动基线、lane等待和完整fetch/header耗时分开记录，但未测真实TLS/厂商网络、运行时下载或纯Server部署RSS；首轮/后续进程启动没有清空OS页缓存。128MiB是传输组件边界，不能当作API/driver实际准入上限。维持每请求Bun、默认并发4和现有逻辑预算；这份基线不支持直接切换进程池或声称延迟收益。

复现入口为 scripts/bench/opencode-zen-resources.py，需显式提供已编译library测试binary和匹配仓内SHA的Bun，通过 --output-dir 保存逐轮日志/采样/真实退出码。脚本只创建私有cgroup，不改父controller；只在实测high事件、typed504、无OOM且自然清理全部成立时记录负向容量观察，失败不会被标成测试通过。原始方法和数据见 [资源基线](../../assets/contract/r6-zen-resources.json)；正式路径/源码快照见 [R6 Zen合同](../../assets/contract/r6-opencode-zen.json) 与增强总账§24.6。所有真实操作仍live_pending。
