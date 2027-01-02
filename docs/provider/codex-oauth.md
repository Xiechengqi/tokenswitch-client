# Codex OAuth 单账号反代

本文描述 tokenswitch-client 对 OpenAI/Codex OAuth 的生产边界、账号绑定、数据面行为和验收方式。目标是把 Provider Bundle 明确绑定的 ChatGPT OAuth 账号稳定暴露给 Codex/OpenAI-compatible 客户端；不提供账号池、轮询、权重调度、配额溢出或跨账号故障转移。

## GPT-6.3 Astra

绑定账号的签名 Share 用精确 ID `gpt-6.3-astra` 选模。普通 `GET /v1/models` 返回该账号 manifest 中可列出的文本模型，再应用 Provider 固定模型或模型过滤。不同 slug 可以有相同显示名。普通目录按账号实例、凭证、workspace 和实发客户端版本缓存 60 秒。空目录返回空列表，目录获取或解析失败返回错误。带 `client_version` 的 Codex 原生请求保留上游完整描述，受限 Share 只返回策略允许的行。目录返回前会复核 Share、Provider 和账号绑定。

冷启动客户端版本为 `0.177.1`。管理员可用 `TOKENSWITCH_CODEX_CLIENT_VERSION` 固定到 `0.169.0` 及以上版本。配置优先于后台稳定版同步，目录 query、Version 和 User-Agent 使用服务端身份。文本和图片生成的默认文本驱动均为 `gpt-6.2-sol`。

6.3 的兼容默认值包括 272000 上下文、文本、图片和音频输入、`priority`、Responses Lite 和按序的 `configuration_update`。音频、最大上下文、默认推理档位、输出上限及高级档位以账号 manifest 实际字段为准。客户端显式 `ultra` 保留在 requested effort。出站优先用目录中受支持的 `multi_agent_reasoning_effort`，其次用 `max`，再取最后一个普通档。已知列表无普通档时尝试 `medium`，仍需通过模型校验。没有档位证据时沿用 `max`。`persistent` 仅供原生 Responses 使用，要求服务端身份至少为 0.177.0，且账号目录同时声明该档、非空指令和正数秒预算。出站值为 `disabled`，同样受能力校验。旧版客户端看不到 `persistent` 选项，投影后的目录使用独立 ETag。没有档位证据的续轮保留未知的 effective effort。完整历史则按最后一项推理更新计量，HTTP 回退使用该次出站请求的最终档位。

HTTP 400 明确拒绝请求模型时，用量日志记录上游结构化原因、实发版本，以及同账号同版本的近期目录是否包含该 slug。可用 `expectedShareId` 和 `expectedProviderId` 在相同 Share 上重新获取目录进行核对。金额配额按执行模型查找 Router 提供的价格。Market 缺价时在生成前拒绝，自管 Share 遵循 `unpricedUsage`。本仓回环测试覆盖上述协议，真实账号授权和高级能力的接受性为 `live_pending`。

## R5 离线差分

`assets/contract/r5-codex-oauth.json` 固定 CLIProxyAPI `681ce41b`、codex2api `b6a827f` 的 committed-source 摘要和十组本仓合同。既有实际回环回归覆盖 stale/wrong/duplicate interrupt、迟到/缺失 ACK、旧物理连接、孤立工具输出和提交后断流；部分 refresh 响应与加密 journal 重启夹具增加了明确的 Codex 参数，未复制 driver 或改变生产 wire。

部分 token 响应保持 `outcome_unknown` 与 `immediate_relogin`，不复用可能已消费的 refresh token 试另一端点；journal 用例只验证已验证凭据进入本地提交边界后的恢复与身份栅栏，不证明 JWT 或厂商接受性。正式 Profile 仍是 `claude.openai_oauth` / `codex.openai_oauth`；其他既有兼容入口不扩展 Bundle 权限。SIWC 单独评估，不扩展 workspace/credential fallback、create 后重放或私有 commentary 签名。所有真实 operation 保持 `live_pending`。

## 能力边界

- 文本入口包括 Router Share URL 下的 `POST /v1/responses`、`POST /v1/chat/completions` 及兼容别名。
- 原生 compact 入口包括同一 Share URL 下的 `POST /v1/responses/compact` 及兼容别名。
- Responses WebSocket 使用同一 Share URL 下的 `GET /v1/responses` 及兼容别名。
- Codex 专用 surface 包括 models manifest、alpha search、图片生成和图片编辑。
- 所有推理入口都要求 Router 签名验证且必须携带 Share 身份；Server 不接受本地推理 token。
- 每个 `codex_oauth` Provider Bundle 必须绑定一个明确的 `codex_oauth` Account。
- 一次请求从开始到结束只使用解析出的 Provider、账号和 workspace；任何错误都不能触发通用 Provider failover 或账号轮换。

单账号边界用于避免重复执行、重复计费、会话漂移，以及 OAuth token、workspace、WebSocket 连接或 prompt cache identity 在账号之间串用。

## 客户端协商与本地计数

- 原生 OAuth Responses 支持按需返回 `output.encrypted_content`、`web_search_call.results` 和 `web_search_call.action.sources`。保留 `reasoning.encrypted_content`。流选项只转发显式的 `reasoning_summary_delivery=sequential_cutoff`，compact 去掉流选项。
- `X-Codex-Exclude-Stream-Fields` 允许 `delta.sequence_number` 和 `reasoning.added.encrypted_content`。各协商头上限为 1 KiB。不同的协商值隔离 WebSocket 连接，401 重建和 HTTP 回退沿用规范化值。根用量不允许裁剪。
- 原生 OAuth Responses 传 `X-Codex-Strict-Compatibility: true` 可将采样项、存储、服务档位、返回字段等已识别的有损变化转成 400 `unsupported_feature`。客户端可查看 `error.details.fields`。默认继续兼容转换。调试日志只列字段名，另记录档位来源和同一次尝试中实际观测到的发送、响应头与首个语义事件的时间差。
- OAuth 和固定 OpenAI API Key 的 `/v1/responses/input_tokens`、Claude 绑定 OpenAI OAuth 的 `/v1/messages/count_tokens` 使用本地 o200k_base。估算包含文本、工具和结构化输出，图片和文件等采用固定估值，长文本分块。结果含 `estimated=true` 和 `estimation_method=openai_o200k_base_local`。计数走签名、Share 与模型检查，不发生成请求，不用于扣费。

## 固定 OpenAI API Key 的边界

### Codex CLI 选模与旧配置兼容

固定 `codex.openai_api_key` 的 `GET /v1/models?client_version=...` 只为 Share 已可见的模型补充推理档位和函数调用能力。普通 `/v1/models` 保留原有配置列表，并用 `supportsTools` 表示函数调用能力。两处都按映射后的实际模型 ID 匹配[公开 API 能力表](../../src/proxy/codex_models/openai_api.rs)，日期快照逐一列出。CLI 菜单取模型档位、上游声明和本地配置的交集，优先使用交集内的显式默认值，其次使用下表默认值，仍不可用时选择交集内最低档。禁用推理或交集为空时不提供档位。

| 已核实的模型系列 | 菜单默认 | 旧 `none` 的处理 |
|---|---|---|
| GPT-6.3 Astra、6.2 Astra、6.2 Sol、6 Astra、5.3 Codex | `low` | `low` |
| GPT-6.1 Sol | `medium` | `low` |
| GPT-5.2 Pro、5.4 Pro | `medium` | `medium` |
| GPT-5.5 Pro | `high` | `medium` |
| GPT-5.1、5.2、5.4、5.4 mini、5.4 nano | `none` | 保留 |
| GPT-5.5、5.6 Luna/Terra/Sol、6 Luna/Sol、6.1 Terra | `medium` | 保留 |
| GPT-4.1、4.1 mini、4o、4o mini | 无 | 移除推理参数 |

`gpt-5-search-api` 和已核实的快照只支持 Chat Completions，Codex Responses 菜单不展示它们。未核实的型号（包括医疗变体）沿用原有行为。能力表不会为账号增加模型授权。

Codex CLI 0.177.3 可能把缺少档位的旧菜单保存成 `model_reasoning_effort = "none"`。Server 仅对可识别的 Codex CLI 请求执行上表兼容处理。识别依据是 `User-Agent` 首个产品标识和可选的 `originator`，只影响兼容行为。普通 SDK、严格模式（`X-Codex-Strict-Compatibility: true`）、自定义供应商和 ChatGPT OAuth 均不应用此修正。Server 不修改客户端配置，不补写缺省推理档位。已开启推理的请求可能消耗推理 Token，可在刷新菜单后重新选档。

该规则覆盖 Responses、Compact、转为 Responses 的 Chat Completions、WebSocket 和握手失败后的 HTTP 回退。只检查请求根字段和 `input` 内直接的 `configuration_update`，保留工具数据。用量记录分别展示请求和实际发送的档位，存在多次更新时以最后一次指定档位为准。

### 公开模型能力与 Chat 转换

目录会为已核实的精确型号补全上下文、输出上限、输入类型、推理档位和工具提示。显式配置仍能进一步收紧能力。GPT-6.3 Astra 的上下文为 1,050,000，输出上限为 128,000。静态目录未对未知别名做能力推断。GPT-5.5 Pro 支持非流式 Responses，CLI 的流式菜单会隐藏该型号和明确禁用流式的已知型号。

普通 SDK 指定不支持的推理档位、输出超过已知上限、在 Astra 上指定 `service_tier=ultrafast` 或 `reasoning.mode=pro` 时，本地拒绝。校验按最终上游模型执行，覆盖 HTTP、Compact、Chat 桥、WebSocket 和握手回退。未受控的 `conversation` 和 `item_reference` 无法确认归属，请改为传入完整历史。

Chat Completions 转换支持函数和自定义工具、工具选择、历史调用和结果、可逆工具名、网页搜索选项、结构化输出及公开缓存参数。未指定 `strict` 的普通 Chat 函数保留非严格语义。多候选、`stop`、`prediction`、非文本输出和无法表达的工具类型会在发送前报错。网页搜索必须按实际出站工具取得授权。工具参数、返回内容和提示词中的同名字段不会开启权限。

### Codex CLI 本机 Shell

「连接」窗口生成的保存配置和一次性命令都使用 `<base>/models`。例如，分享的 `base_url` 为 `https://share.example/v1` 时，配置写在对应的 Provider 段内。

```toml
model_catalog_url = "https://share.example/v1/models"
```

Codex 会自动追加 `?client_version=…`，无需手填。Client 为 Codex CLI 合成模型菜单时，即使上游只给出 ID，也按 Codex 对陌生模型的默认值返回 `shell_type: "shell_command"` 和[完整工作说明](../../assets/third-party/codex-prompt.md)。仅有 ID 的条目保留 `Capabilities unverified` 提示。

上游或本地配置明确关闭工具、声明的 `supported_parameters` 不含 `tools`，或指定 `shell_type: "disabled"` 时，菜单禁用本机命令并使用短说明。声明仅文字输入的模型仍限文字。固定模型和别名遵循目标模型的限制。上表 39 个精确 ID 的能力补充仍限固定 OpenAI API Key，兼容中转站不会因名称相同而获得对应的推理档位。产品驱动保留各自的工具限制，例如 Trae raw 需要启用工具模拟。Devin 保留专用说明，OpenCode Zen 和原生 ChatGPT OAuth 维持原有菜单。

Router 命中缓存时，CLI 收到控制通道目录。合成条目若缺少真实窗口，Client 只设置 `max_context_window: 272000`，不写 `context_window` 或 `auto_compact_token_limit`。Codex 用这个窗口计算压缩点。上游报告上下文过长时，CLI 还能把用量标满，在下一轮先压缩对话。网页仍显示窗口未知。已知窗口时保留实际值。自定义 HTTP 和直通 API Key 未声明输入类型时，控制通道省略 `input_modalities`，Codex 默认按图文处理，网页不显示图片能力。明确声明保持不变，完整说明的目录预算为 1.5 MiB。

