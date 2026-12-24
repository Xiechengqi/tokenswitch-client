# WorkBuddy OAuth

> 状态：权威实现合同。本地 `fixture_verified` 与真实 `live_pending` 分开管理；没有真实账号回执时不宣称厂商接受性。

WorkBuddy 是腾讯办公 Agent 产品，与编程产品 CodeBuddy 分开注册。`workbuddy_oauth` 使用 `family.workbuddy_oauth`、`claude.workbuddy_oauth` / `codex.workbuddy_oauth` 和 `special.workbuddy_oauth`。固定绑定一个个人 Account，站点仅 `cn` / `intl`。不引入账号池、站点切换、跨 Provider/Account fallback 或桌面任务编排。每日签到独立于推理，两站的资格和默认策略见下文。

连接探针维持 1 token 输出上限。Codex 的预期输出上限终态仅在本次探针设置了上限、`response.incomplete` 的状态/原因为 incomplete / max_output_tokens 且 usage 证明达到该上限时视为健康；其他 incomplete、错误或真实断流仍失败。此检查不改生产推理的 partial-response 语义，详见 [CodeBuddy 测试合同](codebuddy-oauth.md#2026-11-02-自动模型测试与账号展示)。

| 策略 | CN | Intl |
| --- | --- | --- |
| 原生登录 platform | `workbuddy` | `workbuddy-ai` |
| OAuth / refresh origin | `https://www.codebuddy.cn` | `https://www.workbuddy.ai` |
| 推理与目录 origin | `https://copilot.tencent.com` | `https://www.workbuddy.ai` |
| generation / 主目录身份 | 受审 CLI 2.142.0 | 受审 CLI 2.142.0 |
| 编辑页只读对照 | Desktop 5.13.1 + CLI 2.185.0 | Desktop 5.12.5 + CLI 2.181.0 |
| refresh source | `plugin` | `plugin` |
| 套餐 origin | 根据同站受审 token domain 闭合映射 | 根据同站受审 token domain 闭合映射 |
| 官方逐请求用量 origin | `https://www.workbuddy.cn` | `https://www.workbuddy.ai` |

产品、站点、认证平台、目录身份、推理身份和套餐来源独立建模。登录和旋转刷新后的 `/v3/config` 企业身份校验使用目录 origin，不能向国内 OAuth origin 误发目录请求。原生登录得到的凭据走 CLI 推理通道的联合接受性仍待真实验证。更高版本 / Desktop catalog 身份和新原生模型不能仅凭参考代码启用，旧 CodeBuddy CB-N4 门禁不变。

管理 REST：`POST /api/accounts/workbuddy/login/start|poll|cancel`；start 请求 `{ "site": "cn" }`，poll/cancel 请求 `{ "flowId": "..." }`。Web 通过现有 `auth_start_login` / `auth_poll` / `auth_cancel` 命令选择 `authProvider=workbuddy_oauth`，共用本仓 ManagedAccount UI。cookie jar、principal 绑定、TTL、poll lease、取消和容量上限沿用公共生命周期；另一产品的 route 不能读取、取消或完成该 flow。

供应商 Bundle 的可选 `buddyLoginSite` 保存新登录／导入的 `cn` / `intl` 偏好，与 CodeBuddy 共用管理合同。保存采用现有原子提交及版本校验，旧请求省略时保留原值。旧记录默认采用精确绑定账号的实际站点，再回退国际站；派生值不写草稿。UI 独立显示实际账号站点，登录／导入期间固定本次站点并互斥锁定控件。此偏好不修改已有 Account 的站点、身份、目录或转发 endpoint。

认证中心独立显示 WorkBuddy OAuth 与 CodeBuddy OAuth，沿用服务端 capability 门禁和已有账号接口。新登录／导入站点按产品保留在当前页面，折叠后保留、离页或刷新后重置，不修改供应商偏好或绑定；列表逐账号显示实际站点与安全显示名称，未知站点不推断。登录、导入及默认／删除／退出操作保持产品隔离和被引用账号保护；导入跨表单卸载成功时仍刷新共享缓存，但不能恢复旧表单状态。该接入只完善既有管理入口，不更改反代协议或账号身份。

Account ID 使用独立 `workbuddy-` 命名空间，稳定身份是 product × site × uid × enterprise。旧 CodeBuddy ID 与绑定保持；domain 同站品牌轮换不触发跨产品合并。相同 refresh token 在两个产品之间只允许一个 owner，避免旋转刷新竞态。导入要求显式 providerType、accessToken、refreshToken、profile.site/domain/uid；`productPlatform` 必须与产品和站点匹配。Server 不能解密桌面 `$wbEncrypted` 导出，应重新原生登录。extraHeaders 和任意 endpoint 覆盖不参与身份。

Claude Messages 和 OpenAI Chat / Responses 的 stream/nonstream 使用共同 canonical bridge，文本、工具、推理和图片输入能力由精确实时目录决定。公开 `/v1/models` 和管理发现复用相同 runtime、空目录语义、128 项 singleflight、8 分钟 fresh / 24 小时 transient-only stale；产品 Profile / Driver 进入 fingerprint，Account providerType 进入身份 digest。认证/协议错误 fail closed。只允许一次业务输出提交前的同账号 401 恢复；错误、取消、DONE+EOF、实际 usage 与内存边界见 [CodeBuddy 合同](codebuddy-oauth.md)。图片输入须由实际模型的 `supportsImages=true` 授权；图片生成、企业和未受审模型保持关闭。

`auto` 使用绑定账号的有效 CLI 目录：站点默认 ID 只有在目录启用且能力相容时优先，否则按 CLI 上游顺序选择满足请求能力的文本模型；显式 ID 不替换，空目录生成前拒绝。单模型健康检查遵循配置的上游模型，避免全局 GPT 模型/effort 覆盖；透传模式保留显式测试覆盖，未配置则为 `auto`。成功返回的检查结果及健康记录显示实际解析的模型，内部响应元数据不增加上游或下游 wire header。

账号公开视图新增可选 `displayName`：真实邮箱 → 脱敏手机号 → 昵称/名称 → 本地 ID；`email` 保持邮箱语义。已保存昵称的旧账号无需重新登录。登录/显式导入承载可选手机资料，正常旋转刷新在既有 `/accounts` 身份读取中回填；UID/enterprise 校验成功后才合并非空显示字段，缺失或不可显示字段保留旧资料。显示资料不改变账号 ID、产品/站点身份、认证代次和 Provider/Share 绑定；公开接口不返回原始手机号或完整 profile。

官方 credit 用量与本地 token 计量分开。按站点时区扫描近 31 个自然日，固定 `pageNum=1`，满 3000 条用最大时间推进含边界的 `startTime`。以归一时间与 `requestId` 去重，按时间和请求 ID 倒序保留最新 100 条明细。只有确认窗口耗尽才标记 `complete`。管理端对短页缺行或到达页数上限显示 `partial`，同秒饱和或游标无法推进显示 `stalled`，接口失败或坏行显示 `unavailable`。未完整扫描时保留已取得的套餐，隐藏用量总计，Share 公开摘要统一显示用量不可用。原始 prompt、账号私密字段和凭据不能进入日志或回执。

Client 和 Router 按当前 WorkBuddy 账号的单份快照汇总积分。注册奖励、签到、基础包及其他名称的
账号级 credits 合并为一项。仅累计金额有效、仍有余额且未到已知失效时刻的批次，分别求和后再显示
“已用/总额”。悬浮详情补充剩余积分。已用完或已失效的批次从分子、分母和详情一起移除。
全部用完显示“暂无可用积分”，缺少有效数据提示余额暂不可用，只有过期余额时提示待刷新。

摘要只显示上述批次中最早的未来 `expiresAt` 倒计时，悬浮详情仅显示同一时刻的本地日期时间。
部分期限缺失或数据不全时标注“最近已知到期”，没有可用期限时显示“到期时间未知”。
周期重置 `resetsAt` 不参与选择。原始包名、金额、各批期限与周期仍保留在账单快照中。
官方今日和本月用量独立展示，采集时间和统计窗口与积分包可能不同。两者均与 Share 本地 Token/USD 配额分开。
Router 新字段须显式协商，旧 reader 省略；具体字段、刷新和回填规则见
[Buddy 展示合同](codebuddy-oauth.md#2026-11-03-资源包与官方请求用量展示)。

## 2026-12-12 固定账号的认证恢复与模型选择

WorkBuddy 与 CodeBuddy 均按发起登录时的站点验证令牌和账号域名。单次凭据须来自同一对象，别名冲突或多份凭据会被拒绝。有效期同时提供相对秒数与绝对秒或毫秒时间戳时采用较早者。刷新后仍先记录轮换回执，再校验身份。目录、额度与生成的 401 恢复绑定账号实例和令牌代次。其他请求已经换新的凭据可直接复用，重建账号后旧请求失效。含输出、工具调用、用量或无法确认完整性的结构化错误响应不重放。

只有临时故障可以使用同一作用域内未超过 24 小时的旧目录。管理端区分全部、可选和受限模型。Desktop 对照只用于解释差异，不参与计费、生成和选模。未知推理能力或缺少唯一默认档位时保留不可选提示。公开目录仅公布可调用项并保留固定模型及别名约束。参见[账号模型发现与调用准入](codebuddy-oauth.md#账号模型发现与调用准入)。

早期接入参照 `cli2api@fb2eb35`、`workbuddy-switch@22b318c`、`workbuddy-cliproxy@6528fdc`、`codebuddy2openai@8804ad6`。当前复核的提交、出站身份和模型编码依据见[协议证据](protocol-evidence.md)。


`POST /api/accounts/buddy/import` 与 Web `auth_import_buddy` 共用本地校验，输入为 `{providerType, site, payload, preview}`。支持官方 `exportType=WorkBuddy-accounts`、Hub `format=workbuddy-accounts`、无标签账号包、裸数组和单条凭据。条目可以使用扁平 camelCase/snake_case 双 token 或嵌套的 `{account, auth}`，每次最多 32 个账号、1 MiB。

导入按所选产品和站点核对登录平台、域名、`realm` 和 WorkBuddy Switch 的 `variant`。Hub 的 `product` 描述生成身份，`apiKey=true` 标记的静态密钥账号会被拒绝。预览返回脱敏账号摘要。确认导入时在写入锁内验证整个候选副本，再一次持久化。条目校验或旋转令牌归属冲突会拒绝整批写入，错误以从零开始的 `accounts[i]` 标出。输入中的 endpoint、header 和 raw 字段均不导入。Web 切换产品或站点会清除导入内容和预览，导入期间锁定站点，成功后刷新账号、套餐与额度视图。

本轮整体 review 已修复 WorkBuddy→Claude 的提前终止、后台额度刷新遗漏、额度卡手动刷新使用旧产品、公开目录遗漏出站检查、现代套餐错误分类丢失、官方明细缺失请求 ID 导致少计等问题。回归包含产品 × 站点 × 四入口 × 流/非流、签名 Share 目录、原生登录 platform/cookie、刷新与第二次 401、取消与截断、导入预览/原子回滚/持久化、同 UID 隔离和历史重复 token 刷新前拒绝。

独立真实回执合同为 `assets/contract/workbuddy-protocol.json`。schema 4 / harness 5 绑定两个 Provider、两份目录，以及 Messages、Chat Completions、Responses 各自的流式和非流式请求证据。每项有实际路由、请求体摘要与终态。WorkBuddy 使用独立的账号作用域、摘要命名空间和环境变量。国内与国际分别运行 `node scripts/smoke/workbuddy-real-receipt.mjs --site cn` 或 `--site intl`。仓库外私有回执和真站绑定的要求见[验收手册](../acceptance/real-acceptance-runbook.md)。

2026-11-02 前一轮 WorkBuddy 接入验证：Rust 全量 4137 项通过、3 项既有忽略；Node 审计 2111 项、smoke 单测 13 项、Web 单测 289 项全部通过。格式、Clippy、类型检查、前端构建、契约及文档审计、本地启动 smoke 通过。离线 readiness 的 failures=0，但缺真实输入时 decision=blocked；双站真实验收仍为 live_pending / blocked_inputs，未执行部署，不据此宣称发布就绪。


2026-11-02 magpie 对比后的既有能力增强：产品独立的 CLI 身份策略进入缓存指纹；目录按实际 `cli` 通道筛选；补齐输出上限别名、保持约束的工具 Schema、11140/11153 分类、未知业务码的 HTTP 状态保留及明确带时区的重置时间解析。套餐 paid/free 采用有界完整分页；缺页明细不能覆盖汇总，积分失效与周期重置分开。账单无时区时间按 UTC+8 解析，查询窗口策略保持既有站点设置。请求准备减少重复 JSON 解析与完整克隆，保留内存、取消、终态和恢复边界。详细上限与语义见 [CodeBuddy 合同增量](codebuddy-oauth.md#2026-11-02-既有-buddy-能力补强)。

此次参考固定为 `magpie@834c6c7dfe6a6c1dc8c98fb2141105962908377f` 和 `opencode-workbuddy-auth@0.2.11` 源码提交 `486a68a54f7300e230023322bb1deb7d952fc310`。Desktop 5.9.3 / CLI 2.165.0 身份、CN 登录 origin 变化与两站查询窗口变更仍等待独立真实回执，不自动启用。新增项仅补强现有反代，不新增账号池、服务端会话、原生 Messages 上游、媒体、搜索或桌面能力。


本轮整体 review 覆盖产品/站点隔离、目录授权、参数与 Schema 的约束保持、账单完整性与脱敏、请求内存和终态恢复。已修正满页达到 TotalCount 仍需尾页探测、legacy 到期时间误报重置、跨明细资源重复计量与订阅周期关联，并使取消回归检查实际产品的账号租约。包 ID 冲突、总量漂移、多周期明细无法确定、缺 summary 等不确定状态保持失败关闭。

离线分配测量使用本轮开始前的源码快照与当前实际 payload 函数，合成 1 MiB 用户文本 + 8 轮各 256 KiB 的完整工具结果；每组 20 次、独立进程重复 3 组。额外申请堆内存峰值从 6,326,396 降至 3,165,166 字节，累计申请从 189,830,780 降至 63,422,740 字节，输出长度与摘要一致，轮次结束后无残留。该结果仅涵盖 payload 准备的分配请求，不含 allocator 开销、HTTP/TLS 或服务 RSS，不外推真实推理时延。


本轮最终验证：Rust 全量 4155 项通过、3 项既有忽略；Clippy（all targets，warnings as errors）、cargo check、cargo fmt 与包含 include! 源文件的 rustfmt 检查通过。`scripts/static-checks.sh` 全部通过，包含 Node 审计 2111 项、smoke 单测 13 项、Web 单测 289 项、前端类型检查、Provider/Writer/覆盖矩阵与文档/边界审计。全量验证同时修复了一处既有 USD 测试夹具：先启用 SQLite 再写关联 Provider，失败写入后比较完整旧授权列表，保留自动 owner 授权；未修改对应业务实现。离线 readiness 为 failures=0、decision=blocked，真实输入/部署检查仍未满足，不构成真实接受性或发布批准。

本轮 `scripts/smoke/smoke-local.sh` 启动验证通过；首次调用因初次编译超过脚本 30 秒启动等待而中止，预先完成可执行文件构建后重跑成功。所有最终源码与 review 时冻结的 Rust 摘要一致；验证阶段未部署，双站真实验收保持 `live_pending`。

## 2026-11-04 目录默认推理与 Claude CLI 兼容

两类 Buddy Driver revision 4 均采用 Registry 的 `buddy_upstream_default_v1`，覆盖 Claude、
Codex Chat/Responses 的流式与非流式。忽略客户端请求级推理档位、预算和开关（含 none、
thinking.disabled 和合法冲突），在最终模型选定后显式发送精确目录默认档位。结构/类型
非法仍 400；默认按 defaultEffort → 旧 effort → 唯一档位解析，不猜菜单首项。明确非推理
模型省略参数，未知/多档无默认的固定模型在出站前 502，auto 按既有约束跳过该候选。
固定模型、账号/站点、工具/图片权限、历史思考、其他设置和严格终态保持。策略进入运行
指纹，既有 Provider 自动生效；API/选择器只读展示默认值，不增加配置开关。

本次 CN 对照中 kimi-k3-1 默认 medium、deepseek-v4-pro 默认 high；完全省略参数可调用，
但观察到的 reasoning tokens 与显式默认不同，不能保证同等推理能力。因此不使用纯省略
替代目录默认。该单账号观察不代表 CodeBuddy/国际站或新二进制的完整真实验收。

11128 独立处理：Claude→Buddy 只清理首条 system 开头的合法 `x-anthropic-billing-header:`
CLI 元数据行/块（须含 `cc_version` 与 `cc_entrypoint`），并规范逐字匹配、独占一行的默认
Claude Code 身份句。CN 同账号对照证实保留该 billing 元数据仍会被上游拒绝；其他指令、
正文、工具数据、非开头或不符合元数据格式的同名文本保持。不因 11128 刷新或重试。
完整合同见 [CodeBuddy §5.6](codebuddy-oauth.md)，
目录/最小对照证据见 `docs/provider/protocol-evidence.md`。

2026-11-17 新增 DeepSeek Harness 自述指纹的窄范围兼容：经 WorkBuddy OAuth 的 OpenAI
Chat 请求若携带 `powered by / built on …`、`DeepSeek Harness Web GUI` 描述、`@` 文件引用
等已核对指纹，会在 canonical Chat 边界被中性化；`developer` 角色映射为 `system`。
仅作用于 system / developer / assistant，user / tool / reasoning / 工具参数保持原样；
不因 11128 刷新或重试。这是对 R4「WAF 字串重写均不采纳」的**明确授权窄例外**，
不是通用改写；出站头和探针不变，双站真实验收仍 `live_pending`。
详见 [CodeBuddy 文末同日章节](codebuddy-oauth.md)。

## 2026-11-04 国际站目录与套餐兼容

实时目录中 `onlyReasoning=true` 优先于同时出现的 `reasoning.canDisableThinking=true`：
有效的关闭推理能力固定为 false，继续使用目录声明的默认档位。此组合不再导致整份目录失败；
非法类型、明确非推理却携带推理配置、none 与强制推理冲突、默认不在允许档位内仍失败关闭。
既有受审模型范围、精确产品/账号/站点绑定、CLI 身份和终态合同保持。

现代套餐查询的 paid/free 码表补齐受审国际商品码，恢复原被漏掉的官方名称与周期信息。
真实 PackageName 优先；summary 缺少名称或名称等于编码时，006 / 035 分别回退到受审的
“CodeBuddy 个人体验版” / “版本基础用量”，未知码不猜名称。金额和期限只用上游证据；Server Web 现采用最近积分失效提示，
周期重置独立保留在原始快照中。归一后的数据沿既有配额快照同步给 Router，不新增 Router 侧码表。
真实只读对照确认同一 Intl 账号可取回 `Bonus Pack` / `Free Plan Subscription` 和各自
期限；这不等同于完整反代调用或远程部署验收，详见 `docs/provider/protocol-evidence.md`。


## 中国站个人账号每日签到

供应商配置页的“账号运维”卡片显示操作账号，提供“自动签到”开关、`HH:mm` 签到时间和“立即签到”。点击开关即按账号保存。修改时间后才显示“保存时间”，无需再保存供应商。卡内显示今日状态、下次执行和最近确认时间，失败或暂停时显示相应提示。页面已移除签到的“最近记录”，服务端继续保留回执和待确认状态。收起卡片后显示已保存的签到时间、关闭或暂停状态。供应商列表仅显示摘要，认证中心和 OAuth 登录组件没有签到操作。重新授权提示独立于“账号运维”的展开状态。

同一账号的 Claude、Codex、Gemini 供应商和分享共用策略、尝试次数和确认结果。新增、复制或更改绑定时先保存供应商，页面只允许操作已保存且身份版本匹配的账号。仅打开页面或展开卡片不会写策略或发起签到。

首次保存并启用中国站个人 WorkBuddy 绑定后，默认开启自动签到，起始时间为每天北京时间 09:00。后台启动、恢复或前次写入中断后也按保存的绑定补齐策略。没有策略或仅有手动记录（`revision = 0`）的账号采用默认值，保留历史、待确认状态和当日预算。显式保存过的开关和时间（`revision > 0`）保持原值。最后一个有效绑定停用或移除时暂停自动提交，策略仍保留。国际站、企业和 CodeBuddy 账号均不参与中国站默认策略，新增登录的站点偏好不影响实际资格。

`enabled` 表示保存的开关。`effectiveEnabled` 和 `pauseReason` 标明当前能否调度以及暂停原因。查看 `nextScheduledAt`、`nextRetryAt`、`lastAttemptAt`、`lastConfirmedAt`、`attemptsToday` 及 `lastErrorCode` 可区分尚未到点、已确认、受限和凭据失效。时间戳以毫秒计。后台以稳定脱敏账号引用记录排期、执行、确认、暂停、恢复、重试和失败事件。

### 供应商重新授权

管理端模型发现和额度刷新遇到供应商凭据失效时返回 HTTP 422 `provider_reauthorization_required`，登录流程失效时返回 422 `provider_oauth_flow_expired`。管理会话失效仍返回 401。席位或套餐拒绝、限流和临时故障分别按 403、429、502 或 503 处理。签名模型目录与推理接口继续使用原有错误合同。

若刷新遭到 `12153 invalid_grant` 拒绝，后台保留首次终态诊断并暂停自动签到。可在 Client 的“认证”弹窗中展开 WorkBuddy OAuth 或 CodeBuddy OAuth，点击对应账号的“供应商账号需要重新授权 · 站点”。在该行打开授权链接，使用原账号完成登录。弹窗会自动刷新账号及相关视图。可在该行取消授权，收起该产品或关闭弹窗也会取消等待中的授权。缺少实际站点或完整身份信息时只显示提示。

此入口与供应商配置页的“重新授权原账号”都使用原产品、实际站点、账号 ID 和身份版本，保留新登录／导入站点偏好。服务端在开始及写入时核对账号版本，返回账号的 UID、站点及企业身份须与原账号一致。账号已变更时返回 409 `provider_reauthorization_mismatch`，保留原绑定。重新授权成功后，到期且当日未确认的任务按原预算恢复调度。

### 签到请求与恢复

固定 `https://www.codebuddy.cn`，POST `{}` 到 `/v2/billing/meter/checkin-activity-status`；仅 HTTP 404 回退 `checkin-status`。只有显式布尔“未签到”才提交 `daily-checkin`。缺字段、非法类型或矛盾状态不得视为未签到；HTTP 400 的明确“已签到”单独归一化。结果区分 success、already、inactive、authentication_required、retryable_error、error、unknown，不记录上游原文或凭据。上游活动不可用与 token 过期分别分类。

WorkBuddy 和 CodeBuddy 共用每日签到排期。每个账号每天从保存的 `HH:mm:00` 起随机延后 0–600 秒，包含两端。例如，设为 09:00 时，计划时间在 09:00:00 至 09:10:00 之间。若当天剩余时间不足，随机范围只覆盖当天剩余的整秒。调度器按账号 ID 和调度时区的本地日期生成稳定偏移，同一天刷新或重启不重新抽取。

夏令时切换时，重复出现的设定时刻取第一次。若设定时刻被跳过，从当天的下一个有效时刻起算。若切换直接跳至次日，当天没有可用的签到时段，跳过当天排期，次日按正常设置执行。

“下次执行”显示服务端 `nextScheduledAt`，精确到秒。后台在下一次计划时间或一分钟后重新检查，取较早者。启动时补跑当天已到期的任务。手动“立即签到”、首次只读核实时区、失败退避和待确认查询不额外增加随机延迟。

签到前先持久化意图，账号操作锁、文件锁、身份 generation、进程内 incarnation 和站点/domain 保护并发、删除重建及过期回写；客户端断连不取消拥有者任务。超时、5xx 或不明确的提交响应记录 unknown，下次仍先查状态；尊重 Retry-After，按 5/15/60 分钟退避，每账号每天最多 6 次。自动关闭或时刻未到不启动新的自动签到；关闭后不撤销已发出的请求，结果仍记录，待确认意图仍可后台只读查询，明确未签到时不补发提交。跨北京时间午夜的响应不能确认新一天签到。

确认成功或已签到后，只刷新真实资源包，保留官方请求用量及其采集时间，不扫描历史请求；资源刷新失败单独标记待更新，最多 6 次、间隔 15 分钟。签到不凭空增加额度、不清除推理冷却、不重置分享额度，也不计入请求消耗。策略、待确认意图及最近结果随既有账号存储在 JSON / SQLite 中持久化，最近日志限制 30 天 / 100 条。

管理员 REST 为 `GET /api/accounts/:id/checkin?authIdentityGeneration=N`、同路径 `PUT` 策略（`authIdentityGeneration/revision/enabled/time`）及 `POST` 手动执行（`authIdentityGeneration`）。Web invoke `auth_get_checkin` / `auth_set_checkin_policy` / `auth_checkin` 使用相同编排与管理员鉴权，额外携带 `accountId`；GET 只读缓存，不触发网络。账号变化或旧 revision 写入返回冲突。

协议证据为 `workbuddy-switch@22b318c1f44b335c2222e444abcc2d0f74e160f7` 与 `cli2api@28ddb2fb8f0fa3c3563105130bab6c330ff551e1`，完整固定来源见本仓 `workBuddyCheckinExtension`。历史 CB-R2 拒绝记录保持；原有授权只覆盖中国站个人账号签到。国际区独立扩展见下节。真实账号签到、奖励额度和期限验收均为 `live_pending`，本地 fixture 不替代真实回执。

## 2026-12-21 国际站个人账号每日签到

[官方签到说明](https://www.codebuddy.ai/docs/zh/workbuddy/check-in-credits)指定从 WorkBuddy 桌面端头像菜单参与，使用脚本或接口刷取奖励可能导致取消资格或追回奖励。优先引导桌面参与。原有 WorkBuddy 定时策略默认关闭，保留用户已保存的设置。活动回执、时区及第三方操作许可仍待核实。CodeBuddy 国际个人账号使用[独立的签到条件和计费域](codebuddy-oauth.md#国际个人账号的签到权益)。

国际个人账号按已保存的 WorkBuddy 身份选择 `https://www.workbuddy.ai`。首次绑定、打开设置和手动执行均保持自动签到关闭。在“账号运维”点击“只查签到状态”可单独核对。调用原有 POST 或 `auth_checkin` 时传入 `statusOnly: true`，只查询厂商状态，计入每日六次访问预算。状态只读查询与提交结果分别标记为 `status` 和 `submit`。若当天最新结果有回执，卡片显示来源、积分和连续签到天数，零值保留，缺失值显示为未知。

国际站使用候选状态路径 `/v2/billing/meter/checkin-activity-status`。只有官方明确返回布尔未签且无活动终止、验证或资格限制，手动操作才可提交 `/v2/billing/meter/daily-checkin`。404、无有效状态或响应冲突时停止，不切换主机或尝试国内备用路径。未知结果先只读核对。只有状态接口提供可解析的站点时区后，才能显式开启定时签到。发送时复核时区和绑定，按该时区归属业务日。未确认时区时 UTC 仅用于本地尝试预算。没有站点日期证据时不显示已确认的“今日已签”。

未确认活动时区时，已签到回执只显示上次核实结果。页面允许只读核实，禁用“立即签到”。旧客户端在此状态下再次请求提交时，服务端也只核实状态。首次确认或更改时区后，不沿用旧时区或 UTC 兜底生成的确认日期。

两站均以明确回执判定重复签到。“签到失败，已签到天数不足 7 天”归为失败，不能更新今日确认或发起奖励后的资源刷新。“请求处理中”及相互矛盾的提交结果进入待确认状态，后续只查状态，不重复提交。国际站的月累计天数与连续天数分别处理，缺失月累计信息时不展示阶梯进度。

## 积分获取能力边界

2026-12-21 的用户要求替代 2026-11-06 的接入范围决定。历史观测仍保留在 [协议证据](protocol-evidence.md)。CodeBuddy、企业账号和国际 WorkBuddy 没有国内活动权限。现有账号管理、账号导入和反代请求流程保持原有职责。

国内个人 WorkBuddy 的“账号运维”在“成长与奖励”标题下直接展示成长任务、猫猫旅行、连续活跃与补签、成长抽奖和限时活动五张卡。各卡可以独立展开。活跃日历的定期同步、补签和档位兑换共用连续活跃卡。计费签到与活动连登分别显示。

展开“账号运维”只读本地缓存。点“同步活动”可主动更新进度。只有“连续活跃与补签”默认全开，其他活动自动选项默认关闭。修改或清除后点一次“保存活动策略”，提交五张卡共用的完整策略和版本。手动操作在所属卡内确认，若快照或策略版本变化，需要重新选择。活动记录单独保留，便于核对消耗和待确认结果。

卡片的“自动”随当前勾选立即变化。手动修改保存前，后台仍按原策略执行。“下次检查”表示账号的下一次检查时间，实际领取结果见“活动记录”。后台只读取策略和待核对操作涉及的模块。当前快照可能缺少其他模块的信息，需核实全部进度时点“同步活动”。

**首次领养**　打开“账号运维 → 成长任务”，开启“自动领取一只 Buddy”并保存活动策略。此开关默认关闭，与“猫猫旅行”共用。后台会为尚无 Buddy 的账号接取符合条件、尚未接取的 `single` 新手任务。也可以点“同步活动”，在成长任务里单独确认“接取新手任务”。`auto` 和 `beginner` 无需接取。

接取后请在 WorkBuddy 新建任务并发起对话。系统按官方进度检查，任务标记为已完成且官方确认本人已同意协议后，后台自动申请领取一次。接取和领取分别回查，结果未明时不会重发。卡片中的预告奖励不计入余额。同步活动只读取进度，已开启自动领取且有可执行步骤时，后台下一轮会重新核实并执行。未达标时同步会额外查询 WorkBuddy 中国站的任务列表作对照，差异仅用于提示。此开关不会模拟对话、签署协议或开启旅行。

若任务已完成且官方明确返回未签署，账号本人可以点“查看协议并领取”，核对账号并阅读《首领奖励领取确认协议》。勾选后点“同意协议并领取 Buddy”才会提交。无需先开启自动领养。Client 重新查询任务、Buddy 和协议，只有确认已同意且仍有资格才会提交领取。协议状态缺失、冲突或要求额外验证时，请在[官方成长计划](https://www.workbuddy.cn/profile/growth-center)核对并重新同步。旧版本保存的本地声明不能授权领养。

提交后回查实际拥有的 Buddy。已领取任务但未查到实例时会单独提示。未决领取仅回查，明确拒绝后当日暂停。确认拥有 Buddy 后自动关闭首次领养，保留原旅行设置。若只有收藏列表里有 Buddy 而当前没有启用，请先在官方端选择要旅行的 Buddy。显示开关不影响领取资格。

**持续旅行**　选择有效目的地，开启“到达后自动领奖”和“领取后继续下一程”，最后保存。已选目的地可在领养确认后继续使用。没有可选目的地时请先同步活动。单独勾选继续下一程无法启动派出。

**连续活跃与补签**　首次保存并启用中国站个人账号绑定后，后台默认同步活跃日历、自动补昨天和自动兑换 7、14、28 天奖励。无需打开编辑页或额外保存。默认保留卡数为 0，符合条件时可能使用最后一张卡。活跃天数由官方根据实际使用判定。

升级时，没有保存过活动策略的已有绑定也会启用这组默认值，包括只有手动同步或操作记录的账号。已保存的完整活动策略优先，包括只配置过其他活动的账号。显式关闭、留卡数和所选档位在重启和重新绑定后保留。计费签到单独设置。恢复备份的账号保持活动暂停。

可以单独修改各项，或点“关闭本组自动化”后保存。再次点“一键全开”并保存即可重新启用整组。切换整组开关时，保留卡数和其他卡片的设置不变。

| 模块 | 发送条件与恢复 |
|---|---|
| 成长 | 仅为选中的已审核任务接取，明确达成后才领取。未知任务只读，锁定、前置未达成和周期缺失的重复任务不可执行。请在官方客户端完成注册、协议、认证及真实使用。 |
| 首次领养 | 仅对 `single` 且 `not_accepted` 的 `first_buddy` 接取。领取要求 `completed` 和明确的官方协议状态。两个动作均要求无 Buddy、任务未锁定且前置条件满足。仅手动操作支持协议确认。明确拒绝、收费和验证要求均阻止申请。 |
| 旅行 | 已有猫猫、空闲、未达上限且目的地有效才派出。到达时间用于唤醒，确认到达且有有效行程号才领取。重复派出与自动领取独立配置。 |
| 活跃日历 | 仅观察官方活跃信号。昨日分数明确为零、有可补标志且有卡才可用卡。手动选择更早的日期还要求同一官方周期。自动补签遵循保留数量，每天最多一张。 |
| 连登兑换 | 7、14、28 天逐档确认。预告不会入账。自动执行还要求已选档位解锁、有周期标识且官方明确允许独立领取。互斥、规则缺失或标志冲突时跳过。用卡或兑换后重新检查资格。 |
| 常规与限时抽奖 | 各自单抽、自动上限和保留次数。自动上限为每类每日 0 至 20 次，含当日已用及待核对的机会。预算以当日首次观测为上界。限时活动仅在配置与任务都确认进行中且活动匹配时执行。明确收费或验证提示会阻止提交。抽奖回执余额异常会关闭该类自动抽奖。 |

管理员使用以下路径，前缀均为 `/api/accounts/:id/workbuddy-activities`。所有请求携带 `authIdentityGeneration`。Web 命令另带 `accountId`。读取用查询参数，写入和主动查询使用 JSON。

| 方法和相对路径 | Web 命令 | 说明 |
|---|---|---|
| GET 根路径 | `auth_get_activities` | 读取缓存、策略、资格、最近 30 项与更早未决记录 |
| POST `/refresh` | `auth_refresh_activities` | 同步状态，`event` 可包含限时活动。读取不触发领取或消耗 |
| PUT `/policy` | `auth_set_activity_policy` | `revision` 与完整的 `policy`。自动选项清空后需保存 |
| POST `/operations` | `auth_run_activity` | 传入服务端返回的 `choice`、快照 `version`、策略 `revision` 和单次 `operationId` UUID。仅当 `choice.requiresAgreement=true` 时，另传本人已阅读并确认的协议版本 `agreementConfirmation`，必须与 `agreementVersion` 匹配 |
| GET `/operations/:operation` | `auth_get_activity_operation` | 以同一账号和操作 ID 查询结果，Web 参数为 `operationId` |

后台每 30 秒检查到期项，一轮每个账号最多提交一个动作。常规检查间隔为 30 分钟，旅行按到达时间提前唤醒。手动确认和调度共用账号、文件锁和持久化意图。每次提交前重新读取所需模块并核对身份、绑定、策略和业务日。一次请求中断后使用相同的操作 ID 查询。历史最多保留 256 项，待核对及最近 24 小时内的结果不会为新操作让位。只读回查可确认同周期任务、日期或档位。没有关联证据的旅行领取及抽奖保持待核对并暂停相应后续操作，余额变化不能推断奖品。

活动回执与资源包采集分开保存。可能发放积分的动作触发资源包刷新，失败每 15 分钟重试，最多 6 次。不按预告或余额差增加积分，不清除推理冷却，不代替用户登记登录、模拟事件、自动签署协议或创建无关推理。后台不保存原始活动响应、券码或抽奖凭证。暂不支持自动查单的结果需要在官方客户端核对。

**回退**　保存清空的自动选项并关闭国际定时签到，保留待核对记录。旧版拒绝未知策略字段，清除首次领养和本人确认后保存，账号文件会省略 `autoAdopt` 和 `adoptionAgreementConfirmed`。降级前备份完整账号存储并核对未决操作。旧版本可能丢弃扩展字段，通过 Server 恢复备份时暂停国际自动签到并清空活动自动策略，保留未决记录，当日自动抽奖预算归零。已经发生的上游操作无法通过恢复本地数据撤销。国际状态路径及日切、各类活动响应、活动有效期和实际奖励均为 `live_pending`。

## 2026-11-06 单账号反代兼容增量

生成协议收敛到 `src/proxy/buddy_wire.rs`，保持受审 CLI 2.142.0 的 endpoint、请求头、请求 ID 与紧凑 JSON 行为。现有身份 revision 已进入 runtime fingerprint；本轮没有升级客户端、切换 Desktop/VSCode、改变 refresh source 或启用新模型。

工具历史仅合并相邻的纯 assistant 调用声明：无文本、无推理或额外语义字段，调用参数完整、ID 唯一且合并后不超过 128 个；完整结果保持内容与顺序。完整批次中夹入 system/developer 指令时返回本地错误，避免移动指令或静默丢失工具结果；真正残缺历史仍沿用原合同。不从模型正文构造可执行工具调用。

主目录中有明确 CLI 名单时，新模型 ID 可直接进入能力检查。管理端保留 `upstream_disabled`、`not_enabled_for_generation_identity`、`not_reviewed_by_server` 和 `unsupported_capability` 等排除原因。没有通道字段的旧格式仍要求同站点兼容证据，独立验收中的型号仍受限制。未出现的模型为 `not_authorized_in_bound_catalog`。对照项、未返回的模型和空授权均不增加可调用范围。

推理档位选择与字段编码分离，继续使用实时目录默认档位及现有顶层 `reasoning_effort`。新版本、字段分支及模型仍需独立协议/真实回执，不凭外部实现自动启用。外部提交及暂不启用项见 `docs/provider/protocol-evidence.md`。

Responses 工具桥接支持 namespace 内混合 function/custom：custom 使用字符串 input 参数封装，历史、tool_choice 与流式/非流式回包保留类型、名称和 namespace。非法子类型和身份碰撞仍拒绝；此桥接不提供上游原生 grammar 约束保证。2026-11-06 修复的本地验证及真实验收边界见 `docs/provider/protocol-evidence.md` 的 namespace 内 custom 工具条目。


## R5 BD-01 产品、站点与平台证据（2026-11-10）

`assets/contract/r5-buddy.json` 冻结推荐 Hub/cli2api/workbuddy-switch 的十份 committed source 与十组本仓既有回归。CodeBuddy 双站 platform=CLI；WorkBuddy CN=workbuddy、Intl=workbuddy-ai。两产品推理继续使用受审 CLI 2.142.0，refresh source=plugin；参考 Hub CN=workbuddy 或可切换 Desktop/VSCode/CLI 不构成本仓必须改身份或借权的证据。真实原生登录与 CLI 推理联合接受性按产品×站点独立 live_pending。

本轮无新增生产 wire 缺口。复用精确目录默认 reasoning、namespaced tools/图片、多轮、单账号轮换 journal、计费 paid/free、官方用量连续扫描及取消/预算回归。保留严格 finish_reason、唯一 DONE、EOF 与截断工具拒绝；不采纳 Hub 默认 stop 聚合、WAF/系统提示清洗、跨身份重试、uTLS 变更或原生媒体新操作。实际验证见增强文档 §22.14。


## 2026-11-27 R6 目录世代与发送围栏

同身份下，权威目录的模型、工具、图片或默认推理能力变化会换目录世代；已准备请求的 lease 与 App/Provider/runtime/产品/站点/Account/凭据代次的精确 scope 共同复核，不能因旧 Arc 还存在而继续授权。native send 在准备 HTTP client 之后、原 Sent 边界之前再次检查，不持目录/state 锁等待网络，也不以重发生成解决失效。

世代使用原有最多 128 项 flight 和父内存 owner，独立于可选目录 payload 缓存。缓存因预算被拒绝时，已准入的当前新鲜结果仍可使用；普通淘汰不撤权，也不移除存续快照的后续撤权通道。没有活跃请求/等待者的 cache-only lease 可淘汰以让出容量。精确相同内容刷新在旧快照仍存续时保留世代，Weak 比较不另存一份正文；恢复旧内容也不能复活已被撤销的旧世代。

发送前沿用快照原本的 8 分钟 fresh TTL，相同内容刷新不延长旧请求 TTL；transient-only stale 保持原最多 24 小时的显式准备路径。失败管理刷新仅将 cache 标 stale，不凭空制造新的撤权事实。TTL 自然流逝不追溯取消已准入响应；已知权威换代则通过现有 currentness/失败结算结束，保留已观察 usage，不补成功、不重发。

双产品×双站点×三 App 的生产准备/native-send 反例旧实现各发出 1 次旧生成，修复后均为零；最新默认值重新准备后可正常发送。6 项本轮回归及 260 项 Buddy 回归、2207 项后端审计和严格 all-target Clippy 通过；这组新反例不冒充完整 Router ingress 验证或厂商接受性。范围与摘要见 [R6 证据](../../assets/contract/r6-buddy.json) 和[增强总账 §24](../history/provider-enhancement-ledger.md#enhance-r6-implementation-20261127)。

身份差分 BD-02 保留受审 CLI 2.142.0：Hub CLI 2.168.2 与 cli2api CLI 2.176.0 对 conversation-request/root 的关系有冲突，缺独立同版本/产品/站点的接受证据，未组合升级请求头。默认推理仍始终使用绑定目录的默认值，不从会话头推断历史存储、缓存或延迟收益；不扩展产品/站点/账号权限。

2026-12-19 起，`X-Conversation-ID` 改为按会话固定，conversation-request、message 和 root 的关系仍保持 2.142.0 原样。依据是测试 Share 上实测的 1% 命中率与两个参考实现的会话语义，见 [前缀缓存](codebuddy-oauth.md#2026-12-19-前缀缓存中途指令与会话-id)。

## 2026-12-19 模型可用性与订阅计量

WorkBuddy 与 CodeBuddy 共用[单账号推理和用量规则](codebuddy-oauth.md#2026-12-19-单账号推理模型状态与用量)，各自使用独立的授权绑定和生成身份。WorkBuddy 国内与国际仍固定使用 `workbuddy:cli:2.142.0:v1`。目录预览和公开模型列表共用当前账号的冷却状态。手动刷新可确认模型增减、能力或可用性变化，模型被拒绝不会改变当前表单选择。

推理完成后的后台任务合并套餐读取，保留官方用量历史和已有的有效积分合并、最近到期日展示。该任务不执行签到，不切换登录产品，也不根据本地 Token 估算余额。账号整体用量按站点自然日校验。候选模型和客户端版本的对比仅用于离线审核，真实站点验收状态保持待验证。