直连 Client 时，合成菜单的预算为 7 MiB，缺少窗口时使用 `context_window: 272000`。自定义 HTTP 和直通 API Key 未声明输入类型时按图文处理。实际窗口和图片能力仍取决于上游。两种菜单都为超出预算的后续模型保留短说明。详见[菜单路径和缓存](../architecture/overview.md#23-codex-cli-的-share-模型菜单)。

Codex CLI 0.177.3 将 `shell_command` 解析为 `unified_exec`。CLI 根据本机设置注册命令工具，由本机执行并将结果回传。客户端的 `features.shell_tool` 开关、沙箱和审批规则继续生效。无需启用供应商代码执行或 Server 远程终端。更新后若旧会话仍缺少命令工具，可刷新 Share 模型目录，待本机模型缓存更新后新建会话。

### WebSocket 与图片接口

固定 `codex.openai_api_key` 通过公开 Responses 端点处理 WebSocket。连接只服务当前下游，逐轮检查绑定、模型、权限与额度。父 ID 必须来自这条连接的近期成功轮次。握手暂时失败或超过握手声明的消息上限时，只允许尚未发送、可独立执行的创建请求回退 HTTP。写入结果不确定时不重放。Chat 已有的 `prompt_cache_key` 原样保留，缺失时只根据显式会话与已验证身份生成隔离摘要。单次请求 ID 不参与生成。

图片生成和编辑走公开 Images 接口，使用绑定的 API Key。复用图片输入限制、每次一张、Share 授权、资源计量、JSON 与 SSE 结果处理。不会发出 ChatGPT 账号身份头。自定义兼容供应商保持原有协议。真实上游验收状态为 `live_pending`。

公开 Images 省略型号时使用 `gpt-image-2.6-flare`。也可显式指定 `gpt-image-2.6-sunburst` 或旧版 `gpt-image-2`。固定型号和 Share 允许列表仍生效。两个 2.6 型号的美元限额要分别配置精确模型和正数资源单价。Router 提供 `image.output/1024x1024/medium` 模板，其他规格应单独核价。管理员按张定价需覆盖输入和输出成本。公开 API 记录不显示订阅积分。

同一条下游 WebSocket 可使用默认流及最多 32 个命名流。每个 `stream_id` 允许 1 至 256 个英文字母、数字、下划线、点或连字符。Server 移除上游请求中的流标识，回传事件时补回。各流独立管理父响应、上游连接和用量，跨流父 ID 会被拒绝。`generate:false` 预热不会回退成 HTTP 生成。流关闭时丢弃未发送的排队请求。HTTP 续接要求可验证的本地授权上下文，旧 Share 没有该记录时应发送完整历史。

### 高级功能与后台任务

在固定 API Key 供应商编辑页按 Share 用户授权音频输入、视频理解、持续推理和后台响应。默认全部关闭。只有启用中的个人 Share 和有效的非市场用户可配置。授权摘要保存在配置目录的 `openai-access`，绑定安装身份、Share 配置及用户授权版本、供应商运行配置和密钥代次。上述身份变化后需要重新授权。旧 Share 没有工具权限时仍不能调用收费工具。美元限额请求需要有效的资源价目，缺价或零价的付费资源会在发送前被拒绝。

- GPT-6.3 Astra 的音频输入和视频理解分开授权。视频可能含有音轨，用量按上游音频证据处理。仅声明 `video_read` 不产生独立的每次调用费用。持续推理须同时给出 `reasoning.experimental.persistent.deadline="24h"` 和 `clock` 工具，不能与显式推理档位、截断或多智能体同时使用。
- 后台任务依赖已启用的 SQLite 权威存储。`POST /v1/responses` 可同时指定 `background:true` 和 `stream:true`，要求允许上游存储。当前不接收 `background_options`。可通过 `GET /v1/responses/{id}` 查询，通过 `POST /v1/responses/{id}/cancel` 取消，终态后可通过 `DELETE /v1/responses/{id}` 删除上游资源。查询和取消均不会重新提交生成。正文和生成结果不写入任务索引。
- 任务绑定到原安装、用户、Share、供应商、凭据和请求。撤销授权会阻止后续用户读取，仍需结算已发生的费用。Server 每轮扫描后等待一分钟，再分批核对未完成任务，重启后继续。终态只入账一次。24 小时后关闭用户查询窗口，额外留出 5 分钟结算宽限期，仍无终态的记录按中断处理。上游可能更早停止提供结果，应及时读取。

- 原任务是流式时，Server 在交付首帧前持久化 ID。断开后用 `GET /v1/responses/{id}?stream=true&starting_after=8` 读取序号大于 8 的后续事件。游标可省略，须为非负整数。响应 ID 不一致、序号重复或倒退均中断交付。查询、取消和轮询竞争时只允许一次终态写入。
- 通过持续推理校验的请求把有限的首事件超时提高到至少 600 秒，流式空闲提高到至少 900 秒。WebSocket 每轮重新计算。Router 只为原生 Share 请求处理相应的内部确认头，仍执行总时限。模型的 `24h` 参数不保证连接能维持一天。

### 缓存与美元额度

公开 API 的写入明细以 `ttl_30m_tokens` 和 `ttl_12h_tokens` 为准。分项与总数冲突时保留权威总数，未知时长取较高费率。新鲜输入从包含缓存的输入中扣除缓存读取和写入。标准档 Astra 的示例中，12,000 输入包含 4,000 缓存读取、3,000 短时写入和 4,000 长时写入，剩余 1,000 为新鲜输入。按当前标准价计算输入合计 0.1196 美元，输出及工具另计。`fast` 按 `priority` 计价，长上下文按单请求原始输入判定。

升级时先更新 Router，确认新价目已发布并生效，再更新 Server。双方协商 `cacheCreationTtlV1` 后才传送短、长分项，旧协议保留合计。历史字段名仍有 5m 和 1h，公开 OpenAI 对应 30 分钟和 12 小时。若受影响型号的美元价目仍将短时的 1.25 倍输入价复制给长时，Server 会拒绝使用这份价目。自定义价格若也采用该组合，需核对长时价。个人美元限额沿用单次请求可跨过余额、之后余额最低为零的规则。没有完整执行证据的工具消耗按请求风险量估算。

### API Key 账号运维

保存并启用固定 OpenAI API Key 供应商后，打开编辑页的“账号运维”。更换推理密钥后需重新绑定官方账单。所有操作使用管理员会话和 `/web-api/invoke/openai_api_account`，不会触发 ChatGPT OAuth 刷新或改变 Share 额度。

- **能力测试**需要管理员逐次确认可能收费。文本、函数调用和结构化输出分别使用固定样例，单次最多 256 个输出 Token，同一运行配置两次测试至少间隔 10 秒。完成状态和实际输出都符合预期才显示验证通过。仅返回验证结果、HTTP 状态、耗时和可用的 Token 总数。打开面板和定时刷新不会触发付费测试。
- **验证模型目录**仅向官方 `GET /v1/models` 发送当前推理密钥。成功时显示可见模型数量和默认模型是否列出。403 仅说明目录不可读。此操作不会发起生成，也不会解除已记录的计费错误。
- **推理状态与限流**来自经过该供应商的真实上游响应。明确的预付余额耗尽、计费额度不足、Key、项目或组织消费上限及请求限流分开显示。普通 429 不代表欠费。成功推理会清除之前记录的计费故障。每个运行配置最多展示 12 个模型的近期样本。有恢复时间的窗口到期隐藏，无恢复时间的样本最多展示 1 分钟，整个模型样本保留 15 分钟。
- **本机供应商用量**按 UTC 自然日和月从保留的请求记录统计，包含此前使用过的同一供应商的其他 Key。健康检查不参与计数。补充请求只增加用量。本地价格来自已安装的参考价表，按当前费率估算。无价或用量缺失时显示未计价或部分估算，不写入 Share 账本。
- **官方账单同步**默认关闭。通过 HTTPS 或 localhost 输入 OpenAI Admin API Key，使用所需范围的只读权限。选择项目，再对照 OpenAI 控制台确认脱敏标识匹配的 Key ID 和创建时间。授权成功后立即读取，此后每 30 分钟同步一次。账单管理操作立即生效，与保存供应商表单分开。关闭并清除会删除绑定和快照，不影响推理密钥。
- **官方费用与预算**按 Key、项目、组织独立查询。每个范围的预计剩余月预算为月度硬上限减本月同范围的已报告费用，最低为零。仅在官方报告 `enforcement.status=enforcing` 时显示正在拦截。费用与用量可能延迟。系统另外显示 Key 的生成、图片、网页搜索用量和项目配置的每分钟速率上限。官方 Key 用量可能包含其他机器的请求，不与本机用量相加。
- **预付余额**由用户通过 OpenAI 账单页和赠送额度页查看。公开管理接口没有提供可直接读取的实时余额。系统不会抓取网页 Cookie，也不会把预算差额显示为余额。

浏览器将管理密钥用带短期挑战值的 RSA-OAEP/SHA-256 加密后再提交。Client 使用独立用途派生密钥和 XChaCha20-Poly1305 保存到工作区的 `openai-admin/`，认证数据绑定供应商、凭据代次和推理密钥摘要。绑定文件不随工作区备份导出。仅固定的 OpenAI HTTPS 管理端点接收管理密钥，禁止重定向。推理、Share、调用日志、普通供应商字段和响应均不包含管理密钥。自动同步在未绑定时不访问上游。真实上游验收状态为 `live_pending`。

## Messages、Chat 与 Responses 兼容

- OAuth 将受支持的网页搜索版本统一为 `web_search`，同时处理 `additional_tools` 和工具选择器。保留联网开关、索引模式、搜索范围、位置和内容类型。无法表达的限制在生成前拒绝。历史搜索记录不会启用工具。命名空间只在当前声明能唯一定位时补齐，同名顶层声明优先，歧义需要客户端指定命名空间。

- Messages 通过 `web_search_20250305` 或 `web_search_20260209` 声明托管搜索。桥接按声明名称绑定强制选择，传递允许域和位置，请求来源并在 JSON、SSE 中还原工具名。普通函数可以使用 `web_search` 名称。一次声明多个托管搜索或指定无法执行的 `max_uses`、`blocked_domains`、`allowed_callers` 会在发送前返回 400。托管搜索需要调用者在该绑定上已获 Web Search 授权。
- Chat 的 `response_format.json_schema` 和 Messages 的 `output_config.format` 转成 Responses 的 `text.format`。保留显式 `strict: false`。Messages 缺省名称为 `structured_output`，缺省严格模式为 `true`。上游对子 schema 关键词的限制只应用在 schema 节点，业务属性名、默认值与示例按原样传递。
- Chat 的 `function` 和 `custom` 工具均可声明、选择和回传。出站工具名最长 64 个 ASCII 字符，按工具类型消除重名。返回客户端时用本次声明还原原名。自定义工具的 `input` 在 JSON 和流式增量中都是原始文本。工具结果带 ID 时可以跨消息引用未结束的调用。省略 ID 时，当前助手批次必须有唯一匹配项，否则返回 400。
- 显式 `/responses/compact` 保留调用方已有的 `prompt_cache_key`，缺省时不派生。顶层缓存提示的兼容策略沿用现有规则，协议转换不会递归移除工具参数中的同名键。
- 标准 Responses 的 `prompt_cache_key` 优先保留调用方提供的值。Server 为客户端会话生成的键绑定签名 Share、规范化调用人、Provider 运行配置、账号及授权代次。支持 `Session-Id`，稳定会话头优先于逐请求的 `x-client-request-id`。原生 WS 和 HTTP 回退使用同一规则。
- `gpt-6.2-sol` 冷启动输入模态为文本和图片。有效期内的绑定账号 manifest 可逐字段覆盖，包括明确声明的音频。缓存到期后使用冷启动值。
- 上游错误码 `subscription_sharing_usage_limit_exceeded` 对应账号用量窗口。上游 HTTP 400 或 429 都按 429 处理，用重置时间计算 `Retry-After` 并冷却绑定账号。SSE 已输出正文时保留已发内容，发送失败终态并记录 429。其他 Share 绑定同一账号时同样受到冷却。

## 换账号后继续对话

ChatGPT 登录和 OpenAI API Key 都支持这项处理。通过 HTTP 或 WebSocket 发送 Responses 请求时，如果当前账号明确拒绝旧推理记录，且还没有输出或用量，Client 先按零用量结清，再去掉带 `encrypted_content` 的 `reasoning` 项，用同一账号重试一次。消息、工具调用、结果、模型和 `prompt_cache_key` 都保留。Token 市场订单不重试。

成功后，Client 按 Share 和账号在内存中记住这些记录的 SHA-256 摘要。下一次直接跳过相同记录，响应头 `X-TokenSwitch-Removed-Reasoning` 表示跳过的条数。每组最多 4096 条，总共最多 65536 条。优先清除最久没用的记录。闲置满 24 小时后失效，重启后清空。

压缩历史（`compaction`）始终保留。如果去掉推理后仍打不开压缩历史或其他加密记录，Client 返回 HTTP 400 和 `conversation_history_unreadable`，请新开一段对话。

## 账号中心选择

`accounts.json` 持久化 `activeCodexOauthAccountId`。`GET /api/accounts` 的 `codexOauth` 字段和 Web 兼容命令 `auth_get_status` 的 `codex_oauth` 字段都返回以下状态：

| 状态 | 含义 | 账号中心 |
| --- | --- | --- |
| `unconfigured` | 没有 Codex OAuth 账号 | 无默认操作目标 |
| `ready` | 已解析出唯一活动账号 | quota 等独立账号操作使用该账号 |
| `needs_selection` | 存在多个账号但没有有效的显式选择 | 要求先选择账号中心操作目标 |

只有一个账号时，该账号自动成为账号中心操作目标，不要求额外写入选择。存在两个或更多账号时，管理员可在 Web 中选择账号中心目标，或调用：

```http
POST /api/accounts/codex/active
Content-Type: application/json

{"accountId":"<codex-oauth-account-id>"}
```

兼容命令 `auth_set_default_account` 的 Codex 分支执行同一操作。该选择不参与数据面路由，也不会改变任何 Provider Bundle 或 Share binding。

## 与 Provider 解耦

选择账号中心目标时，Server：

1. 验证目标账号存在且类型为 `codex_oauth`。
2. 只更新并持久化 `accounts.json` 中的 `activeCodexOauthAccountId`。
3. 不修改 `providers.json`、Provider revision、RuntimePlan 或 Share binding。
4. 不改变任何 Share binding 的执行身份。

数据面执行身份只能在 Provider Bundle 编辑器中通过账号绑定变更。Share 请求始终使用其 Bundle 已提交的账号，即使账号中心选择了另一个 Codex 账号也不会漂移。

## OpenAI 信任边界

- Device OAuth 与官方 CLI PKCE OAuth 共用 Server 登录状态机；远程管理保留官方 `http://localhost:1455/auth/callback`，只接受完整 callback URL 回传。
- OpenAI JWKS 固定为 `https://auth.openai.com/.well-known/jwks.json`，issuer 固定为 `https://auth.openai.com`。
- ID token audience 固定为官方 Codex client ID；access token audience 固定为 `https://api.openai.com/v1`。
- ID/access JWT 只接受 RS256，并校验 `kid`、issuer、audience、expiry 和 nbf；未知 `kid` 会刷新 JWKS 缓存后再判定。
- 身份合并必须同时得到非空 verified subject 和 verified `chatgpt_account_id`。subject 是本地 principal，workspace 只用于上游 `chatgpt-account-id`，二者不能互相替代。
- 同 subject 重新登录复用稳定派生的本地账号 ID；refresh 返回不同 subject 时 fail closed。
- authorize、token、quota、models、alpha search、inference、Images 和 WebSocket endpoint 固定为经审计的 OpenAI/ChatGPT 生产 origin，Provider 配置不能把 OAuth 凭据导向自定义 host。
- Server 不自动读取或写入宿主机用户的 `~/.codex/auth.json`。
- Codex CLI identity 优先采用有效的显式版本。自动模式在成功同步的稳定版缓存和内置 `0.177.1` 中采用较高的版本。后台只接受 OpenAI Codex GitHub latest release 中严格的三段稳定 semver，网络失败不阻断启动。

账号 token 使用共享的加密 `accounts.json` 持久化。控制面只返回凭据存在性、脱敏身份、状态和 quota，不返回 access token、refresh token、ID token、extra headers、profile 或 raw 上游载荷。

## Referral Provider 控制面

邀请能力位于 OpenAI OAuth Provider 配置页，不属于 Share 推理数据面。管理员调用 eligibility、send 或 tracking 时必须提交 Provider id 和当前 expected revision；Server 只解析该 Provider/Bundle 已提交的唯一 Codex OAuth 账号、身份代际和 verified workspace。

- 固定访问 ChatGPT consumer referral endpoint，默认 program/entrypoint 为 `codex_referral_consumer` / `persistent`。
- eligibility 返回的 offer、grant、发送/奖励容量、规则和确认要求是唯一权益依据。邀请奖励卡片优先显示各自的剩余次数，保留明确的 0。字段缺失时，只使用同类且完整的周期规则计算剩余次数。多个周期取最小值，最低为 0。
- `capacity_type=send` 只表示邀请次数，`reward` 表示奖励名额。缺少相应规则时提示 OpenAI 未提供次数。周期名称随界面语言显示，例如 `month` 显示为“本月”。奖励名额用尽不会禁止仍有发送次数的账号发送邀请。
- 每次最多发送 10 个规范化且去重的邮箱；响应体上限 1 MiB，并区分业务 403 与 Cloudflare HTML challenge。
- cookie client 按 Provider 绑定身份、identity generation 和 workspace 隔离且有界复用，不能跨账号共享。
- 首次 401 只强刷同一 Provider 账号并重读同一 expected revision 后重试一次；Provider 已变更、账号代际变化或 workspace 变化时直接冲突。

Referral 不读取账号中心 active account，不遍历账号，也不会创建 Share 或改变 Share binding。

## Banked Reset Provider 控制面

Banked Reset 与 Referral 是两套独立的 ChatGPT 能力。历史提交 `ed8d123` 删除的是旧 `/referrals/invite/eligibility`、`/wham/referrals/eligibility_rules`、`/wham/referrals/invite` 邀请流程；reset-credit 的查询与消费后来已经恢复，邀请能力则由上一节的 Provider-scoped consumer Referral 控制面替代。不得恢复旧 `codex_banked_reset_invite` 命令。

- quota refresh 并发查询 `/wham/usage?supports_rewardless_invites=true` 和 `/wham/rate-limit-reset-credits`，按 workspace 合并次数、明细、来源、fresh/stale 状态和最早到期时间。
- ChatGPT 后台查询/消费使用固定生产 origin、Bearer、`ChatGPT-Account-Id`、官方 Codex identity 配对，以及 `codex-1` beta、attach、fetch 和 priority 请求头。外部项目的 Desktop UA/TLS 模拟不进入 Server。
- Provider 卡片只从已缓存 quota 显示可用次数和最多三个到期倒计时，不发起额外查询，也不提供消费按钮。
- 手动消费只位于 Provider 编辑控制面并要求确认。fresh 完整明细存在时提交所选真实 `credit_id`；usage 报告 `availableCount > 0` 但明细不可用、stale 或缺真实 id 时省略 `credit_id`，由 OpenAI 选择可用 credit。
- 手动消费固定 Provider revision、账号、identity generation 和 verified workspace；进程锁、跨进程文件锁、同账号一次 401 refresh、原 redeem request id 复用和成功后的同账号强制 quota refresh 均保持不变。

Grok OAuth 没有对应的 Banked Reset credit 协议。TokenRouter 也明确标记 xAI 未开放 reset-credit 接口；Grok 的“重置”只表示 weekly/monthly billing period 及请求限流的 `resetsAt` 倒计时。Server 已将 weekly、monthly、credits、on-demand、prepaid 和 spending-limit quota 投影到通用 Provider footer，因此不能为 Grok 复用 OpenAI 的 `/rate-limit-reset-credits/consume`、按钮或 Share 自动消费策略。

### 到期前自动重置

在已保存的 OpenAI OAuth 供应商编辑页打开“账号运维”中的 Banked Reset。新账号和没有设置策略的账号默认在重置券到期前 **3 分钟**自动使用，即使额度还有剩余也会消耗一张真实重置券。默认策略由服务端执行，无需打开页面或点击保存。可调整为 1 到 10080 的整数分钟。重新开启或修改提前时间时需要确认。

同一账号、已验证用户和工作区的 Claude、Codex 入口以及关联 Share 共用策略。已保存的关闭状态和自定义提前时间优先。旧版创建时写入的初始占位记录（首次身份、无所有者、版本 0、3 分钟）采用新默认值。没有账号策略且已有自动重置规则的旧 Share 沿用原规则，即使分享暂时停用也不会额外启动定时任务。

普通令牌轮换保留设置。账号身份或工作区变更时关闭原定时策略，需重新开启。删除后重新添加会按新账号处理，旧策略和在途任务不会继承。至少一个已启用的供应商须明确绑定该账号。停用全部绑定、需要重新登录、凭据持久化异常时暂停执行。

服务运行期间，无需活跃 Share、用户请求或额度耗尽。调度器复用正常配额快照，在无明细时查询绑定账号，正常每 30 分钟补查。每 30 秒的本地检查不固定请求上游。默认到期前 5 分钟预检，前 3 分钟进入执行窗口。自定义提前时间时在执行前 2 分钟预检，最迟在到期前 5 分钟预检。启动时已进入窗口会立即补查。调度按最早截止时间排序，最多并行检查 4 个账号。

- 优先读取 `consumable_until` 或 `consumableUntil`，缺失时兼容 `expires_at`、`expiresAt`、`expire_at` 和 `expireAt`。归一化后的 `expiresAt` 供界面、Share 摘要和选券共用。同一时间的别名冲突、时间无效或已到期均不自动消费。
- 在进程锁和账号文件锁内重新查询上游。只允许当前工作区完整、新鲜的 `available`、`codex_rate_limits` 且有真实 ID 的券。每轮只用一张，先选最早截止的券。手动或自动确认后 3 分钟内不会再自动兑换。只有手动确认可让上游选券。
- 使用既有兑换账本先落盘再发送。401 仅允许原身份刷新一次并复用已落盘的请求 ID，自动路径重新核实同一张券。超时、断网、无法确认的回执或未完成的发送阻止后续兑换，进入历史兑换对账。明确拒绝会记账并刷新。确认后强制刷新原账号，失败时先重查额度，重启后可从已确认的回执与配额采样时间恢复。跟随账号重置周期的 Share 沿用既有周期投影，独立美元和 Token 额度不变。
- 管理命令 `get_codex_banked_reset_policy`、`set_codex_banked_reset_policy` 均要求管理员会话和已保存的 `providerId`、`expectedRevision`。保存另核对 `accountId`、`workspaceId`、`identity`、`policyRevision`。控制面显示预计执行或检查时间、最近兑换和待核对状态。显示的时间是计划值，实际执行取决于服务运行状态和上游明细。

## Provider 与账号固定

一次 Share 请求按以下顺序解析执行身份：

1. 校验 Router ingress 签名，从 Share 身份解析唯一的 Codex Surface。
2. 编译后的 RuntimePlan 必须与已提交的 Provider revision、类型和账号身份代际一致。
3. 对 `codex_oauth` Driver，解析 Provider Bundle 明确绑定的账号。
4. 检查账号登录、cooldown、quota 和并发状态，并获取该账号的 in-flight lease。
5. 对即将过期的 token 执行同账号 refresh，再物化 Authorization、workspace 和 Codex CLI identity headers。

Share 不存在、没有 Codex binding、Surface 已禁用、绑定过期、账号需要重登、处于 cooldown、quota 耗尽或并发饱和时，请求直接失败。系统不会查询另一个 Codex Provider 或账号。账号中心是否选择 active account 不影响该判定。

models manifest、alpha search、Provider 网络测试、模型发现、Images、HTTP、SSE、WebSocket 和 WS 到 HTTP fallback 使用同一 Bundle 绑定账号规则。账号中心 quota refresh 可独立使用 active account；credential persistence degraded 时，需要 OAuth 凭据的出站操作在网络前返回 `503`。

`/v1/models?client_version=...` 的 Codex manifest 由 Router 签名 Share 选择绑定账号。私有真实验收会额外发送 `expectedShareId`、`expectedProviderId`；Server 在任何上游 manifest 请求前，将它们与签名 Share 和实际选中的 Provider 比较，不一致返回冲突。普通 Codex 客户端无需发送这两个可选的验收作用域参数；它们不会转发给 OpenAI，也不能替代 Router 签名。

`gpt_6_astra` 与 `ws_prewarm` 私有验收中的前置普通 `/v1/models?app=codex` 目录也携带同一对预期 Share/Provider 参数，并要求恰好一次目录请求。普通 `providerId` 查询不决定 Server 选择的 Provider；目录作用域与绑定账号 manifest 必须分别核对。公开 [OpenAI Docs 的 List models](https://developers.openai.com/api/reference/resources/models/methods/list) 只定义平台模型列表信息，不能代替此处的 Router Share 绑定或 ChatGPT 订阅账号真实 entitlement。

## Share 执行策略

Bundle Share 和单 Provider Share 均保留以下执行策略。

- `allowPersonalCredits`：正常 Codex 使用窗口耗尽时，仅当固定账号存在可用 personal credits 且未达到 overage limit，当前 Share 才继续可用。其他 Share 不继承该开关。
- `autoConsumeBankedReset` 仅在升级前已有账号的 `inherit_share` 模式生效。保留旧 Share 的显式授权，真实用量请求可触发同一套实时校验。模型目录、输入计数和媒体读取不触发兑换。
- `bankedResetExpiryLeadMinutes` 仅供旧 Share 路径使用，范围 10 到 10080 分钟，默认 60。
- `previousResponseCacheEnabled`：只为当前 Share 和签名用户展开可重放的工具上下文。新建 Share 默认开启，缺少该字段的旧记录保持关闭。编辑页不显示此项，可通过 Share 接口修改。

账号设为 `before_expiry` 时，只有独立调度可以自动兑换。明确关闭会保存 `disabled`，阻止全部自动入口。两者均覆盖旧 Share 设置，手动入口继续保留。三种入口共用账号进程锁、`<config-dir>/.codex-banked-reset-locks/` 文件锁及按额度来源和券指纹去重的账本。旧 Share 在发送前还要复核 Share 版本、绑定和运行时指纹。

模型容量类 429 只为当前 Share 的 `(share, runtime fingerprint, lowercase model)` 写入五分钟 cooldown；明确 `usage_limit_reached` 或已耗尽的 Codex window 仍标记固定账号级 cooldown。模型 cooldown 不切模型，账号 cooldown 不换号，两者都不触发 Provider failover。

## Responses 出站协议

官方 OAuth 的 `POST /v1/responses/compact` 仍保留下游公开路由，但上游 transport 已统一为普通 `/responses`：Server 将 input 规范为数组，去重 direct input-level trigger，并把唯一的 `{"type":"compaction_trigger"}` 放在最后，同时强制 `stream=true`、`store=false` 并补齐 `reasoning.encrypted_content`。Server 消费完整上游 SSE 后向 compact 调用方返回一个 JSON response；`response.output_item.done` 可回补终态的空 output，failed、缺终态、超限、解析错误和断流都按协议失败。普通 `/responses` 自带 trigger 时只规范顺序，绝不再改道到 `/responses/compact`。非官方 Responses Provider 继续使用自身声明的 compact endpoint。

最终 HTTP sanitizer 只删除顶层精确 `type=response.create`，不会触碰 input/content/tool 中的嵌套 `type`。工具 schema walker 会递归删除 schema 内的 `type:null`，覆盖 `properties`、`items`、`$defs`/`definitions`、dependent schemas 和组合器，并同样处理 Responses Lite 的 `input[].type=additional_tools`；function 根 schema 缺 type 时补为 object。`collaboration.*` 保留工具在任何 sanitizer 前即跳过，保证声明原样透传。

Codex OAuth 的非 Lite 请求在最终顶层 `tools` 为空或缺失时删除 `parallel_tool_calls`；有非空顶层工具时保留客户端设置。Responses Lite 是独立例外：只要最终模型能力门控保留 Lite 信号，无论顶层工具是否存在、是否只有 `input[].additional_tools`，或图片工具清洗后是否为空，都显式发送 `parallel_tool_calls=false`，并设置 `reasoning.context=all_turns`。此规则在普通 Responses、Compact、原生 WebSocket 和 WS→HTTP fallback 的最终准备路径生效；Account extra header 不能覆盖代理管理的 Lite header。明确不支持 Lite 的最终模型保持非 Lite 清理规则，代理不注入 Lite body 约束，也不转发 Lite header/WS marker。

Responses Lite 请求信号在模型 policy 完成后，以最终映射模型的 manifest `use_responses_lite` 能力门控。明确不支持时同时删除 HTTP header 和 WS metadata marker，且不执行 Lite body mutation；明确支持时保留；未知模型保持兼容透传。内置快照中 `gpt-6-astra`、Sol/Terra/Luna 和 `codex-auto-review` 支持 Lite，5.5/5.4/5.4-mini/5.3 Codex Spark/5.2 不支持；实时 manifest 的明确值逐字段优先，且绑定 Account identity generation，内置项不代表当前账号 entitlement。

`gpt-6-astra` 在冷启动目录中声明 text/image、`max` reasoning、priority 与 Responses Lite 兼容能力。结构化输出的字符串 `minLength` / `maxLength` 只在最终模型为 Astra、最终传输为原生 WebSocket 且 Lite 已启用时保留；HTTP、WS→HTTP fallback、非 Lite 和其他模型继续删除这些约束。该例外不作用于工具参数 schema。

Codex 429 继续按证据决定作用域：`usage_limit_reached` 或已耗尽的 5h/7d 窗口冷却当前 Account；缺少账号额度证据的 model-capacity/模型限流只冷却 Share/runtime/model。`tokenswitch_codex_rate_limit_scope_total` 以有界标签记录作用域、原因、证据与 `gpt_6_astra|other` 模型族。当前没有证据证明 Astra 的 `usage_limit_reached` 是独立额度，因此不会改为模型级，也不接入已被参考项目回退的 Prism 旁路。

已有 `x-codex-turn-metadata` 和 body `client_metadata` 会在 HTTP、同账号 401 replay、原生 WebSocket、WS→HTTP fallback 与 Dedicated Images 的最终出站点统一清洗：workspace path 变为 account/auth-generation/workspace/runtime 分域的稳定占位符，remote URL 集合删除，非空 commit hash 变为稳定 40 位十六进制占位值。清洗幂等，不凭空新增客户端未携带的身份字段；malformed 或超过 32 KiB 的可选 turn metadata header 直接丢弃且不回显原文。

`x-codex-routing-hint` 是 Server 独占的可回滚 HTTP 行为。默认关闭；开启后只从最终 body 合成最终模型，已验证 `service_tier=priority` 时追加 `;tier=priority`。客户端值会被删除，Account extra header 同名值会被拒绝。WebSocket handshake 在首个 turn 最终模型未知且连接可复用，因此始终删除该 header，避免发送 stale hint。

### 音频与可选的客户端视频

Chat 的用户消息可携带 `input_audio.data` 和 `input_audio.format`（wav 或 mp3）。Responses 接受内联 `audio_url`，支持 WAV、MPEG、MP4、Ogg、WebM 和 PCM。PCM 还要给出 `format.type=audio/pcm` 和 8000 至 48000 的整数 `sample_rate`。单条数据地址最长 50 MiB，合计解码上限 64 MiB，同时受请求内存预算限制。远端 URL、无归属文件 ID、非法编码或模型明确禁用音频时在发网前拒绝。函数结果中有明确类型的内容块也参与校验。

`TOKENSWITCH_CODEX_CLIENT_VIDEO=1` 可启用实验性的 OAuth 客户端视频理解，默认关闭。限原生 HTTP Responses、`gpt-6.3-astra`、`store:false` 和完整历史。只接受一个 `{"type":"video_read","execution":"client"}` 工具及用户消息内一个 `input_video_reference`，包含 `execution:"client"` 与本地句柄 `video_id`。首次向客户端请求元数据，第二轮请求取帧，第三轮将客户端回传的图片交给模型。每轮分别授权和计量。只接受带时间戳的内联 JPEG/PNG，最多 12 帧、解码共 16 MiB。Server 不打开本地路径、不下载视频、不处理音轨，也不通过父 ID 缓存帧。客户端须实现这套协议。公开 API 的视频理解保留原有权限与计量路径。

## Previous Response 续传

ChatGPT OAuth 在 `store:false` 下依赖产出父响应的上游连接。三种入口分别处理有效的 `previous_response_id`。

- **原生 WebSocket** 每轮照常检查绑定、权限、额度和模型。仅当当前连接或相同池键的空闲连接仍存活、未超龄，且父 ID 精确匹配其最近一次成功的 `response.completed` 时，才原样发送父 ID 和增量输入。两轮实际发送的模型必须一致。上游回报的模型名只用于审计，日期别名和其他回报名均不影响续链或计费。Share、用户、Provider、runtime、账号实例、凭据代次和 workspace 也必须一致。此路径无需启用工具缓存，既不拼接工具快照，也不新建连接或回退 HTTP。新一轮写入会使旧父 ID 失效。失败、未完成、取消、中断及无法确认历史的 steer 后继轮均不提供新父 ID。客户端自发的 `generate:false` 预热成功完成后，也可用该父 ID 发送空数组或用户增量。预热不回退 HTTP 生成。图片私有预热恢复优先，未接管时按原生规则判定。私有保存和改写历史的 Chat 桥接仍需通过各自的私有恢复检查。
- **Router WebSocket 转发的 POST** 由供应商开关“复用到 OpenAI 的 WebSocket”决定是否桥接上游 WS，默认关闭。关闭时即使已有工具快照，带父 ID 的请求仍返回 HTTP 409，无父 ID 时沿用原 HTTP 流程。
- **普通 HTTP POST** 保留工具快照兼容。启用 Share 续传缓存后，在最终清洗前展开快照并移除父 ID。快照不含用户问题、助手消息或推理，不能还原完整对话。需要完整上下文的客户端应每轮发送完整历史。官方 Codex CLI 走 HTTP 时即如此，不受影响。

OpenAI OAuth 供应商的功能开关中有两项与此相关：

| 开关 | 字段 | 默认 | 作用 |
| --- | --- | --- | --- |
| Responses WebSocket | `codexWebsocketEnabled` | 开 | 是否接受 WebSocket 请求。关闭时，原生 WS 和 Router 转来的 WS 轮次均返回 426 |
| 复用到 OpenAI 的 WebSocket | `codexUpstreamWebsocketEnabled` | 关 | 经 Router 的 WS 会话在 Client 与 OpenAI 之间是否也复用同一条 WebSocket。关闭时这一段走 HTTP |

“复用到 OpenAI 的 WebSocket”从属于前者。前者关闭时它不生效，已保存的值保留。保存后从下一轮请求起生效，无需重启。开启会改变绑定指纹，按该绑定批准的工具授权需要重新确认，关回后恢复原指纹。真实上游状态为 `live_pending`。

桥接仅匹配已绑定 Share 的 `oauth.openai_codex`、上述两项均开启、带 `x-tokenswitch-responses-websocket: 1` 的签名 `POST /v1/responses`。Token Market、compact 和普通请求沿用原路径。协商了会话签名的 Router 可以省略用户提供的会话键，此时 Client 用该连接的私有作用域生成键。旧版无可用会话键时，完整请求继续走 HTTP，带父 ID 返回 409。

每个 POST 对应一个 `response.create`，使用该轮 Router 请求号重新准入、计量和结算。上游按原生规则从空闲池选取连接，两个下游连接即使声明同一个 session 也有各自的连接归属。逐轮状态通过帧内 `client_metadata` 传递。此路径不做 HTTP 自动上下文压缩。只有能独立执行的请求在可能写出前才允许桥内 HTTP 回退。上游以 404、405 或 426 拒绝 WebSocket 握手时同样改走 HTTP。

上游事件先由 Client 读取账号额度，再按 SSE 的可见事件闭集交给调用者。被过滤的事件不算首个事件，也不触发响应头。

错误按 HTTP 路径的规则交付。向客户端发出首个事件前，限流、计费、容量、父 ID 失效，以及带 4xx/5xx `status` 的 `type:error` 帧转为相应 HTTP 状态。`context_length_exceeded`、`invalid_prompt`、`cyber_policy` 等其余 `response.failed` 始终作为 SSE 终态原样交付，保留错误码。`response.created` 等生命周期事件最多扣留约 40 ms，随后发出响应头和这些事件，不等待首个文本。放行后的失败只以 SSE 终态结束，不再重试。首内容截止时间不因放行而延长。改走 HTTP 回退后只返回回退请求的错误，不返回先前的握手错误。

#### 签名会话和中断

Router 通过已认证的健康检查协商 `x-tokenswitch-internal-responses-session: v1`。握手后的每次真实生成均附带 V2 签名覆盖的 `responsesSession`。连接号、安装、Share、调用者、路由代次和进程共同隔离会话。每次生成使用新的请求号和递增轮号。正在释放的会话最多等待 250 ms，随后重新检查。缺失父响应时返回 409，调用方须去掉父 ID 并传完整历史。关闭、切换或重启后同样适用。不会把不确定是否送达的请求透明重放到其他账号。

同一条物理连接最多有一个活动轮次。取用时排除残留业务消息、未完成的分片、读写任务退出和超龄连接。空闲达到 30 秒时发送随机 Ping，最多等 5 秒匹配 Pong。热连接省去这次往返。握手失败的冷却只在同一下游连接和握手身份内生效。默认空闲 5 分钟，最大寿命 55 分钟，定时清理间隔 15 秒。空闲池容量 0 时不保留连接。Router 桥从拨号到释放都受 `TOKENSWITCH_CODEX_WS_MAX_CONNECTIONS` 约束，默认 128，单账号或单 Share 各最多一半，单用户最多四分之一，均向上取整。优先清理没有可用父响应的空闲连接。每轮准入与实际结算继续由现有账本处理。

只向模型声明私有生图函数且没有改变输出历史时，普通回答仍可登记原生父响应。带父 ID 的新用户文本需要重新核对权限、价格、工具和模型。只含函数结果的增量不会触发自动生图。调用者显式设置 `max_tool_calls` 时不添加私有生图函数。计费层为继承工具加上的默认上限会保留在上游帧和计量输入里，不影响判断调用者是否允许自动生图。实际调用或合成保存步骤走单独的私有恢复逻辑，受原有 512 KiB、时效、绑定和一次性限制。丢失状态后不以合成 ID 请求上游。

活动轮次允许单独签名的 `POST /_share-router/responses/interrupt`。它只向原有写队列递交匹配当前响应 ID 的 `discard_partial_items`，不占生成名额。中断确认经控制响应返回，生成终态经原 SSE 返回。真实终态先到时，确认仍未决的连接不得复用。确认超时按 30 秒上限处理。控制请求、WebSocket Ping/Pong 和 Router 本地预热都不产生额外推理。上游 HTTP 回退不能承诺中断已执行。

文本保活从首事件提交后开始。用量在发送终态前结算。发送终态前最多等待两秒让桥退出并归还或关闭连接，超时仍交付终态，只影响该连接能否复用。`tokenswitch_codex_ws_turn_total` 的 `result` 区分 `full_request`、`native_continuation`、`continuation_unavailable`、`http_fallback` 和 `exit_timeout`。其中前两项只计写入尝试。`handshake`、`create_written`、`terminal`、`completed` 分别统计拨号、写成功、终态和成功完成。`ws_new`、`ws_reused` 和 `ws_delta` 区分新连接、完整输入复用和增量续接。`tokenswitch_codex_ws_phase_seconds` 按 `headers`、`settlement`、`release` 分开测量 Client 内部耗时。诊断标签均为固定枚举。

无法续链时返回 `previous_response_not_found`，参数为 `previous_response_id`。原生 WS 返回同轮 409 错误帧，客户端可在同一下游连接移除父 ID 并带完整历史重发。身份或策略变化可能要求重连。真实上游验证状态为 `live_pending`。

以下规则适用于工具快照和私有工具恢复。

- namespace 为 Share id、规范化签名 principal、Provider id/revision、RuntimePlan fingerprint、Account id/进程内实例/身份与刷新代次、凭据摘要、verified workspace 和 response id；缺 principal 时禁用，不创建匿名共享空间。同 workspace 下更换账号或同代次直接变更凭据不会复用旧工具上下文；摘要不保留明文凭据。
- `previous_response_id` 是不透明身份，读取时保留客户端原文；缓存键只接受非空、长度至多 512 字节且无首尾空白的精确 ID，不把 `" resp"` 与 `"resp"` 合并。上游返回的 ID 也不裁剪后入库。空白、超长或类型错误的 ID 会在生成前被拒绝。
- HTTP 在最终 OAuth Authorization 确定后复核作用域：已注入历史上下文而身份漂移时发网前返回 409；不依赖旧上下文的成功请求只在最终凭据作用域写入。WebSocket 每轮核对连接 Authorization 与当前账号，不一致时要求重连。
- 只缓存带非空 `call_id` 的工具调用与结果，删除上游条目 `id`。`function_call_output` 如果只有非空 `name` 并且省略 `call_id`，会原样转发，不参与配对或缓存。消息、推理、`encrypted_content`、图片和网页搜索内容均不缓存。
- 字符串输入转换为用户消息，原文保留。工具历史完整重合时只保留一份。部分重放、同一 ID 对应不同调用、重复项、结果在调用之前或缺少配对时，Server 要求客户端重新发送完整历史。
- 普通 HTTP 请求携带有效的父 ID 时，只有能恢复对应作用域的工具快照才会继续。缓存未启用、过期、跨身份、仅有文本历史或恢复冲突时，返回 HTTP 409 或同轮 WebSocket 错误帧，错误码为 `previous_response_not_found`，参数为 `previous_response_id`。客户端应移除父 ID 后带完整历史重发。
- 工具 `call_id` 同样是不透明身份：只用裁剪结果判断是否全空，缓存、注入、判重和缺历史判断均保留原始字节；`" call-a "` 与 `"call-a"` 不合并。工具结果还须匹配对应调用类型，单有相同 ID 的另一种工具调用不构成可续链的配对。`tool_search_output` 与兼容的 `tool_search_call_output` 都只匹配 `tool_search_call`；带 `previous_response_id` 却缺历史调用时，两种结果在快照恢复时均按 409 失败关闭。
- HTTP 非流聚合、SSE、WebSocket 和 WS 到 HTTP fallback 共用快照写入规则；只有 completed 写入，failed/incomplete/error 清空当前轮状态。
- TTL 为 10 分钟；单条最多 8 MiB、200 items，全进程最多 64 MiB、2000 条，并按最近最少使用淘汰。expired、按条目/字节淘汰和 oversized/item-limit 拒绝会留下最多 2 分钟、全进程最多 4000 个且带完整 scope 的 tombstone；Prometheus 同时发布 current/high-water entries/bytes、tombstone、hit/miss/expiry/eviction/rejection 和 required-context-unavailable 统计。

该缓存只弥补 ChatGPT OAuth `store=false` 下的工具续传，不保存完整对话，也不能跨 Share、用户、runtime、账号 workspace 或重绑后的 Provider 使用。

同一请求内可用 `item_reference.id` 指向在先且唯一的 `additional_tools.id`。ID 为 `at_` 加 UUID，HTTP 同步去除两处 UUID 的连字符，WebSocket 保留原值。重复、前向或无归属的工具引用会被拒绝。此能力限 OAuth。固定 API Key 仍要求完整历史。

## HTTP、SSE 与 Images

- Responses/Chat 请求先执行 Codex body sanitizer、model capability 和官方 CLI identity contract。最终出站契约始终覆盖为 `store=false`，OpenAI OAuth Responses（包括 compact body-signal）上游始终使用 `stream=true`，不信任 Claude/Codex/Gemini 入站适配器或客户端传入的这两个字段。
- 客户端 `stream=true` 时继续得到协议转换后的 SSE；客户端 `stream=false` 时，Server 增量消费同一上游 SSE，在收到合法终止事件后聚合为单个 Responses JSON 文档。终止事件中的 usage 同时写入本地日志和 Router 同步；解析错误、缺终止事件、上游失败、超时或断流也各自写入一条终态日志并完成 Share/Provider outcome 收尾，不把“上游必须流”误报成“客户端请求了流”。
- 供应商的 `codexServiceTier` 控制服务档位，缺省时兼容旧的 `codexFastMode`。标准档使用上游常规处理。优先档在模型明确支持时发送 `priority`，否则按标准处理。超快档要求模型明确支持 `ultrafast`，不满足时拒绝请求。美元限额下超快档使用独立价格。管理员选择“按请求透传”后，`passthrough` 才会读取请求顶层的 `service_tier` 或 `serviceTier`。缺省、`auto` 和 `default` 使用标准档。其他档位需要当前账号的有效清单明确支持，美元限额下还必须能按该模型和档位计价。缺少支持或价格时会在发送前拒绝。历史 `configuration_update` 无权修改档位。Token Market 继续使用标准档。
- 推理等级仍由客户端选择，OpenAI `reasoning.effort`/`reasoning_effort`、Claude `output_config.effort`/`thinking.effort` 和 Gemini `generationConfig.thinkingConfig.thinkingLevel` 的显式值均记录为 requested effort，转换后的最终出站值记录为 effective effort；`low`、`medium`、`high`、`xhigh`、`max` 保持不变，`ultra` 与 `persistent` 按本文开头的档位规则转换。
- 原生 Responses 透传请求显式使用 `reasoning.effort=none` 时，只有在已经核对 Share 授权、绑定、模型过滤和有效账号清单后，才会提前拒绝确认不支持的请求。续轮、配置更新和固定模型等情况走最终出站校验。不会自动改成 `low`。五分钟能力清单在剩余 30 秒内收到请求时尝试后台更新，刷新失败继续受原有过期和冷却时间限制。
- 首次 401 只允许对原账号强制 refresh 一次，再以同一 Provider、账号、workspace、session 和请求 body 重放。
- 第二次 401、429、403、5xx、网络错误或流内错误都不能切换 Provider/账号。
- `server_is_overloaded` / `slow_down` 是请求级容量降载，不是账号故障。HTTP SSE、下游非流聚合、Images 和 WS→HTTP fallback 在尚未向下游提交业务输出时，允许对同一 binding 做有界重试（最多再发两次，含短抖动，仍受总 retry 预算约束）。Share pin 禁止换号，但不禁止这条同账号重试。重试成功不得留下第一次失败的 Provider outcome；用尽后也不得因此写入账号 cooldown。
- 原生 Codex Responses SSE 收到完整启动事件后，最多再等待约 40 毫秒以识别可恢复的早期错误。实际内容或终态先到就立即处理。启动事件一旦放行，后续错误只在流内报告。首段时间保存在流状态中，在正常结束、取消或断开时随用量和上游模型证据一起落盘。原有首段超时、准入和终态结算不变。
- 已向下游提交业务输出后绝不透明重放完整生成。此时把 `server_is_overloaded` / `slow_down` 改写为客户端可退避的 `server_error`，保留原始 message；`rate_limit_exceeded` 与 `invalid_request` 不改码、不走容量重试。
- `TOKENSWITCH_PROXY_SEMANTIC_GUARD_ENABLED=0` 时没有生命周期缓冲，无法静默重试，只做已写出帧的错误码改写。
- 启动期 `response.content_part.added` / `response.output_item.added` 只有在已知文本 part 真正为空时才按 Lifecycle 缓冲：`text` 为空且 `annotations`、`logprobs` 均缺失或为空数组；非空引用、logprobs 或未知 part 字段视为 Business。可缓冲的 message/reasoning/function_call/custom_tool_call 输出项本身也只接受各自已知的身份、状态及空内容字段；未知 item 字段或非字符串身份元数据视为 Business，立即关闭透明恢复窗口。正常空数组公告仍保留兼容；HTTP JSON/SSE、WebSocket 和 WS→HTTP fallback 复用同一分类器。官方 [Responses 类型参考](https://developers.openai.com/api/reference/resources/responses) 列出 `output_text.annotations`；这不证明私有 Codex 订阅实际会发该组合。
- Token 换票 / refresh / Device 流使用与推理同源的官方 `originator` + User-Agent，凭据面不发 `version` 头。推理面继续配对 `originator` / User-Agent / `version`。关闭版本同步后，管理员可通过有效的显式版本控制后续升级。
- 非流式 `response.failed` 和 SSE semantic failure 会保留 OpenAI 错误语义；容量降载的改码是唯一例外。
- Responses Lite、custom/freeform tool、`tool_search`、usage 四桶和 `response.completed.output` 恢复使用同一执行身份：空 output 可按已完成项的索引顺序重建，索引缺失项另行追加；非空 output 保持终态字段权威，只用相同索引的 `response.output_item.done.item.id` 补缺失、`null` 或空白 ID，不覆盖已有 ID、工具参数和其他内容。HTTP SSE、下游非流聚合与 WebSocket 采用相同规则。
- 普通 Responses HTTP/SSE、下游非流聚合、Dedicated Images 和 WS→HTTP fallback 共用有界增量 transport decoder：支持任意 chunk 边界、LF/CRLF/单 CR、多行 `data` 与 EOF tail，业务载荷必须是 UTF-8 JSON object。只丢弃 comment、无 data 控制帧、精确 `ping`/`keepalive`、仅含对应 `type` 的 JSON liveness，以及 `type=keepalive` 且只额外含非负 `u64` 整数 `sequence_number` 的 JSON 心跳；SSE `event` 与 JSON `type` 必须匹配，重复顶层键不能伪装为心跳。HTML、普通文本、JSON scalar/array、冲突 liveness 和其他坏 payload 均 fail closed；无 `event` 的未知 JSON 不被当作心跳静默丢弃，而继续交给业务语义检查。下游 Responses SSE 被重编码为单行 JSON data 的 canonical event，并固定使用 `text/event-stream; charset=utf-8`、`no-store/no-transform`、`X-Accel-Buffering: no` 与 `nosniff`。
- `response.completed`、`response.failed` 和 `response.incomplete` 是 Responses 终态；`[DONE]` 与非标准 `response.done` 都不能单独证明成功。提交后协议故障使用合法 `response.failed` 帧和 `upstream_stream_protocol_error`，不再追加 `[DONE]`；usage 记录 `protocol_error`，而不是把坏 SSE 伪装成普通断流。
- Codex OAuth 普通 Responses 的 HTTP 与原生 WS 出站 `include` 只包含必需的 `reasoning.encrypted_content`，以及客户端在数组中显式请求时的 `web_search_call.action.sources`。其他或畸形值不会透传，重复项合并；不会仅因声明 `web_search` 工具就自动请求来源。该边界不改变独立 Images 和 compact 请求。
- 普通 HTTP Responses 上游 SSE 若先发 `error` 帧再发 `response.completed` 或 `response.incomplete`，流式语义检查以先到错误为失败终态，非流聚合也拒绝把该序列汇成正常 JSON；原错误码和消息保留用于内部失败分类，公开容量拒绝码仍按既有策略映射为 `server_error`。单独 `error` 后 EOF、`[DONE]` 或后续 `response.failed` 仍走既有失败路径；没有先到错误的正常 `response.incomplete` 保持未完成终态。这是本地冲突终态门禁，不推断厂商真实会发送该序列。
- `response.completed` 若显式携带 `response.status`，其值必须为 `completed`；`incomplete`、其他状态及非字符串值均为矛盾终态，在 JSON/SSE 语义提交前按协议错误拒绝。缺少 status 的既有兼容响应仍按完成事件处理；直接分类器也不会把显式矛盾状态判成成功。
- 同一已解码上游批次内，终态后最多接受一个可选 `[DONE]`；重复结束标记会在转发或非流聚合前判为协议错误，不把两个 `[DONE]` 都传给下游。流式转发在确认终态后主动结束并取消上游 body，因此此检查不宣称观察到随后才到达的批次，也不要求上游必须发送 `[DONE]`。官方 OpenAI Docs 的 [Responses streaming 指南](https://developers.openai.com/api/docs/guides/streaming-responses) 以 `response.completed` 作为成功完成事件；`[DONE]` 是此处的兼容性尾标记，不是成功依据。
- 同一已解码上游批次内，`response.completed` 等首个终态之后若又出现完成、失败、不完整或错误帧，流式检查和非流聚合均按本地协议错误失败；不会把先成功后失败的矛盾批次记为成功。普通后置 JSON 与单个可选 `[DONE]` 仍沿用既有处理。流式转发可能在首批终态后取消上游 body，因此此门槛只承诺已解码批次内的一致性，不声称能观察后续网络批次；离线反例也不能证明真实订阅账号权益。
- 首事件 timeout 是每次实际上游尝试从发送请求之前开始的一次绝对预算，HTTP headers、lifecycle 和 liveness 都不重置。首个业务或终态事件之后才切换到 business-idle 预算。OAuth refresh 属于请求准备，使用独立 30 秒有界 singleflight，不消耗首事件预算。原账号首次 401 强刷后重放时会为这次新尝试创建一份完整的新预算，但仍不得更换账号或 Provider。
- 普通 Responses SSE 未收完的事件最多缓冲 2 MiB，完整事件上限为 128 MiB。Codex 对话生图在接收原生图片响应或兼容生图驱动的 HTTP 响应时，额外允许缓冲 32 MiB 图片经 Base64 编码后的数据。缓冲仍受进程事件上限和请求内存预算约束。兼容对话生图单张图片解码后最多 20 MiB。专用 Images 接口沿用独立的累计上限。
- 普通文本 SSE 只在首个业务或终态事件已经提交后启动 `: keepalive`，默认 15 秒；首包前不发 comment。心跳有独立下游时钟，不推进上游 first-event/idle deadline，因而不会把真实上游静默伪装成健康流。`TOKENSWITCH_CODEX_RESPONSES_KEEPALIVE_MS=0` 可关闭，非零值限制为 5 到 60 秒。
- `TOKENSWITCH_CODEX_RESPONSES_SSE_NORMALIZER_ENABLED=0` 仅用于事故回滚，默认必须开启。`TOKENSWITCH_OUTBOUND_HTTP2_KEEPALIVE_ENABLED=1` 可实验性启用活动 HTTP/2 连接的协议级 PING，默认关闭；interval/timeout 默认 45/20 秒并分别限制为 10..300 秒与 5..60 秒。它不替代 Responses 业务首事件、idle 和 terminal 判定。
- Images generation/edit 使用固定 Codex bridge、身份头和 body 上限；401 重放后仍返回原始上游错误 body，不用另一个账号掩盖错误。
- models manifest 与 alpha search 只访问固定 ChatGPT Codex endpoint，并采用同账号一次 401 refresh 边界。

下游流式请求先创建 `usageState=pending` 的日志；终止后更新为 `observed`、`missing`、`parse_error` 或 `interrupted`，并递增 `usageRevision`。下游非流但上游被强制为 SSE 的请求直接创建一条同语义的终态日志。显式观测到的全零 usage 仍是 `observed`，与未收到 usage 严格区分。Router 只接受同一 `requestId` 的相同或更高 revision，避免迟到的 pending 覆盖终态。

### 空终态与断线用量

在未交付正文、输出数组为空、输出 Token 是整数零、没有明确停止原因或其他错误的情况下，将异常 `incomplete` 记为 `empty_incomplete_response`。保留原 ID 和用量。普通 JSON 返回 502，流式通过失败终态报告。主动中断、内容过滤和达到 Token 上限仍按其原始停止原因处理。

`TOKENSWITCH_OPENAI_DISCONNECT_RECEIPT=1` 可在 HTTP 客户端断开后继续读取已经开始的原响应，默认关闭。流式最多再读 5 秒或 2 MiB，非流式在已开始读取 2xx 响应体后最多再等 30 秒。两类共用 8 个并发槽并受原请求限制。保留 `client_cancelled` 和原账单，不向上游重发。进程关闭、容量不足或缺失可信回执时沿用原有中断与缺失证据策略。

### Responses 兼容与诊断边界

- 工具和 response-format schema 的清洗只发生在 schema-aware 节点。活动 `\p{}`、`\P{}` 与 octal NUL `\0` pattern 会被删除；偶数反斜线、文本 `\u005c0`、合法 `\x00`、description/default/enum 中的同名内容原样保留。`/text/format/schema` 与 `/text/format/json_schema/schema` 共用同一有界归一化：composition branch 只裁剪不可见的 required key，纯 object 在完全没有字段来源时才删除 orphan required，`$ref`/`$dynamicRef` 节点保持 opaque。
- Codex OAuth 最终 sanitizer 只删除 `input[*]` item 顶层的 `internal_chat_message_metadata_passthrough`、`author`、`recipient`、`prompt_cache_breakpoint`，以及协议定义的 `content[*]`/`output[*]` part 上的 `prompt_cache_breakpoint`。普通嵌套 JSON、文本、arguments、字符串 output、顺序和顶层非 input 数据不会递归改写；Responses、Compact、WebSocket 与 WS→HTTP fallback 使用同一规则。
- SSE framing 同时校验 declared `event` 与 JSON payload `type`。标准客户端只接收公开 Responses 事件闭集；通过官方 Codex identity 识别的原生客户端也只额外接收 `codex.response.metadata`。`responsesapi.*`、`codex.rate_limits`、其他私有/未知 `codex.*` 与任一名字不一致的伪装帧均被过滤，公开 error/terminal 仍保留。交给原生客户端的 `codex.response.metadata` 会去掉账号套餐、额度窗口和积分头。Router WebSocket 转发的 POST 使用同一规则。
- Responses→Chat 的连续工具轮只复用最近一次真实 reasoning；新 reasoning 会替换缓存，user/system 边界会清空。没有真实内容时不添加字段，绝不生成 `[reasoning unavailable]` 占位文本。
- JSON、SSE、WebSocket 和 WS→HTTP fallback 会有界记录上游自报 model、来源、与实发 model 的 mismatch，以及首帧/终态冲突。终态声明优先；WebSocket 只有真实终态才提交，断流和取消不提交中间观察。字段只写本地 UsageLog/Web API，不覆盖 `actualModel`，不改变响应、路由、计费、retry/fallback，也不扩展 Router Share usage payload。

上述行为对应 CX-N5～CX-N12，状态均为 `fixture_verified`。它们只证明本地协议和诊断守恒，不证明模型 entitlement、生产 WebSocket 性能或真实上游对 schema/steering 的长期接受性。

### Images 兼容与资源边界

供应商分别控制 API 接口生图与对话生图。API 的 `codexImagesApiEnabled` 默认开启，控制 Share 的 `POST /v1/images/generations`、`POST /v1/images/edits` 和不带 `/v1` 的别名。对话的 `codexChatImageMode` 可设为 `disabled`、`explicit` 或 `auto`（默认）。任一入口开启都不会给用户自动授予 `image.generate` 或 `image.edit`。旧 Share 没有工具授权时两个操作都拒绝。

未填写新字段时，API 沿用 `codexImageGenerationEnabled`。对话优先使用已保存的新模式。没有新模式时，旧总开关明确关闭的仍关闭，旧 `codexChatImageAutoInject=false` 的仍只接受显式声明，其余默认自动。读取默认值不回写配置。独立修改任一入口不影响另一入口。Responses WebSocket 仍有独立开关。

`codexImageTransport` 只控制 API 的生图方式。对话使用兼容生图时，会复用 `codexImageResponsesModel` 配置的文本驱动，即使 API 设置为直接生图或已关闭。

| 生图方式 | 上游 | 文本驱动 | USD 资源入口 |
|---|---|---|---|
| 兼容（默认） | 同一账号的 Responses `image_generation`，上游 SSE | 默认 `gpt-6.2-sol`，固定模型优先 | `images-bridge` |
| 直接 | Codex 的 `/images/generations` 或 `/images/edits`，请求 JSON | 无 | `images` |
| 原生对话 | 聊天请求中的托管工具 | 实际聊天模型 | `http` 或 `ws` |
| 对话兼容生图 | 模型选择函数后，Client 向同账号单独发送一次 Responses 生图请求 | 对话保留原模型和推理强度，生图采用配置的驱动，固定模型优先 | `images-bridge` |

直接生图按订阅端的单张请求发送 `Accept: application/json` 和 `X-Codex-Image-Turn-Id`。原账号在 401 后刷新时复用本次标识。省略 `stream`、`n`、`response_format` 和默认 PNG 选择器，拒绝非零 `partial_images`。专属限额 `image_gen` 和 `imagegen_premium` 只影响图片请求。保留对完整 JSON 与旧 SSE 回执的解析，下游仍可分别选择 Images JSON、SSE 或 URL。公开 API Key 供应商保持原有出站行为。账号类型和模型目录都不能单独证明生图权益。

- Responses 文本驱动默认 **`gpt-6.2-sol`**；`codexImageResponsesModel` 可为透传模式配置独立文本驱动，留空恢复默认。已有显式 single-model 策略优先，图片内联继续处理策略执行后的请求体；实发模型、额度准入和 `actualModel` 始终一致，`requestedModel` 保留图像模型及尺寸别名。
- 专用 Images 的顶层 `model` 是图像模型，普通文本 single-model 映射不改写该字段；它没有文本驱动，`actualModelSource=codex_images_direct`。切换传输不迁移文本模型设置。
- 未显式指定时不再注入 `reasoning.effort=medium`。Responses 的显式 effort 经过最终模型策略校验；专用 Images 明确拒绝 reasoning effort。Dedicated Images 请求不携带 Responses Lite header。
- Responses 文本驱动复用绑定账号、身份代次和客户端版本隔离的实时 manifest。新鲜目录明确缺失模型（含有效空目录）会在生成前拒绝；未加载、加载失败和过期目录保持 unknown，不从静态能力快照推断账号权益。图片输入能力也不代表图片生成权限。
- 上游明确拒绝当前文本驱动时，日志标记 `image_text_model_unavailable`，保留原始 HTTP 错误 body；该错误不计整个 Provider 失败或图片模型不可用。不引入模型、传输或账号 fallback；首次 401 仍仅刷新原绑定账号一次。
- 直连的 JSON/SSE、图片输入/输出校验、终态/EOF、心跳、URL capability、usage 和取消共用现有生命周期。partial 不计完成图片，completed/data 的输出数量是实际资源证据；原生直连不预留文本驱动费用。2.5 型号原有独立 live gate 保持，新增可识别型号不会自动获得权益。

参考协议证据是 CLIProxyAPI `38fe92950` 的专用 Images 路径和 codex2api `8ecd1860` 的独立文本驱动及参数处理；本地回环验证不代表真实账号、Cloudflare 或定价验收。默认驱动改为 6.2-sol 是本项目的明确配置选择，两个传输的真实生图验收均保持 `live_pending`。

- 输入模型只接受 `gpt-image-*`；`gpt-image-2-2k` 和 `gpt-image-2-4k` 会规范化为 `gpt-image-2` 及对应方向尺寸。
- `response_format` 支持 `b64_json` 和 `url`；同时校验 `size`、`quality`、`background`、`output_format`、`moderation`、`input_fidelity`、`output_compression`、`partial_images` 和 `stream` 的类型、范围及组合关系。
- edit 支持 JSON image URL/data URI 和 multipart `image`/`image[]`/`mask`。每张输入图最多 20 MiB、所有输入图和 mask 合计最多 32 MiB、input image 最多 16 张、mask 最多 1 张；MIME 必须与 PNG/JPEG/GIF/WebP/BMP/AVIF 签名一致。为容纳 32 MiB 图片经 base64 后的膨胀和 multipart 元数据，Codex Images HTTP decoded envelope 上限为 48 MiB；图片解码后的聚合上限仍为 32 MiB。共享 Images 路由上的 Grok media wire/decoded body 继续限制为 32 MiB。
- 远程图片只允许 HTTP(S)，逐次校验 redirect、DNS 全部解析结果和最终 MIME/signature，阻止私网、loopback、保留地址、协议降级与 DNS rebinding，并使用 10 秒单图、30 秒批次和 4 路并发上限。
- 单张解码后输出最多 48 MiB，Codex Images 成功流累计最多 72 MiB，以容纳 48 MiB 图片的 base64 膨胀和 SSE/JSON 元数据。输出必须是合法 base64，且实际 PNG/JPEG/WebP 签名必须与上游声明格式一致；能识别的图片会记录实际宽高，无法识别尺寸时仍保留上游 size 元数据。

下游 `stream=true` 会立即发送 `: connected`，空闲期间每 15 秒发送 `: keepalive`；partial、completed 和 error 按 Images SSE 事件输出。`stream=false` 仍保持一个合法 JSON 文档：先发送 JSON 合法空白，并每 15 秒发送空白心跳，最终再写入 JSON 对象。这样 Cloudflare 可以持续看到源站字节，而 Server 不需要把整个生成结果缓冲到内存后才响应。

首个有效上游事件使用 `STREAM_FIRST_BYTE_TIMEOUT_MS`，之后使用 `STREAM_IDLE_TIMEOUT_MS`。`response.failed`、`response.incomplete`、cancel/error 事件、缺失终止事件的 EOF、超限、网络错误和超时都不会记为 Provider 成功。客户端中断会记为 HTTP `499`/`client_cancelled`，并在 usage 与 Share 终态记账完成后归还账号与 Share in-flight lease。`TOKENSWITCH_PROXY_SEMANTIC_GUARD_ENABLED=0` 只回滚普通 Responses 的语义提交门禁，不关闭图片传输的最小 lifecycle/terminal 检查。

由于首个空白或 SSE comment 已提交 HTTP headers，后续流内失败不能再把 wire status 从 `200` 改成 `502/504`：stream 模式返回 `event: error`，JSON 模式返回标准 error JSON；本地 usage log 的 `statusCode`、`streamStatus` 和 `errorMessage` 记录真实终态。调用方不能只看初始 HTTP 200 判断图片成功，必须消费完整 Body 并验证 completed/data 或 error。

### `response_format=url`

URL 模式不会返回伪造或上游私有 URL。Server 将解码后的图片放入持久化 capability store，并返回同源 `/v1/images/files/<256-bit-token>`：

- token 具有 256-bit 随机熵并只标识短期文件能力；GET/HEAD 仍必须经同一 Router Share ingress，token 不能绕过 Router 鉴权。
- TTL 为 1 小时，最多 128 项、合计 256 MiB；达到上限会淘汰最旧项。默认目录是 `<config-dir>/image-capabilities`，也可用 `TOKENSWITCH_IMAGE_STORE_DIR` 指定绝对路径或相对 config dir 的路径。过期、孤立、元数据损坏、长度或 SHA-256 不匹配的条目会在启动、读写或命中校验时清理。
- payload 先以 `0600` 数据文件原子落盘，随后才提交带长度、MIME、SHA-256 和过期时间的元数据；所有读写通过同一锁文件串行化。因此同一目录中的 URL 可跨进程重启继续使用，也可由挂载该目录的其他副本读取。
- 多副本共享目录必须支持跨进程 advisory file lock、同一文件系统内的 atomic rename 和目录同步，并让所有副本以兼容的文件权限访问。无法满足这些条件时，每个副本使用独立 store，并对生成请求及后续 GET/HEAD 配置粘性回源。
- 下载响应带 `private, no-store`、`nosniff`、准确 Content-Type/Length，不应被 Cloudflare Cache、浏览器或下游代理持久化。
- GET 在读取 payload 前向进程父预算准入；分配大小取已校验 metadata 长度，并核对文件长度、读取末端和 SHA-256。返回 Bytes 的最后一个 clone/slice 释放才归还 payload owner。HEAD 也完整验证 SHA，但只使用最多 64 KiB 的可复用 buffer，返回原始 Content-Length 与空 body。容量拒绝返回本地 503，不删除仍有效的文件；256 MiB 是磁盘总量上限，不是进程内存阈值。
- public origin 固定使用 Router 签名 ingress context 中的 Share host，并生成 HTTPS URL；普通 Host、forwarded header 和环境变量都不能改写它。

### Cloudflare Proxy

Capability URL 的 host 来自 Router 签名 context，不依赖 Worker 转发时的源站 Host。Worker 必须把上游 Body 当作 `ReadableStream` 原样返回，例如 `new Response(upstream.body, { status, headers })`；不能调用 `.text()`、`.json()`、`.arrayBuffer()`，也不能先聚合完整响应。还必须：

- 透传或正确生成公开 Host、`CF-Visitor`/`X-Forwarded-Proto`，不要覆盖 Server 的 `Cache-Control: no-store` 和 `X-Accel-Buffering: no`。
- 对 Images SSE/JSON 关闭 Worker 自定义缓冲、响应重写和 cache；允许至少每 15 秒一个很小的 chunk 立即流向客户端。
- `/v1/images/files/<token>` 的 GET/HEAD 必须继续经过同一个 Router Share URL 并携带 Router 用户令牌；Router 为其生成签名 Share ingress 后才可到达共享同一 `TOKENSWITCH_IMAGE_STORE_DIR` 的任一 Server 副本。副本没有共享目录时才要求回到生成实例，不要缓存 capability 响应。
- 确认 WAF、请求体和上传规则允许 Codex Images 的 48 MiB HTTP envelope（解码图片聚合仍为 32 MiB）；真实验证首块、15 秒以上生成、URL 下载和客户端取消。

Cloudflare 524 是否消失、Worker 是否实际 flush 小 chunk、订阅账号是否拥有 image entitlement，仍是外部部署/真实 OAuth gate，离线测试不能替代。

`/metrics` 暴露 capability insert/hit/miss/expiry/corruption/eviction、当前条目与字节数，以及 Responses/Images/Grok 图片传输的首字节、心跳次数和最大静默时间。共享目录下的 size gauge 是各进程最近一次扫描到的 store 快照，不是跨副本聚合值。

### 生图测试与计费

- OpenAI OAuth 和 OpenAI API Key 的透传测试默认用 `gpt-6.2-sol`。Codex 应用的健康检查默认带 `@low`，Claude 应用的 OpenAI OAuth 使用纯模型 ID。已保存的供应商测试模型和管理员自定义的全局默认值继续生效。全局值等于旧出厂默认值时按新默认值处理。固定上游配置优先。其他供应商沿用原有默认值。
- 编辑页将 API 接口生图和对话生图分开设置。生图测试区提供兼容、直接、显式对话三种测试。预检只使用已保存的供应商。切换测试方式或为本次对话选模不会更改供应商配置。
- 进入对话测试时，页面通过 `POST /web-api/invoke/get_codex_image_models` 提交 `providerId`、`expectedRevision` 和 `forceRefresh`。目录与转发请求共用账号、工作区、凭证代次和客户端版本对应的缓存。缓存失效或手动刷新时会访问账号目录，不发送生图请求。列表只显示当前模型策略允许的可见文本模型。固定模型锁定，透传模式优先选用去掉推理后缀的实际测试模型。列表分别显示当前账号在 HTTP 和 WebSocket 上生成 `gpt-image-2` 的验证状态和剩余时间。首选模型不可用时须手选可用模型或调整供应商配置。目录不可用时可刷新后再试。
- 本机与 Router 隧道统一使用 `POST /web-api/invoke/test_codex_image`。预检提交 `providerId`、`expectedRevision` 和 `mode`（`images`、`images-bridge`、`chat`）。对话再传纯模型 ID `chatModel`，不沿用健康检查的 `@low` 等后缀，也不指定推理强度。预检在本地核对账号绑定、配置、目录和近期记录。确认时原样重发并附上有效期 120 秒的单次 `ticket`。服务端重新验证绑定、配置、所选模型及当前目录。旧本机管理接口 `POST /api/providers/:id/codex-image-test` 共用校验逻辑。
- 已绑定且同步的 Share 优先提供“通过 Share”入口。预检和打开 Router 都不会生成图片。API 测试只可跳转到当前启用的直连或兼容方式，可选生成或编辑。对话测试可选显式调用或自动模式。自动模式无需提前通过显式测试。Router 可按实际对话模型、推理强度和 HTTP 协议验证，Codex CLI 可选 Responses Lite。Router 重新核对当前 Share、供应商、模型策略和启用的入口，确认后才按当前登录用户的授权及额度发起测试。测试会出现在 Share 的图片记录里。
- 可以改选“仅本地诊断”。未绑定可用 Share、非当前 API 传输、仅限诊断的图片型号只提供本地诊断。传入 `historyOnly: true` 调用 `get_codex_image_models` 可查看该供应商最近 10 条本地生图测试摘要，不请求账号目录。记录不包含图片或提示词，不归入任意 Share。
- 本地确认生成会消耗订阅额度，不使用 Share 授权或余额。请求 1 张中等质量的 1024 × 1024 图片，实际尺寸以完整解码后的结果为准。可放大、下载或在请求详情中复制请求编号。预检通过只表示本地条件满足。对话测试显式要求调用工具，近期记录的剩余时间取自已保存的结果。
- 编辑页的显式对话测试通过 Chat Completions 指定 `image_generation`，关闭并行调用，省略可能被订阅端拒绝的 `max_tool_calls`。请在请求详情查看 HTTP 状态、请求编号和可识别的错误码、参数名。HTTP 400 表示请求被拒，只有成功响应中未找到完整图片时才提示 `missing_final_image`。测试不会因参数被拒而自动重发。
- 只含 `type=image_generation` 的 `tool_choice` 选择已声明的工具。具体权限随声明中的 `action` 确定。明确生成只需生成权限，明确编辑只需编辑权限。未指定动作、自动动作或同时声明两种动作仍需两项权限。
- Share 自动测试不强制出图。仅回复文字仍可能消耗文本额度，HTTP 200 或部分图片不足以通过测试。测试记录会区分模型未使用工具与自动添加被跳过。普通对话只声明工具且没有实际调用时不会进入图片视图。
- 美元计价使用 `image.output/codex-v1/<入口>/gpt-image-2/1024x1024/medium`。编辑另核验 `image.output/codex-v1/<入口>/gpt-image-2/reference/{high|low}/{plain|mask}`。直接入口在图片模型下配价，兼容和对话入口在实际文本模型下配价并计文本用量。仅允许请求一张中等质量的 1024 × 1024 输出和可测量的单张参考图。手工定价须按安装实例与运行配置核实价格绑定。Share 计价预检优先展示当前驱动和测试模型，也列出有精确价格的其他透传模型，每个应用每项操作最多 16 条。透传模式的测试模型会去掉推理档位后缀，实际准入重新核验本次请求。
- 在美元计价的兼容和对话入口，Client 只接受一个收费图片工具，关闭并行调用，省略订阅端拒绝的 `max_tool_calls`。若调用方明确要求该上限，显式图片请求在发网前拒绝，普通对话跳过自动添加并保留原请求的上限。关闭并行无法保证上游只调用一次。完整回执按去重后的实际产出计费，超出单张规格会触发能力隔离。网页搜索和文件搜索继续核验调用上限。
- 非流式对话由上游 SSE 聚合成 JSON 时，计价保留已验证的完成事件。内层 JSON 缺少 `object` 不会单独导致账单待确认。仍须检查输出列表、调用标识和结果完整性，断流或缺少最终图片的调用继续按未确认规则处理。
- 个人 Share 的美元额度使用 Router 已激活的 v2 价目。Router 推荐生成图片每张 0.20 美元，编辑另计每张参考图 0.10 美元，网页搜索每次 0.03 美元。兼容生图、对话生图和搜索还计实际文本用量。这些金额仅用于内部额度折算，管理员可调整。单次请求开始时有可用余额即可，结算最多扣至 0，超出部分由分享方承担，余额用尽后拒绝新请求。
- Share 编辑页的「媒体生成与工具」仍须逐人开启。默认价仅适用于已定价的入口和模型。新 Router 在签名快照中同时发布精确正价和同路径 `codex-bounded-v1` 标记。Client 核实请求限制后可使用该价，旧 Client 仍需手工核实。手工精确价格优先，0 表示禁用，正价需 `codex-verified-v1` 绑定标记。已有手工 OAuth 价格的安装需管理员主动启用默认价。
- 网页搜索在 HTTP 和 WebSocket 上分别按出站 `web_search` 计价。单轮只支持一种可计费托管工具，搜索最多 2 次。文件搜索需将明细中的用户范围和计费绑定标识交给 Router 管理员，给该用户、执行模型、通道及一个已有向量索引配置正价。新增索引的建议价为每次 0.01 美元，存储费由分享方承担。美元额度下不支持无法核实容器计费时段的供应商代码执行。
- 余额为正即可按既有软限额逻辑继续，结算最多扣至零，超出部分由分享方承担。工具声明、实际调用、有效出图分别记录。相同输出项的事件和最终汇总按 ID 去重，缺少有效回执时保守估算。`subscriptionCredits` 仅在有足够分类用量时估算图片工具消耗，不能换算成实际美元扣款或账号余额。

### Chat 生图与账号权限

Codex OAuth 的 Chat Completions 兼容入口接受显式 `image_generation` 声明。流通过 `choices[].delta.images` 发送预览和最终图，普通 JSON 通过 `choices[].message.images` 返回最终图。这两种扩展字段需要客户端支持。流按输出项稳定编号，预览与最终图相同时只发送一次图片数据，完成计数由上游结果和 usage 决定。

在 `codexChatImageMode=auto` 下，Client 为 Chat Completions、HTTP Responses 及原生 Responses WebSocket 的独立 `response.create` 选择可用的生图工具。对话仍按供应商模型策略转发。模型自行选择是否调用，自动模式只提供单张生成。

- 需要本人 Share 的生图授权、启用美元限额的个人授权、已协商的托管工具计价和当前实际模型、档位、传输的有效价格。自动添加原生托管工具时，成功记录须在 30 分钟内，且账号、工作区、凭证代次、传输、实际文本模型、图片模型、生成动作和推理强度均与当前请求一致。无推理后缀的显式测试不会为其他推理强度或 WebSocket 建立验证记录。
- 普通协议具备近期验证时优先使用原生 `image_generation`。Responses Lite 和缺少匹配成功记录的普通协议可用服务端兼容生图。两种方式独立核验，兼容生图成功不会解锁原生工具。
- 遇到限制性工具选择、其他收费工具、续接、压缩或冲突的会话设置时，跳过自动添加，保留调用方原有的工具和限制。显式声明仍按原有权限、账号拒绝记录和价格校验执行。包含 `additional_tools` 的原生请求同样接受校验。自动添加和付费生图测试不会因移除图片工具而重发。
- WebSocket 回退到 HTTP 时先撤销自动添加的工具和限制，再按 HTTP 的证据与价格重新判断。每个 Share 轮次使用独立的 `req_turn_…` 请求 ID，回退沿用原轮次。
- 当声明摘要缺失时，只有可信的上游图片调用、图片用量回执或实际输出元数据才可补出对话图片摘要。仅有输入图片、普通函数名或提示词不会生成记录。Share 所有者可在 Router 图片页补查保留期内的记录，仅更新已有请求的摘要，不恢复原图，不影响原请求的用量和结算。

最终使用 Responses Lite 或管理员设为始终移除图片工具时，强制生图会返回请求级错误，并提示专用 Images 入口。原生 WebSocket、HTTP 和 WS→HTTP fallback 都在发出生成请求前检查强制选择。

### Codex CLI 和兼容对话生图

Codex CLI 0.177.4 使用自定义 Share 密钥访问 Astra 或 Sol 时可能走 Responses Lite。Client 保留 Lite 信号和原有工具组，另加只接收 `prompt` 的普通函数 `tokenswitch_generate_image`。无需安装 MCP 或 Skill。调用方已声明同名函数、`image_gen.imagegen` 或已有图片工具时不会添加。兼容路径只面向独立纯文本请求，跳过引用图片、文件、结构化输出和隐式续接。启用工具上下文缓存的 Share 仍会为调用方的普通函数保存续接信息。内部生图函数不会加入此缓存。

1. 根据本人授权、当前账户和工作区、可用模型及精确价格决定是否提供工具。普通回答只结算对话。只有成功终态确认了一个参数有效且前后一致的私有调用，才可能创建生图请求。增量、失败、截断、重复或混合工具不会触发生图。
2. 同一账号按策略重新检查驱动与价格，单独请求一次 `gpt-image-2`，规格为 1024 × 1024、中等、PNG。驱动默认为 `gpt-6.2-sol`，固定模型优先，不继承原对话的推理强度。API 生图开关与对话模式分开。发生错误不自动换模型或重发生图。
3. 主对话与驱动各按对应的文本用量结算，图片仅由驱动按 `images-bridge` 价格结算。两者使用同一请求 ID，账本区分两个阶段。仅在原请求已获准且仍处于同一授权窗口、价格版本和个人美元限额时，才复用该并发名额。余额不足以覆盖实际消耗时，本次最多扣至零。后续请求恢复正常准入检查。
4. Responses 客户端收到标准图片输出和文本提示，Chat Completions 通过图片字段接收。CLI 的本地保存行为取决于版本。兼容生图可由本人通过 Router 的 Share 图片记录下载原图。临时文件按 Share、调用者、请求编号隔离，最长保留 1 小时。与现有临时图片共用 128 项、256 MiB 的容量上限，可能提前淘汰。下载不触发新推理或扣费。

主对话回传驱动生成的图片时，Client 核对两个阶段的请求编号、调用者、供应商绑定、额度窗口、驱动授权及结算回执。只有回传一张图片、图片信息与驱动回执一致且主对话没有独立生图用量时，才认定为同一次出图。主对话及其续接请求不会继承驱动的生图权限。额外出图或其他未授权工具调用仍会触发隔离。

升级后首次启动时，Client 会复核已有的 `image.output` 隔离记录。只有原始用量、授权记录和两阶段最终结算都能证实是上述误判时，才解除该条记录的拦截。原始隔离记录和账单保留。证据缺失或另有违规时，后续请求仍会收到 `CAPABILITY_EXECUTION_QUARANTINED`。

在 Router 的「Share → 连接 → 对话生图（自动）」里选择「Codex CLI · Responses Lite」，填入实际的聊天模型和推理强度。点击测试并确认后才会计费。打开「图片」查看本次请求的实际协议、执行方式、对话模型和驱动。测试成功表示该次 HTTP 调用收到了完整图片，WebSocket 需单独验证。

对话返回 HTTP 200 时，仍需核对 `image_generation_call.status` 和 Share 图片记录。兼容生图失败时，按请求编号查看 Client 日志。驱动响应聚合失败的计数见 `tokenswitch_responses_sse_transport_total{surface="codex_chat_image"}`，其中 `aggregate_too_large` 表示超出事件或聚合容量，`memory_capacity` 表示请求内存不足，`missing_terminal` 表示未收到终态。这些计数按进程汇总。缺少有效回执时可能已按保守估算扣除 Share 额度，重试前请先核对用量。

设 `TOKENSWITCH_CODEX_CHAT_IMAGE_BRIDGE=0` 可关闭兼容路径，原生路径保持原有验证条件。设 `TOKENSWITCH_CODEX_CHAT_IMAGE_STORAGE=0` 可关闭临时副本写入和读取。两项均在 Client 生效。

### Codex CLI 对话生图后自动保存

通过 OpenAI OAuth Share 兼容生图时，支持的原版 Codex CLI 默认在同一轮对话中尝试保存原图。无需安装 Hook、Skill、MCP 或本地常驻程序，也没有单独的保存开关。默认文件名为 `image-<图片编号前12位>.png`，保存在本次会话的工作目录。可以直接要求「生成一张月亮图片，保存到 ./assets/moon.png」。目标目录和写入权限由运行 CLI 的机器决定。

1. Client 只对符合条件的流式 Responses 请求启用续接。它核对 CLI 版本与来源、会话和线程、任务轮次、沙箱及本地文件工具声明。已验证的最低版本为 0.177.4。只读环境、后台标题、普通 API 调用和供应商测试沿用正常图片交付。显式图片工具、原生托管工具和 Images API 不触发第二次保存。
2. 兼容生图完成并校验后，CLI 收到原图及保存进度。完成事件的 `response.end_turn=false` 让 CLI 自行继续这一轮。每次出图只启动一次保存任务。模型可以先列出工具，再提取、写入和校验文件。Client 只在上游实际发出单个受支持的本地工具调用、CLI 按顺序返回匹配结果时保留任务。同一任务从出图开始最多跟踪 5 分钟、6 次工具回传，工具历史的内存估算上限为 256 KiB。新用户消息、重复回放、错配、并行或不明确的调用不能重新启动保存。最多 128 条内存回执，保留至多 1 小时用于识别历史图片。回执不保存图片、对话、命令、工具结果或路径原文。
3. HTTP 续接会带回整张图片。Client 核对图片编号和内容摘要后，用简短的保存说明替换图片和进度，保留实际工具调用和结果。若原请求加图片和预留的协议空间已超过 Router 与 Client 的有效请求上限，直接交付图片。WebSocket 续接要求 Share 开启 `previous_response_id` 缓存，并沿用同一连接、账号、凭据和工作区。连接在任务期间临时保留最多 512 KiB 的原始输入，计入请求内存预算。工具回传仍走正常的上一个响应校验，只有匹配后才恢复本次保存说明。共享缓存不保存这份说明。
4. 模型通过 CLI 已有且获授权的本地工具，从当前线程的会话记录中提取指定图片。要求核对长度和 SHA-256、避免覆盖已有文件并在写入后复核。CLI 工具可用一行 JSON 返回文件路径 `path`、字节数 `bytes` 和读回摘要 `sha256`。收到匹配的报告后，Client 停止请求写入，由模型核对真实工具结果并告知路径。用户指令、本地权限和审批规则始终生效。Client 不发送可执行命令，也无法独立检查另一台机器的磁盘。临时会话、未保留本地记录、模型未调用工具或审批被拒绝都可能使保存无法完成。
5. 自动续接及工具结果回传可能产生新的文本模型请求，按正常额度计费。保存不再调用生图驱动。若出图后额度已耗尽，跳过自动续接。网络中断或额度并发变化仍可能使 CLI 显示本轮失败，原图可能已经交付和计费。请先核对 Share 图片记录，仍有副本时可下载，避免重复生成。

**收到图片和写入磁盘是两个步骤。** 如果只希望模型绘制图片，同时允许 CLI 写文件，可以说「请直接用模型生成图片，不用代码绘图。生成后允许用本地工具将原图保存到当前目录」。已有图片时，可以要求「把刚才那张原图保存到当前目录，不要重新生成」。

交互式 Codex TUI 会保留模型的原回复。在跟踪范围内，若首次续接仅返回文字，会另行提示「本地保存未执行」。若工具回传后以纯文字结束，但缺少匹配的文件回读报告，则提示「本地保存未核验」。此时先检查当前目录，避免重复保存或生图。有临时副本时提示中包含下载位置。提示不会发起新请求。`codex exec` 保留原始最终回答，避免覆盖 `--output-last-message` 指定的文件内容。

可按生图请求编号在 Client 请求审计日志中查看 `image_request_id`。事件 `codex.image_save.prepared` 表示首次准备保存，`codex.image_save.tool_return` 记录工具回传次数、失败状态和是否收到匹配的回读报告，`codex.image_save.text_only` 表示尚无匹配报告就以纯文字结束。工具明确返回失败、拒绝或非零退出码时，当前保存任务停止。事件不记录图片、会话原文、工具内容或本地路径。

## WebSocket 与 HTTP Fallback

Codex Responses WebSocket 会有界保留闲置的上游物理 WS，供后续下游连接复用；这是连接缓存，与供应商账号池无关。默认最多 64 条、闲置 5 分钟、寿命 55 分钟；`TOKENSWITCH_CODEX_WS_CACHE_MAX_CONNECTIONS=0` 禁止留存。

R6 的缓存身份由最终握手快照生成：完成账号覆盖、客户端协商合并、metadata 清洗和 routing hint 移除后，再按进程、Provider/runtime、Share/已认证用户、session、endpoint、凭据/workspace/CLI 身份及协商值隔离。Header 名与顺序归一化；beta、turn-state、timing-metrics、attestation、响应裁剪参与协商身份，逐轮 `x-client-request-id` 与 `x-codex-turn-metadata` 不导致连接碎片。正常建连、目标重建和同账号 401 刷新共用此边界。

每个缓存 socket 仅保留至多 32 个成功 response ID 的 SHA-256 摘要。客户端引用仍在缓存中的同作用域 ID，但更改协商条件时，在上下文注入和生成提交前返回 `409 previous_response_not_found`，保留原连接；过期、已淘汰或未知 ID 不因本机制获得远程续接能力。原有 `previous_response_id` 清理与可选本地工具上下文策略继续适用。

仅 managed Codex Responses 生成支持 `X-Codex-Exclude` 的受限集合 `tools`、`usage.attribution`：合并多值、去空白/重复并输出固定顺序；空白等同省略，总大小最多 1 KiB；未知项和 `usage` 等宽裁剪在发包前拒绝。HTTP、WS、同账号重建和 WS→HTTP 共用规范值，根 usage 的 token 与本地计量仍保留。账号 extra headers 不可覆盖此协商；models/search 与普通 OpenAI-compatible Provider 不接入该头。R6 当前回归与 review 状态见增强总账 §24.2，所有真实厂商接受性仍为 `live_pending`。

- 同一下游连接中的每个 `response.create` 串行执行。
- 连接超时、网络故障、握手 5xx 和超过 `X-Codex-Websocket-Max-Message-Bytes` 上限时，只有确定还未写入、无远端父链依赖且可独立执行的生成请求才有资格回退 HTTP。按最终帧字节数判断。写入一旦开始，结果不明时也不重放。连接故障的冷却只作用于本桥接会话内的相同握手身份，通常 30 秒，5xx 可参考上游 Retry-After，最多 300 秒。
- 已识别的 GPT-6 纯文本无工具请求支持同连接 `response.steer`，要求父 ID 精确匹配。只允许一个待确认的后继请求。它单独准入和计量，拒绝确认不会结束父请求。只有确认后收到父终态和新建事件才交接，Server 不补发创建请求。
- `response.create` 一旦成功发送，上游 read/close/首事件超时（包括 close 1009）都只终止当前生命周期，不进行 transport fallback；握手 400/401/403/429 和 idle timeout 同样不回退。
- fallback 复用原 `ProviderExecution`、账号、workspace、session、request body 和 in-flight lease，不重新进入 Router。
- 首次握手/HTTP 401 只强刷原账号一次；不会借 fallback 获得额外的 refresh 或 Provider failover 次数。
- `response.create` 一旦成功发送到上游，后续失败只终止当前 lifecycle，不重放整个请求。
- 一个上游写入尚未完成时，writer actor 使用容量 8 的有界队列，仅在无 Share 的 OAuth 旧协议中接受受限的函数结果 `type=response.steer`。其余只接受带非空且至多 512 bytes 的 `response_id`、精确 `mode=discard_partial_items` 的 `type=response.interrupt` Text/Binary 帧（中断还须匹配当前物理连接和活动 response），并保持原始 wire bytes；控制帧计入同一请求内存预算。队列满、第二个 `response.create`、嵌套伪装及 Grok/其他 Provider 数据帧仍按原有规则拒绝，不阻塞 WebSocket Ping/Pong 或下游取消。
- 原生中断只发送到同一物理连接、精确活动 response；重复请求不再次发网，同连接已结束 ID 的迟到请求幂等忽略，未知/错 ID 或非法 mode 只返回不回显请求 ID 的本地错误。已结束 ID 最多 32 条且不跨连接。
- 原生 `response.interrupt.accepted/failed` 是控制结果，保留上游原始 ACK 内容；`failed.error` 不能改记为生成失败，ACK 也不计首 token、生成终态或 idle 进展。未请求、重复、错 ID/连接的 ACK 不交给其他轮次；真实生成错误仍独立终止生成。
- 中断排队后最多等待真实 ACK 30 秒。生成终态先到仍等待 ACK，并拒绝下一轮 create；ACK 到齐前的连接不能回池。ACK 缺失返回本地 `response.interrupt.failed/error.code=interrupt_acknowledgement_missing`（`error.source=proxy`）并丢弃连接，不重连、不重放。已结束的生成不再制造第二个终态或 usage。
- HTTP fallback 的发送/退避阶段收到中断时保持本地拒绝；SSE 读取阶段只有精确匹配的有效中断才收到本地 `response.interrupt.failed/error.code=interrupt_not_supported`（`error.source=proxy`），原生成继续。HTTP 无法确认厂商停止或履行 `discard_partial_items`，因此不伪造 accepted/incomplete，不丢弃部分 output。实际关闭客户端连接仍走现有取消和 usage 路径。
- 精确闭集及形状的 `response.metadata`、`codex.response.metadata`、`codex.rate_limits`、`rate_limits.updated` 独立于业务内容：不推进首 token、业务提交或 first/idle deadline；活动响应前置帧仍有界缓冲，空闲期迟到 metadata 不交给下一轮。未知类型/字段保留原有保守业务语义，错误优先。账户额度观察与本次 token 用量仍是不同入口；R4-CX-02 的方言和异步发布合同见下文。
- SSE 可见集合没有扩大：普通客户端仍过滤私有 metadata，native Codex SSE 的额外允许项仍只有 `codex.response.metadata`；SSE event 名和 payload.type 冲突继续拒绝。metadata 不计首内容并不撤销已发出 create 的 transport 提交。
- 上游 Text/Binary 业务帧必须是顶层 JSON object；坏 JSON、scalar 和 array 都按协议错误终止，即使 `TOKENSWITCH_PROXY_SEMANTIC_GUARD_ENABLED=0` 也不会绕过这项 transport 校验。WebSocket Ping/Pong/Close 控制帧仍按协议独立处理。
- `codexWebsocketEnabled=false` 可关闭 WS，但不影响 POST Responses HTTP/SSE。

## Context Overflow 自动压缩

`TOKENSWITCH_CODEX_OVERFLOW_AUTO_COMPACT=1` 可启用保守的 context overflow 恢复，默认关闭。它只作用于 Codex OAuth 的 HTTP Responses、Chat 和 Responses SSE，不作用于其他 Driver，也不替代显式 `/responses/compact`。

当首次响应为 HTTP 400，或在任何业务输出提交前出现 `response.failed` 且错误为 `context_length_exceeded` 时：

1. 保留第一个 system/developer item 和最近约 200 KiB 的上下文。
2. 最多把较早的 512 KiB 文本送到同一 Provider、同一账号做低 reasoning 摘要；单 item 文本最多取 8 KiB。
3. 用摘要替换早期上下文并修复 orphan tool call/output；摘要失败时改用明确的省略标记。
4. 使用原 URL、鉴权、workspace、session、模型和 `ProviderExecution` 重试原请求一次。

自动压缩至少要求 4 个 input items，摘要超时为 120 秒。最新单个 input item 超过约 200 KiB 时保守跳过，因为只压缩旧上下文通常无法恢复该请求。一次顶层请求最多压缩一次，内部摘要不会递归触发 compact，也不会调用顶层 Router。已经提交业务输出的 SSE 不压缩、不回放。

WebSocket 生命周期及其 HTTP fallback 不在自动压缩范围内：握手或传输错误仍按上一节的 transport fallback 规则处理，但上游接受 `response.create` 后的语义失败不会自动 compact 或重放。需要自动恢复时应使用 POST Responses/Chat 或 Responses SSE；也可由客户端显式调用 `/responses/compact`。

内部摘要是一次真实模型调用，其 usage 单独记录为 `dataSource=codex_overflow_compact_summary`；最终重试继续记录原请求 usage。运维应把该额外 token 消耗纳入容量和审计评估。

### GPT Image 2.6 订阅诊断

OAuth 常规图片接口和对话工具继续使用 `gpt-image-2`，兼容生图默认文本驱动仍为 `gpt-6.2-sol`。管理员可在供应商生图测试选择 2.6 Flare 或 Sunburst 分别预检与实测。切换型号后需重新预检，真实执行可能消耗订阅额度。诊断票据和能力记录按图片型号隔离，诊断成功不自动开放 Share 或套用 2.0 的积分、计价与权限。

### GPT Image 2.5 quota/cache evidence gate

`gpt-image-2.5`、`gpt-image-2.5-flare` 与 `gpt-image-2.5-sunburst` 必须分别取得真实绑定账号的 generation、multipart edit、Responses SSE/JSON、model normalization、size/quality、usage、error 和 quota/cooldown 脱敏 receipt。`scripts/smoke/codex-real-receipt.mjs` 将它们固定为三个独立 operation，并绑定 target commit、Account generation、Provider、Share revision 与 exact model；每份 receipt 还必须证明 capability 重启、多副本共享目录、Cloudflare flush、零 model fallback 和零 post-commit replay。当前三者均为 `live_pending` 且 receipt 为 `null`，不会进入 registry、模型目录或 UI，Dedicated Images 在发网前明确拒绝；任一基础模型成功也不能外推另外两个 variant 的 entitlement。

在三个 variant 尚未逐项通过前，不实施 2.5 专属 quota refresh、缓存或性能路径。未来评估仍必须保持 prompt/图片不进入日志或 receipt，只保存计数、大小、格式和脱敏错误；现有单图 48 MiB、累计 72 MiB 输出上限与持久化 capability store 继续作为通用资源边界，不能被外部项目的商业计价逻辑改写。

### WS prewarm evidence gate

当前不创建或合成 WS prewarm lifecycle。`ws_prewarm` receipt 必须同时证明上游接受该生命周期、至少五个 benchmark sample 的 cold/prewarmed P50 TTFB 实际收益、同 session 两轮只建立一个上游连接，以及固定 Provider/Account 的严格恢复边界，才可进入后续启用评审。届时 pool key 至少包含 Provider、Account、auth/token generation、runtime、model/feature profile；取消、credential generation 或 runtime 漂移必须销毁连接。现有 WS→HTTP 恢复继续只发生在 `response.create` 成功发送前，共用总 attempt budget；发送后禁止重放。fixture 最多产生 `contract_verified/live_pending`，不能替代真实 upstream receipt 或基准。

`scripts/smoke/codex-images-real.mjs` 仍可用于显式付费的人工诊断，但输出固定为 `probe_only/live_pending`，失败输出不包含 prompt、token 或原始 upstream body，且不能提升上述四个 operation。

## OAuth 刷新与持久化

OAuth refresh 在账号单飞锁内完成，并在发布新 token 前持久化完整候选 `accounts.json`。如果旋转 token 已到达提交点但 durable write 失败，Server 保留内存中的新 token、进入 credential persistence degraded，并后台指数退避重试。

- `/ready` 在 degraded 时返回 `503`。
- 新 Codex OAuth 数据面、quota、models、alpha search 和 Provider test 不再出站。
- 旧的成功重试不能清除更新一代持久化失败。
- `refresh_token_reused` 立即隔离账号；不会通过切换账号继续请求。

Server 在发送 Codex refresh POST 前，以 grant 摘要在当前数据目录原子登记。只有已确认连接未建立时才释放登记。响应丢失、超时、重启或落盘结果不明时，登记继续约束同一 grant。已有加密回执优先恢复，并校验主体和授权代次。回执无法恢复时，重新登录取得新的 grant。

本机配置备份包含 `codex-refresh-claims`，恢复时合并登记，保留当前目录内更新的消费记录。独立数据目录和仅包含凭证的导入使用各自已有的登记记录。

五项私有 receipt 的 `recordedAt` 都必须在最终接受时仍处于 24 小时窗口（未来时钟偏差最多五分钟）。validator 在内容校验时和末次 Account/Provider/Share 绑定复核后各检查一次；复核期间过期即拒绝该 operation。此规则不自动开启 Images 或 WS prewarm，也不改变生产 Codex wire 或 receipt schema v1/revision 1；末次快照不是跨 API 原子事务。

五项 validator 还按 Server 的真实 Share 投影校验控制面绑定：`bindings` 已包含 `share.app` 主条目，Codex App 必须在原始数组中恰好一条精确匹配所选 Provider；主字段也必须与其对应的唯一条目一致，Share 须明确 `enabled=true/status=active`。重复、冲突或停用时，在模型目录或 Account manifest 请求前失败关闭。此检查只收紧私有验收证据，不改变生产 Share 选择，也不使多次控制面读取成为原子快照。

五项 validator 还要求控制面按真实 `ProviderView` 明确提供顶层 `revision` 与 runtime `providerRevision`，两者均为非负安全整数且相等；Share `configRevision` 也必须明确为非负安全整数，runtime `runtimeFingerprint` 必须是非空白字符串。旧 mock 的虚构顶层 `providerRevision`、缺失或冲突的真实两份 revision 不能补齐 scope 或 Provider binding digest。Astra、三个 Image 2.5 变体与 WS prewarm 的缺 revision、空白 fingerprint 和旧式字段反例均在模型目录或 Account manifest 发网前脱敏拒绝。该门槛只提高证据作用域完整性，不改变生产 wire、receipt schema v1/revision 1，亦不把离线 fixture 提升为真实账号接受性。

`gpt_6_astra` 与 `ws_prewarm` 的私有验收在末次 Account/Provider/Share 复核后，还会通过同一签名 Share 和预期 Provider 栅栏重读普通 Codex 目录及绑定账号 manifest。两次完整目录 `data` 的所有模型 id、manifest `models` 的所有 slug 均须为非空字符串、无首尾空白且各自唯一，所选模型在两份列表中也须恰好一次；目录与 manifest 分别按 id/slug 确定性排序后比较完整摘要。模型增删或能力字段变化会拒绝接受，单纯行顺序变化不会。现有 schema-v1 receipt 不含这两份摘要，因此此门槛只证明一次验收期间的稳定性，不是跨 API 原子快照或真实账号权益证明。三个 Image 2.5 operation 不走这条模型/WS 门槛，仍需各自独立真实 receipt。

私有 receipt 在任何控制面请求前，从同一只读描述符限量读取。读取前后还比较设备号、inode、链接数、大小、权限以及纳秒级 mtime/ctime；同 inode 等长原位改写若改变这些元数据，也会脱敏拒绝。此门槛不能证明恶意元数据复原下的原子文件快照，亦不能替代真实账号的厂商接受性证据。

最终接受前还会重新解析配置的 receipt 路径，并将当前文件的设备号、inode、链接数、大小、权限及纳秒级 mtime/ctime 与读取后的指纹比较。控制面校验期间若换成另一文件，或原文件被等长原位改写并留下元数据变化，验收失败关闭。末次检查不是跨 API 和文件系统的原子事务；恶意元数据复原及检查后的变化仍需依赖私有文件位置与运行环境防护。

末次复核还会经 `O_NOFOLLOW` 只读描述符重读至多 1 MiB 的完整 receipt 原始字节与 EOF，并与最初验收的字节逐一比较；读前、读后以及配置路径的文件身份继续核对。Astra、三个 Image 2.5 变体与 WS prewarm 五项对抗 fixture 在控制面请求期间等长改写文件、让末次元数据读取返回旧值时，旧流程会错误接受，现在全部脱敏拒绝。元数据伪装只证明不能用元数据代替内容比较，不代表普通用户能恢复真实 `ctime`；末次检查后的并发变化、跨 API 原子性以及真实上游接受性仍不由此保证。

## 验收清单

- 0/1/2 个 Codex OAuth 账号分别得到 `unconfigured`、自动 `ready`、`needs_selection`，这些状态只约束账号中心操作。
- `needs_selection` 不阻断具有完整账号绑定的 Share 数据面。
- 选择账号中心目标后，Provider、Share、revision 和 RuntimePlan 均保持不变；进程重启后账号中心选择保持。
- Share 只使用其 Bundle 的绑定账号；并发饱和、cooldown、quota 耗尽及第二次 401 时其他 Provider/账号上游请求数为零。
- HTTP、SSE、Images、WS 握手和 WS 到 HTTP fallback 的首次 401 都只刷新同一账号一次。
- Claude/Codex/Gemini 经 OpenAI OAuth 转出的普通 Responses 最终出站均为 `store=false`、`stream=true`；客户端非流请求得到单个 JSON，成功终止 SSE usage 记录为 `observed` 而不是零值占位，失败聚合则按 `missing`、`parse_error` 或 `interrupted` 记录并保留已明确观测到的 usage。
- Router 收到 pending 后可由更高 `usageRevision` 的终态覆盖；低 revision 重放不能回退状态，显式 observed zero 与 missing/parse error/interrupted 在 API 和 UI 中保持可区分。
- WS 只在 `response.create` 成功发送前 transport fallback；发送后的 read/close/首事件超时不重放。
- overflow compact 默认关闭；开启后仅 HTTP Responses/Chat 和 Responses SSE 重试一次，摘要 usage 独立记录，摘要失败使用省略标记，超大最新 item 与 WebSocket lifecycle 不重放。
- credential persistence degraded 时 `/ready` 为 503 且所有 Codex OAuth credentialed surface 零上游请求。
- Referral eligibility/send/tracking 固定 Provider revision、账号和 workspace；reward 数量来自实时 eligibility，首次 401 只刷新该账号，Cloudflare challenge 不误报成无资格。
- Personal credits、自动 Reset、模型 cooldown 和 previous-response cache 分别按 Share/runtime 执行；切换 Share、用户、workspace、账号代际或 Provider revision 后不得命中旧状态。
- 自动 Reset 的同一候选在并发请求、进程重启锁竞争和 401 重试下只使用同一幂等 ID，其他账号上游请求数为零。
- SSE/WS 写入的工具快照只保留 tool call/call output，failed/incomplete 不写入，缺签名 principal 时始终 cache miss。

真实 OAuth、compact body-signal、Lite capability、routing hint、订阅权限、图片能力和长连接生产可用性仍需要按 [`real-acceptance-runbook.md`](../acceptance/real-acceptance-runbook.md) 使用专用测试账号取证；当前没有可用真实 OAuth 凭据时统一标记为 `live_pending`，离线测试不能替代真实上游验收。

## Responses 检查器失败状态（2026-10-10）

本地 Responses SSE 检查器一旦在 `push` 或 `finish` 拒绝协议、容量或缺失终态错误，后续调用不能将同一条流恢复为成功，已记录的成功终态也不再对外可见。首次错误保留原有分类，后续错误使用固定本地文字；正常 `response.completed`、失败/不完整终态和可选唯一 `[DONE]` 的处理不变。此规则不修改 Codex OAuth 出站 wire，也不能替代五项真实 operation receipt。

## WebSocket 降级 HTTP 后的中断（R4，2026-10-27）

此前按匹配 ID 在本地停止读取并合成 `response.incomplete`，不能证明上游接受中断，也不能保证已完成/部分 item、previous-response 和最终 usage 的一致性。R4 改为上述明确 unsupported 合同，保留已输出数据并继续当前生成。若真实生成 error 已先到达，后续有效匹配中断仍先收口该真实 `response.failed`；不能把它改记为客户端取消或控制成功。

当前工作树的 metadata/control 分类与中断状态是本仓离线协议修复。phase 采用下述标准文本降级合同；独立缓存及下述临时工作集已接入父预算；统一性能里程碑及回退 WS 写入观测已实现，实际 Server 小样本已通过，正式测量与本类 review 仍在进行；五项真实 operation receipt 保持 `live_pending`。参考源码和 loopback 测试不证明厂商接受性，也不证明当前工作树具有 implementation commit。

## 非目标

- 不实现多账号池、轮询、权重、session affinity 选账号或按负载选择账号。
- 不实现 quota spillover、cooldown 换号、401 换号或跨 Provider 自动故障转移。
- 不允许用 Provider endpoint override、环境变量或请求 header 改写 OAuth/JWKS/ChatGPT 生产 trust boundary。
- 不保证上游账号自身的订阅、风控、地域和模型 entitlement。


## 被动额度观察与进程父预算（R4，2026-10-27）

`rate_limits.primary/secondary`（`window_minutes`）及旧 `rate_limit.primary_window/secondary_window`（`limit_window_seconds`）映射为同一稀疏快照；`response.metadata` / `codex.response.metadata` 只采用额度头白名单。绝对 reset 优先于相对值，乘法、加法和窗口边界均检查；无效/溢出值不成为期限。每个显式 bucket selector 都必须是默认 `codex`，额外 metered/Spark bucket 和混合方言不覆盖主窗口。missing 不变成零，显式 `0`、`false` 保留；credits 只有同时存在两个合法布尔标志才更新，未提供 balance 时保留旧值。每字段按观察时间合并，时间相同的冲突保留先前值，重复帧幂等。

HTTP 和 WS 入口提取有界快照后立即返回；最多 64 个排队身份，每项向进程父预算保守预留 8 KiB，100ms 合并批次，数据库失败最多尝试三次。队列满、预算拒绝、关闭观察或持久化失败不影响当前生成，也不请求额外生成/刷新/试号；既有权威 quota 查询负责恢复。`TOKENSWITCH_CODEX_QUOTA_OBSERVER=0` 可关闭新入口；该环境项在 ServerState 加载时固定，更改需重启。队列不保留原始帧、请求、credentials 或 routing headers。

发布由 state 域方法完成，核对 Provider revision/绑定、账号 incarnation、auth/token generation 及权威查询时间；旧 token、删除重建账号及乱序字段不能污染新快照。`Account.codexPassiveQuota` 是带时间的被动观察，不修改本次 token 统计、权威 quota 查询结果或账号 cooldown。只有经过审核的 weekly duration/reset 才进入既有 quota-cycle 观察，仍有精确身份和 token 栅栏；不能把 metadata 当成新的 Share 消耗。重启保留已持久化快照，不恢复进行中的队列；过期观察不能作为新周期的 fresh 证据。

现有 request reservations 共用进程父账本，默认 `TOKENSWITCH_PROCESS_MEMORY_BUDGET_MB=0` 仅观测，可按部署测量配置硬上限。父预算不足时子预算不增加，当前请求保持 sticky exhausted；缩容和 RAII 释放不受阈值下降或 exhaustion 阻挡，Bytes 的共享 owner 只记一次。指标 `tokenswitch_process_resident_memory_*` 是逻辑保留字节及 owners/rejections，不代表 RSS，配置、运行库内存和尚未接入的独立缓存不在这个口径内。各 Provider 的缓存归属和容量验收仍需逐类 review。

Codex 独立缓存也使用同一父账本：模型目录按模型/能力字符串及固定容量索引保留 owner；previous-response 缓存另计 JSON 分配容量、完整 scope、索引估值与 tombstone。其原有 64 MiB/8 MiB 上限继续指编码字节，新 `current_retained_bytes` / `high_water_retained_bytes` 指标与之区分。缓存容量拒绝不会改变账号健康或触发重放；所需 previous-response 上下文缺失仍沿用原有严格拒绝合同，不能退化成新会话。

previous-response 注入的临时工作集与长期缓存分开核算。state 在持锁回调中借用缓存，proxy 先准入再复制工具项，不再深拷贝整个缓存或当前 input。JSON 解析前使用有界结构估值准入，成功后以 retained capacity 加工具配对索引估值调整；lookup 完整 scope 临时 key 也在克隆前预留。去重/清理/合并与精确长度的再序列化都有请求/父预留。HTTP 输出接回现有 Bytes owner；WS 输出预留移交到 turn normalized owner。当前处理容量不足时保留 capacity 错误，不伪装成 required-context miss、不处罚 Provider，也不触发 HTTP replay；真正身份隔离或缺失上下文仍保留原有严格合同。解析器/集合索引仍是逻辑估值，不能等同 RSS。

WS reader 在活动 turn 使用原请求 reservation，在空闲期使用父 reservation；帧排队后切换 turn 不改写其 owner，也不重复计费。完整读消息随 owner 一起移交，最后释放时才归还；读队列满时等待中的帧也被核算。连接 wrapper、队列槽位和连接池索引使用有界逻辑估值，reader/writer 任务持有共享 owner，abort 后任务真正退出才全部释放。空闲帧超过父预算时丢连接、走本地 capacity 错误，不重放生成；缓存索引无法准入时仅不缓存连接。

referral 的会话 key/entry/索引 owner 随缓存和进行中的客户端 clone 保留，淘汰不提前释放仍在使用的 owner。原有 64 会话、每 host 最多 2 个 idle 连接继续生效。Reqwest 的 cookie、TLS、HTTP 池和 Tokio/Tungstenite 内部占用不在直接可核算范围内；索引估值也不是精确 allocator 数字，仍需结合实际 Server RSS 采样决定部署硬阈值。


## 压缩候选的初始测量（R4-CX-05，未启用新 wire）

独立探针 `scripts/bench/codex-request-compression.py` 只用宿主 libzstd 3级压缩合成 JSON，不启动 Server、不发请求、不执行参考项目；冻结数据见 `assets/contract/codex-r4-compression-probe.json`。本次每组51次、libzstd 1.4.8，背景有 Rust 编译与后端测试；输入和探针 SHA-256 已记录，解压逐字节一致。下表是编码器 CPU 与 body 字节，不能解释为真实传输、Rust Server RSS、TTFT、取消释放或厂商接受性。

| 合成样本 | 原始 body | zstd body | 编码 CPU p50 / p95 / p99（ms） |
| --- | ---: | ---: | --- |
| short | 55 | 64 | 0.004349 / 0.004489 / 0.00547 |
| long_history | 976896 | 4138 | 0.187492 / 0.222197 / 0.33589 |
| tool_history | 1467494 | 400524 | 7.519249 / 7.588899 / 7.672596 |
| base64_entropy | 1048625 | 786942 | 1.402079 / 1.538795 / 1.608276 |

短请求出现体积增大，工具历史有明显 CPU 成本；高度重复的长历史压缩率不能代表所有真实请求。各 worker 的峰值 RSS 增量约 0.4～4.0 MB，只反映此 Python/libzstd 探针的构造、压缩和回环校验。当前继续保持原有出站编码，未新增 Content-Encoding、协商式下游压缩或 WS 压缩。同输入实际Server的四路径时间/取消/慢读与整进程RSS已独立冻结，见下文；该基线没有启用压缩，也不能证明压缩后网络收益或真实端点接受性。本轮决定维持当前编码并关闭候选；未来启用仍需端点/rail接受回执、codec scratch预算及flush/重试合同，不采用通用400/415后明文重发。


## message phase 的映射与回放边界（R4-CX-01）

| 路径 | phase 合同 |
| --- | --- |
| 原生 Responses 请求、JSON 与 SSE | 保留原 message item 的 phase；工具和真实 reasoning 走各自原有路径 |
| Responses → Messages | commentary/final_answer 均为公开 text；每个 message item 独立文本块，保留顺序。标准 Messages 无 phase 字段，回放只能恢复普通 assistant 文本 |
| Responses → Chat | commentary/final_answer 按顺序合并为标准 content；真实 reasoning 仍独立，标准 Chat 无 phase 字段，不能从 content 反推原阶段 |
| Responses 历史 → 其他协议 | 明确降级为普通 assistant 文本；不制造 phase、thinking 签名或 encrypted_content，也不增加依赖私有 marker 的旁路协议 |

流式转换按 item identity 捕获 commentary/final_answer；稀疏 done 缺 phase 时保留已捕获值，冲突或未知值归为固定 unrecognized 分类，不保留任意原字符串。原有每 item 的 delta 去重继续使用；独立 completed 集合保证 done-only 的最终回答仍输出一次，重复旧 item 的快照不能关闭更新的文本块。缺 phase 的旧请求继续使用普通文本规则。

`tokenswitch_responses_phase_downgrade_total` 仅使用有界 target、direction、phase 标签，每次转换对每种显式阶段最多记录一次，区分请求历史降级和响应降级。没有以公开 commentary 冒充 reasoning；真正的 encrypted reasoning 仍使用既有带认证封装回放，文本与工具不借用其签名。转换状态中的 phase、item identity、去重集合、工具参数及 usage 保留量计入单请求预算和进程父账本；没有新增跨请求 phase cache。此合同有意保留文本，不承诺在缺少标准载体的协议上无损恢复阶段。


## 转发时间观测（R4-CORE-03）

按请求编号关联 Router 隧道发送、收头、首包与 Client 准入、模型清单命中、美元准入、实际内容和终态写入。Router 入口编号与下游请求编号在隧道发送时关联。计时使用各进程单调时钟，跨进程比较时分别看阶段差值。账号周期统计只在同一个已加载账本内复用，按 Share、用户、周期及其来源和版本隔离。更新读取新增版本并替换旧贡献，恢复或大跨度变更时重新汇总。美元准入仍在数据库事务内核实。

`tokenswitch_forward_milestone_seconds` 记录本地单调时钟里程碑；`scope=request/attempt` 分开统计。HTTP request 的起点是进入转发器，已经过 API 入口鉴权和 body 接收；WS 每个 `response.create` 从收到数据帧开始，连接握手前的入口处理不在该 turn 内。attempt 从本次准备开始，重试等待另计，不重置 request 起点。原有 `first_token_ms` 起点和用量合同保持不变。

| phase | 含义与适用范围 |
| --- | --- |
| admission / send_started / headers | 已通过 Share/账号转发准入、开始发请求、收到 HTTP 或新 WS 握手响应头；复用 WS 连接不虚构新响应头 |
| value_admission | 请求通过计价检查或无需美元计量，等待时间另记为 value_quota |
| first_event | 首次识别到 Responses 协议事件，包含启动事件 |
| first_semantic | 沿已有审核分类观察到首个 Business；metadata、control、心跳、空启动和单独终态不制造内容，未知事件仍按既有保守分类 |
| http_body_handoff | 非空 data frame 交给 HTTP Body 的调用方；不证明 socket 写完或客户端已读 |
| upstream_write_completed / downstream_write_completed | 本地 WS sink 的发送操作返回成功；队列项绑定入队时的 attempt，保守 `Sent` 返回不代替 writer 成功 |
| terminal | attempt 的语义终态；request 只发布最终接受 attempt 的终态时间，失败后恢复的中间 attempt 不提前结束 request |
| owner_released | 最后一个已核算的 request budget owner 销毁；尚存 Bytes clone/slice 或 actor 持有者时不提前报告，不能解释为全进程 RSS 已归还 |

`tokenswitch_forward_wait_seconds` 区分 retry、headers、upstream_read、upstream_write、downstream_write、downstream_demand、cancel_drain。读取区间限于实际等待调用，不跨 HTTP yield 把下游暂停算成上游读取；downstream_demand 是两次取 body 之间的时间，不是 socket 写耗时。cancel_drain 只表示明确取消至已核算 owner 的末次释放，不代替异步用量结算完成。并行区间可能重叠，不得相加成 request 总耗时。

`tokenswitch_forward_timelines_total` 和 `tokenswitch_forward_duration_seconds` 使用 complete/incomplete/failed/cancelled/retried/unfinished 有界结果；未归类异常及没有受审核终态的路径保留 unfinished，不推断成功。所有新标签仅含固定 Provider 类型、surface、scope、phase、result，不含账号、用户、session、response ID、模型名或工具参数。这些观测不驱动重试、终态、token、Share 限额或 Provider 健康策略。部分功能关闭时可缺少相应里程碑。

本切片只证明上述观测与既有转发/资源语义的离线合同。同输入实际Rust Server的p50/p95/p99、取消、阻塞与整进程RSS已完成下文的离线测量；它不证明生产提速或厂商接受。本类选择本轮保持现有HTTP/下游/WS编码，真实接受性继续live_pending。


## 实际 Server 测量与本轮压缩决定

Linux 回环测试使用真实 API router 和签名 Share 入口，账号、请求和上游都由本机模拟。测试启动前核对 HTTP 和 WebSocket 的回环地址。测试子进程只在临时目录启用 SQLite 权限账本，清除显式出站代理并将进程内存预算设为仅观测，不修改运行中的服务。

修改探针脚本、输入生成器或 Rust 测试装配后，在仓库根目录重新测量并导入报告。

```bash
report="$(mktemp)"
python3 -B scripts/bench/codex-server-probe.py --samples 101 --output "$report" &&
  node scripts/bench/record-codex-server-probe.mjs "$report" &&
  node --test scripts/audit/codex-server-probe-contract.test.mjs &&
  node scripts/audit/audit-codex-reference-delta.mjs &&
  rm -- "$report"
```

导入命令会先核对探针源码摘要、输入、样本数、请求结果和资源释放记录，再将报告写入 `assets/contract/codex-r4-server-probe.json` 并同步 `codex-reference-delta.json` 中的报告摘要。提交的报告只保留测试程序文件名和摘要。使用 `--samples 3` 可以做功能自测，样本量不足以更新正式报告。

正式测量覆盖原生 WebSocket、WebSocket 回退 HTTP、HTTP SSE 和 HTTP JSON。19 个普通及取消场景各测 101 次，3 个慢读场景各测 31 次，共 2,012 次，每次请求只允许一次模拟上游生成。每个场景另排除 5 次预热，等最后一个请求内存持有者释放并收到高水位回调后再开始计数。分位数采用 nearest-rank 算法，31 次慢读的 p99 等于该场景的最大值。

首个语义内容、客户端首到达、终态、WebSocket 写入完成、取消后的资源释放分别统计，操作等待时间可以重叠。WebSocket 每轮延迟不含握手，HTTP 转发延迟不含之前的 API 接收和鉴权。输入字节在封装为 WebSocket 消息前计算，规范化后的上游应用字节另计，均不包含传输封装。

慢读场景使用 16 个 512 KiB 消息项和稀疏终态重建。单个 SSE 待处理事件的上限仍为 2 MiB。客户端每次读取后等待 5 ms，并核对 8 MiB 负载。报告的 RSS 包含同一调试进程中的服务、模拟上游、客户端、采集器及分配器保留的内存。各场景峰值见报告的 `rssSampledPeakBytes`。该结果不能用来推断生产容量、提速幅度或厂商支持情况。HTTP 和 WebSocket 继续沿用现有编码。启用压缩前仍需验证端点支持、临时内存预算、协商、流式刷新、重试和传输收益。
