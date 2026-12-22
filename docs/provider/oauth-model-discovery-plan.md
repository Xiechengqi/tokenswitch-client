# 订阅 OAuth 供应商的固定模型与测试模型发现计划

2026-12-10 · tokenswitch-client 实施计划 · 调查基线 `9c280dc`。实施前的调查以当时的源码和本地测试为依据。真实订阅账号验收仍待完成。

## 2026-12-22 实现更新

- Buddy 新 ID 由绑定账号的主 CLI 目录和能力证据决定。Kimi Code 用相同的解析器处理账号预览、保存后发现和推理前复核。两类目录成功为空时清空候选。上游禁用与用户策略优先。
- Grok 先用上游的模型类型与输出模态。Muse Code 合并当前账号身份代次内有效的成功观测，负面观测优先。参考项单独标识。
- 已保存的 HTTP 与 AWS 配置按应用、Provider 版本和运行指纹查询。全局固定模型取原生 ID 交集，过滤器按请求 ID 编辑。凭据、地址或应用配置变动后需先保存。已有手填模型不被自动覆盖。只有 ID 的模型保留，工具、图片和推理能力分别核实。
- 区域目录和套餐目录的区别见 [Coding Plans](api-key-coding-plans.md)。实号调用和计费仍待验收。

## 实施状态

- 订阅帐号编辑器现可从绑定账号加载固定模型和测试模型。新建、复制和改绑可在保存前取数。全局固定策略按启用接口求交集。Devin 与 Buddy 保留现有精确 UID、产品自动选择和推理能力显示，Buddy 透传测试现共用选模列表。
- Codex 管理目录读取绑定账号的 manifest。编辑器缓存按实际工作区、客户端版本、凭据版本和账号实例隔离。Kiro 完整读取分页。Amazon Q、Copilot、Trae 国内、Qoder、Kimi 和 Grok 取数沿用各自账户和通道。
- Claude OAuth 默认分页读取当前账号目录。编辑器、已保存 Provider 和精确绑定的 Share 使用同一来源。`TOKENSWITCH_CLAUDE_OAUTH_MODEL_MENU=0` 可关闭读取。仅在接口不支持、被显式关闭或临时故障时，管理端提供标注来源的参考项。两个不同档位的真实回执仍待收集。
- Trae 国际参考目录默认可读，可用 `TOKENSWITCH_TRAE_INTL_MODEL_MENU=0` 关闭。聊天项经同账号、同 App 的显式原生 raw 测试返回有效文本和成功终态后才可选，证明在本进程保留最多 24 小时。只在 builder 组出现或上游禁用的项目继续仅供查看。
- Qoder、Kiro、Amazon Q、Copilot 的模型探测进入各自原生驱动。固定绑定的探测使用配置的上游模型，Devin 手动探测可另选精确 UID。报告记录配置目标和实际出站模型，Share 健康探测使用 Router 要求的 payload revision 2。

### 整体复核与本地验收

- Web 489 项测试通过，覆盖按 App 求交集、切换账号时取消旧查询、手填值保留，以及固定与透传策略的测试模型继承。类型检查和嵌入式 Web 生产构建通过。[选模回归](../../web-src/src/server/providers/bundles/OAuthModelSelector.test.tsx) · [草稿回归](../../web-src/src/server/providers/bundles/bundleDraft.test.ts)
- Rust 共 4,568 项通过，8 项按默认设置跳过。Trae 国际版回环测试核对了目录与生成请求计数、保存态 revision、原生请求的 `model_name`、只有终态且无文本的探测、按 App 开放，以及同 ID 账号重建后的证明隔离。[回环用例](../../src/api/providers.rs) · [目录回归](../../src/api/providers/model_menu.rs)
- 严格 Clippy、Provider 合同及矩阵审计、1,829 项审计测试和 13 项 smoke 脚本测试通过。新构建的二进制通过本地 HTTP smoke 的 10 步检查。离线 readiness 的本地检查为零失败，发布状态为 `blocked_inputs`。真实订阅、Router Share 和部署验收待补齐。[静态检查](../../scripts/static-checks.sh) · [本地 HTTP smoke](../../scripts/smoke/smoke-local.sh) · [发布检查](../../scripts/release-readiness.sh)

以下为实施前的调查和验收设计。

## 结论

| 问题 | 核对结果 |
| --- | --- |
| 哪些供应商属于本次范围？ | Web 的“订阅账号”分组与 Registry 的托管账号、允许新建、未退役三个条件取交集，共 **14 个供应商类型**。同一类型的 Claude / Codex 接口只计一次。 |
| 固定上游模型今天能从目录选吗？ | **12 个**类型允许固定模型，其中 **6 个**已有选择器。Devin、CodeBuddy、WorkBuddy 选定账号后即可取数。Grok、Kimi、Qoder 需要先有已保存且绑定一致的 Provider。其余 6 个可固定的类型靠手填。Trae 国内和国际 raw_chat 只允许透传。 |
| “连通性测试”里的测试模型能从目录选吗？ | **11 个**类型的驱动开放了模型测试。只有 **Devin** 将目录直接接入供应商测试模型和按 App 特例两个输入。两个 Buddy 在固定策略下直接跟随上游模型，在透传策略下测试模型仍靠手填。Kiro、Amazon Q、Copilot 的诊断只开放地址连通性检查。 |
| 需要新写多少上游客户端？ | Registry 有 **12 个**类型声明支持管理目录发现，其中 **11 个**已有读取绑定账号目录的路径，另一个是返回版本化静态清单的 Claude。余下两个类型中，Codex 的数据面已能读取账号 manifest，Trae 国际 raw 有参考项目的诊断目录可验证。 |

计数依据是实际进入编辑器的 Family、凭据 Profile 的 `credentialPolicy`、各 Surface 的 `allowedModelPolicies`、驱动的 `operations.test` 以及运行时退役判定。比如 `family.openai_oauth` 绑定的类型名是 `codex_oauth`。Google OAuth 虽仍在分组常量中，历史 driver 也标了 discovery，创建和网络操作已被退役检查挡住。[Web 分组](../../web-src/src/server/providers/bundles/familyCatalog.ts#L40) · [Registry 数据](../../assets/contract/provider-registry.json) · [Rust 加载入口](../../src/domain/providers/registry.rs#L559) · [退役规则](../../src/domain/providers/model.rs#L169)

## 两个输入框实际读取什么

- **固定上游模型。** 全局和按 App 的表单都走 `UpstreamModelInput`。Devin 和 Buddy 有按账号的命令。Grok、Kimi、Qoder 走 `fetch_saved_provider_models`，前后端各有一份三类型白名单，命令校验 App、Provider ID、revision、runtime fingerprint，前端还对照草稿、账号及授权代次。其他 OAuth 类型落到普通输入框。仅把 Family 加进前端数组无法打通后端。[输入分派](../../web-src/src/server/providers/bundles/UpstreamModelInput.tsx#L8) · [构造查询范围](../../web-src/src/server/providers/bundles/ProviderBundleEditor.tsx#L1693) · [服务端校验和投影](../../src/api/invoke/handlers.rs#L278)
- **编辑页的“连通性测试”。** 供应商覆盖和展开后的按 App 特例也用这个输入组件，但两处都只传 `devinCatalog`。自动测试优先选已启用且支持 Test 的 Codex、Claude、Gemini 接口。主输入会随测试能力禁用，特例当前按所有启用的 App 枚举，主要检查是否跟随固定 Buddy 模型，因而可能显示能填却不能执行的特例。[主输入与特例](../../web-src/src/server/providers/bundles/ProviderBundleEditor.tsx#L3176) · [测试 App 与继承逻辑](../../web-src/src/server/providers/bundles/bundleDraft.ts#L157) · [探测资格](../../src/domain/providers/probe.rs#L23)
- **点卡片按钮是另一条链路。** “测试链接”检查地址可达。“测试模型”运行已保存配置的模型探测。定时 / Share 路由探测与手动测试也有区别，例如固定 Devin 的路由健康检查用固定模型，手动测试可以选另一 UID。目录查询本身不应发生成请求、消费推理额度或写健康结果。[按钮绑定](../../web-src/src/server/providers/bundles/ProviderBundleCard.tsx#L519) · [管理命令](../../src/api/invoke/dispatch.rs#L1715) · [探测目标](../../src/api/provider_health_scheduler.rs#L521) · [Devin 路由健康模型](../../src/domain/providers/runtime.rs#L542)
- **目录有不同读者。** 管理接口 `POST /api/providers/:id/fetch-models` 读取保存的 Provider，检查操作和配置，再调用驱动。签名 Share 的列表可按固定策略、别名和绑定范围裁剪，直接用它填编辑器，管理员可能只看到已经固定的那一个模型。现有管理接口已拒绝自动合并，选择候选只写草稿，显式保存才生效。[管理发现](../../src/api/providers.rs#L960) · [Share 投影](../../src/api/models.rs#L332) · [可编辑选择器](../../web-src/src/server/providers/bundles/EditableModelInput.tsx#L26)

## 逐个供应商核对

表中“选后即读”指选择已有托管账号并取得当前授权代次，打开相应配置后自动查询。“保存后可选”要求草稿仍匹配已保存的绑定。目录行描述特定账号、产品和通道观察到的候选，真正可调用还取决于该次请求、账号权益和最终路由。

| 供应商 / 类型 | 固定上游模型 · 当前 | 测试模型 · 当前 | 目录依据与建议 |
| --- | --- | --- | --- |
| Claude OAuth · `claude_oauth` | 手填 | 手填 | 管理端与 Share 的清单来自 `claude_code_wire_profile`，时间是版本采集时间，列举不会请求 Anthropic。先展示带来源的内置建议，再为管理页试点账号级分页查询。保留 Fable 等已有套餐校验。推荐的 CLIProxyAPI 也是读取产品清单。sub2api 和 codex2api 另有 OAuth 请求实现。[Server](../../src/clients/oauth/claude_models.rs#L21) · [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/4b6f627dd4bd86c76248fd5f3e1fbbc01545bdc2/internal/registry/model_definitions.go#L47) · [sub2api](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/upstream_models.go#L907) |
| OpenAI / Codex OAuth · `codex_oauth` | 手填 | 手填 | 管理 discovery 标为 unsupported。数据面已带绑定账号和配置的客户端版本读取 ChatGPT Codex manifest。应提供有明确成功、空集和错误语义的管理读取器，供两个字段使用。CLIProxyAPI 按套餐挑目录适合展示建议。codex2api 展示了按账号请求 manifest 和条件刷新。[Server](../../src/proxy/forwarder.rs#L1566) · [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/4b6f627dd4bd86c76248fd5f3e1fbbc01545bdc2/sdk/cliproxy/service_models.go#L167) · [codex2api](https://github.com/james-6-23/codex2api/blob/cc14a59689848355861f2155ca3fd8f2ea43c29b/proxy/codex_models_manifest.go#L523) |
| Grok / Grok Build · `grok_oauth` | 保存后可选 | 手填 | 已有绑定账号的 Build `GET /v1/models`、ETag、缓存和完整性校验。补草稿与测试入口。grok2api 的原始列举和后续补入 Composer / 视频模型是两个步骤，sub2api 还会记录账号观察值。对文本探测只提供有相应路由的候选，额外建议必须标出来源。[Server](../../src/clients/oauth/grok_models.rs#L15) · [grok2api](https://github.com/chenyme/grok2api/blob/8535932b0783db2033657f36e2e1a84196c4e151/backend/internal/infra/provider/cli/adapter.go#L737) · [sub2api](https://github.com/Wei-Shaw/sub2api/blob/ab99d56e9626e6cd731592dae8553c9758a0efa2/backend/internal/service/grok_observed_models.go#L54) |
| Kiro OAuth · `kiro_oauth` | 手填 | Test 未开放 | Server 已按账号、区域和 profile 读取 `GET /ListAvailableModels?origin=AI_EDITOR`。响应类型只读 `models`，有第二页时会漏项。先补完整分页，再将已启用模型接到固定字段。kiro.rs 可对照凭据、ARN 和 IDE 版本，cli2api 有逐页实现。[Server](../../src/clients/oauth/kiro_runtime.rs#L125) · [kiro.rs](https://github.com/ZyphrZero/kiro.rs/blob/63bec3c38380a949809e63ff5bd50ec02517911e/src/kiro/token_manager.rs#L759) · [cli2api](https://github.com/caigee-cmd/cli2api/blob/15566cf3b9aaa3a2093c59f748170ff646a64877/internal/providers/kiro/account.go#L540) |
| Amazon Q Developer · `amazon_q_oauth` | 手填 | Test 未开放 | 独立账号向区域 CodeWhisperer 服务 POST `AmazonCodeWhispererService.ListAvailableModels`，`origin=CLI`，已处理 ARN、`nextToken` 和 `defaultModel`。接固定字段，可标“上游默认”。9router 的同 target 使用 AI_EDITOR，仅能对照消息形状。服务器覆盖文档记录了官方 CLI 的审查版本。[Server 分页](../../src/clients/oauth/amazon_q_runtime.rs#L540) · [官方 CLI 审查记录](coverage.md#L264) · [9router](https://github.com/decolua/9router/blob/eb712ca821f0ba6bc41043fbd14494c5af5daba5/src/lib/oauth/services/kiro.js#L355) |
| GitHub Copilot · `github_copilot` | 手填 | Test 未开放 | 从绑定席位换 Copilot 短票，向其认可的 API origin 请求 `/models`。已有 picker、policy、端点和 `billing.restricted_to` 过滤。未知套餐有 `planStatus=unverified`。固定字段应显示本 App 能走的原生或已支持转换路线，并保留套餐未确认状态。CLIProxyAPI 和 magpie 分别提供目录、套餐/SKU 的交叉证据。[Server 取数](../../src/state.rs#L16454) · [管理投影](../../src/api/providers.rs#L4505) · [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/4b6f627dd4bd86c76248fd5f3e1fbbc01545bdc2/internal/auth/copilot/catalog.go#L123) · [magpie](https://github.com/yetone/magpie/blob/1b8c224402b0354d3fc11e5665c3d0efb659d5c9/internal/provider/copilot_plan_models_test.go#L9) |
| Kimi Code OAuth · `kimi_code` | 保存后可选 | 手填 | 已从当前账号 `api.kimi.com/coding/v1/models` 取数，与 Server 已审查的 wire ID 取交集。全部为未知 ID 会报协议漂移，发现未验证的续页标记也会报错。接草稿与测试输入，保持模型原始 ID。cli2api 展示了协议、模态、上下文及推理档位的解析。只能将有声明的字段用作提示。[Server](../../src/proxy/kimi_runtime.rs#L389) · [固定地址与模型](../../src/domain/kimi_cli.rs#L16) · [cli2api](https://github.com/caigee-cmd/cli2api/blob/15566cf3b9aaa3a2093c59f748170ff646a64877/internal/providers/kimi/catalog.go#L65) |
| Qoder COSY · `qoder_cosy` | 保存后可选 | 手填 | 同一账号、站点和凭据类型签名请求 `/algo/api/v2/model/list`。Server 已将公开 alias 与实际 `route.model_key` 分开。固定字段保存 `upstreamModel`，测试用可由同一通道解析的精确 key，显示名仅供阅读。Global OAuth、CN OAuth 分开验收。同一驱动还能处理的 Global PAT 保持独立。Hub 的 app-only 行可供观察，生成候选沿用本仓已启用的 chat 路线。[Server 投影](../../src/api/providers.rs#L3646) · [别名与站点](../../src/proxy/qoder_runtime.rs#L260) · [qoder2api-hub](https://github.com/shuishuipingan/qoder2api-hub/blob/fbe96b93448465a2c0ed3205542ab2b0c1da55f9/qoder_proxy.py#L3286) |
| Devin OAuth · `devin_oauth` | 选后即读 | 选后即读 | 已复用同一账号查询 `GetCliModelConfigs`。Web 取 `exact_uids()`，保留不同 effort 对应的 UID，新建也能选。内置回退通过来源和时间识别，不作为实时选项。可作为共用组件的验收基线。通用管理发现会按基础模型分组，迁移时必须保留精确 UID。[账号投影](../../src/api/invoke/handlers.rs#L332) · [现有 UI 回归](../../web-src/src/server/providers/bundles/ProviderBundleEditor.test.tsx#L337) · [CLIProxyAPI 取数工具](https://github.com/router-for-me/CLIProxyAPI/blob/4b6f627dd4bd86c76248fd5f3e1fbbc01545bdc2/cmd/fetch_devin_models/main.go#L219) |
| CodeBuddy · `codebuddy_oauth` | 选后即读 | 固定时跟随，透传手填 | 已读当前产品、站点和生成身份对应的 `/v3/config`，结合启用项、agent 名单和本仓已审查路线，UI 另提供选择器 `auto`。透传的测试覆盖与特例可复用同一查询。明确空的 agent 名单应保留为空。[Server 账号命令](../../src/api/invoke/handlers.rs#L376) · [现有选择器](../../web-src/src/server/providers/bundles/BuddyModelSelector.tsx#L68) · [cli2api](https://github.com/caigee-cmd/cli2api/blob/15566cf3b9aaa3a2093c59f748170ff646a64877/internal/providers/workbuddy/client.go#L386) |
| WorkBuddy · `workbuddy_oauth` | 选后即读 | 固定时跟随，透传手填 | 共用 Buddy 解析器，保留独立的产品账号、国内/国际站点、目录身份和生成身份。目录与诊断的查询键须包含产品，两个产品的同名模型和账号不能串用。Hub 的目录整理混有快照、预设和展示排序，只借鉴远程返回的解析。[Server 产品分支](../../src/api/providers.rs#L3748) · [WorkBuddy 合同](workbuddy-oauth.md) · [workbuddy2api-hub](https://github.com/niyouqianma/workbuddy2api-hub/blob/03ba38ad4e7fc8f983c1fa34ea1ee1cbcedb8c45/wb_proxy.py#L14931) |
| Trae 国内 SOLO · `trae_solo` | 手填 | 手填 | 已按账号 POST `/api/ide/v1/get_detail_param`，从 `config_info_list[].config_name` 取得配置，过滤不可见项。两个字段都能复用。选择值为 `config_name`。Hub 新的 remote 目录是产品界面诊断，不能补齐 SOLO 发送所需的精确配置。[Server 请求](../../src/clients/oauth/trae.rs#L974) · [SOLO 解析](../../src/proxy/trae_runtime.rs#L419) · [Hub 诊断解析](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/trae_catalog.py#L872) |
| Trae 国内 raw_chat · `trae_raw_chat` | 仅透传 | 手填，需精确上游名 | 已按国内 raw 身份 POST `/api/ide/v1/model_list`，正文为 `{"type":"chat"}`，取 raw 模型名。只接供应商与按 App 测试输入，候选须为当前 raw 目录的精确名。Hub 也保留了这条国内接口。[Server 通道定义](../../src/domain/trae.rs#L239) · [raw 解析](../../src/proxy/trae_runtime.rs#L946) · [Hub 国内请求](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/trae_client.py#L1267) |
| Trae 国际 raw_chat · `trae_raw_chat_intl` | 仅透传 | 手填，需精确上游名 | Server 当前使用无目录的 raw 执行路径，管理 discovery 为 unsupported。Hub 同样禁用国际旧 `model_list`，另有针对同区账号的 `GET /api/remote/v1/models`。值得为测试字段增加带来源的候选，需单独验证哪些 ID 能送给国际 raw_chat。[Server 现状](../../src/state.rs#L18409) · [Hub 新接口](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/trae_client.py#L1361) · [国际分组回归](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/test_live_catalog.py#L62) |

查阅位置包括工作区的 `Claude/`、`Codex/`、`Grok/`、`Kiro/`、`Qoder/`、`Devin/`、`CodeBuddy/` 和 `Trae/`。Kimi、GitHub Copilot、Amazon Q 在该工作区没有同名顶层目录，采用表中跨供应商仓的对应模块和 Server 已收录的协议证据。外仓链接固定到本次读取的提交，实施所需的测试样本应在 Server 独立维护。[协议证据](protocol-evidence.md) · [覆盖矩阵](coverage.md)

**历史与非 OAuth 边界。** Google Gemini CLI（`gemini_cli`）、Antigravity IDE（`antigravity_oauth`）、Agy CLI（`agy_oauth`）、Cursor OAuth（`cursor_oauth`）均按历史记录处理。前者的 Code Assist 和 Antigravity 的 `fetchAvailableModels` 有历史依据，Cursor 迁移后需使用独立授权的 Grok。新选择器应继续遵守退役判定。Ollama Cloud、Kimi Coding Key 和其他 Coding Plan 使用 Key，OpenCode Zen 使用公开通道，DeepSeek Official 网页账号已归档，Grok / Perplexity Web 走 Cookie。这些类型的目录与本次 OAuth 计数分别处理。[Gemini 退役回归](../../src/api/providers.rs#L8774) · [Antigravity / Agy](antigravity-oauth.md) · [Cursor 迁移](cursor.md) · [DeepSeek Official 归档](deepseek-web.md) · [订阅分组与认证方式](../../web-src/src/server/providers/bundles/familyCatalog.ts#L148)

## 需要单独处理的上游协议

### Claude OAuth

第一步即可给两个输入提供“内置建议”，明确展示 wire profile 版本和采集时间。动态查询作为独立的管理功能试点，使用当前绑定的订阅 OAuth 对 `https://api.anthropic.com/v1/models` 发 GET。codex2api 有 Bearer、Anthropic 版本及 OAuth beta、`limit`、`has_more / last_id → after_id` 的完整请求样例。其循环到页数上限或缺少游标时可能返回前几页，本仓已有严格的 Messages 分页读取、总期限和累计字节预算。可复用其解析和翻页，同时保留原始 401、403、429 的分类，避免通用读取器把它们都映射成 502。[codex2api OAuth 分页](https://github.com/james-6-23/codex2api/blob/cc14a59689848355861f2155ca3fd8f2ea43c29b/auth/claude_oauth.go#L644) · [本仓分页](../../src/api/providers/http_catalog.rs#L116)

获得同账号完整成功响应后，选项标为“账号返回”。完整空集、权限拒绝和暂时不可用各自展示，内置建议保留独立来源。先用不同订阅档位核对目录及代表模型的一次受控生成，包含一个受限模型。若只能证明目录全局可见，文案就标“供应商目录，账号调用待确认”。现有模型能力表、Fable 套餐判断及 Share 静态列表有各自读者，管理试点不直接替换这些合同。[Claude 现行目录合同](claude-oauth.md#L103) · [套餐与时效](../../src/domain/accounts/claude_subscription.rs#L88)

### Codex OAuth

复用原绑定的 OAuth 上下文、ChatGPT 工作区、配置的客户端版本和 `GET /backend-api/codex/models?client_version=…`。已有后台能力刷新忽略失败，缓存主键含账号、授权代次、客户端版本。解析为能力表时跳过无效 slug，且不保存菜单可见性和显示名。管理查询需要能区分未获取、完整空清单、非空但损坏、限流及绑定变更。对 picker 解析 `models[].slug`、显示名和已审查的可见性，保留供应商推荐顺序。已有能力缓存可共享经验证的上游结果。不同有效工作区或请求身份不可共享菜单 / ETag，304 只能用于同一作用域已验证的完整清单。[现有刷新](../../src/proxy/forwarder.rs#L1566) · [缓存与解析](../../src/proxy/codex_models.rs#L343) · [参考 manifest](https://github.com/james-6-23/codex2api/blob/cc14a59689848355861f2155ca3fd8f2ea43c29b/proxy/codex_models_manifest.go#L523)

管理读和后台预热共享取数原语，前者返回结果或分类错误，后者保留尽力刷新语义。管理读从显式绑定进入，不能借道需要 Router/Share 的 manifest handler。为 Claude 与 Codex 两个 Surface 分别映射选项。固定模型保存纯 slug。Codex App 的测试模型无显式修饰时由现有逻辑补 `@low`，手填 `@…` / `#…` 按原合同处理。开放管理 discovery 前应一起核对变更的 registry operation、管理 API、后台能力读取、内置清单和签名 manifest 的读者。[签名 manifest 入口](../../src/api/mod.rs#L2388) · [测试模型修饰](../../src/domain/providers/runtime.rs#L1401)

### Kiro OAuth

同一个 GET 已能出站，主要缺口是完整性。本仓 `AvailableModelsResponse` 尚未读取 `nextToken`。单页读取还在 `response.bytes()` 之后才检查大小。沿用其账号和 profile 校验，在同一绑定、区域、ARN 和整轮期限内编码续页游标。逐块执行累计字节上限，对重复游标、冲突条目、第二页失败和超限返回不完整，收齐才原子发布，保留成功空目录的语义。cli2api 的循环可借鉴，空目录按本仓合同处理。另用同一授权账号核对目录使用的 IDE 版本，本仓请求头仍取 `FALLBACK_IDE_VERSION`，kiro.rs 特别处理旧版遭上游拒绝的情况。目前没有该问题已在本部署发生的实测。[Server 请求及接收](../../src/clients/oauth/kiro_runtime.rs#L626) · [cli2api 翻页](https://github.com/caigee-cmd/cli2api/blob/15566cf3b9aaa3a2093c59f748170ff646a64877/internal/providers/kiro/account.go#L540) · [kiro.rs 版本选择](https://github.com/ZyphrZero/kiro.rs/blob/63bec3c38380a949809e63ff5bd50ec02517911e/src/kiro/token_manager.rs#L768)

### Trae 国际 raw_chat

沿用国际账号的区域、设备和认证上下文，独立读取同区域允许的 HTTPS origin。参考实现携带 `functions=chat_v3,builder_v3,builder`，从 `data.list[].function / models[].name` 按请求的分组顺序去重，禁用重定向并限制总时间和字节数。各行保留分组、精确 name、显式不可用标记。只有已知可传给国际 raw_chat 的聊天模型才可一键填入测试字段。仅在 builder 中出现、明确禁用或传输兼容性未知的行标为“仅目录可见”。参考项目的目录还会和区域快照合并，部分缺组、空或畸形响应均不足以撤销现有 raw 能力。[Hub 收包和同区域请求](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/trae_client.py#L1317) · [Hub 的 catalog_only 判定](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/trae_catalog.py#L872)

第一版作为管理页诊断来源，维持 raw 手填精确名的通路。以国际账号的目录回执与同账号 `llm_raw_chat` 探测配对验证后，逐步开放已证实的可选项。目录失败不阻塞本来可以进行的显式请求。缺组、跨区、401/403、全空和损坏各有独立样例，国内 SOLO 和国内 raw 继续使用各自现有取数路径。[Server 国际通道](../../src/domain/trae.rs#L239) · [本仓 raw 测试模型](../../src/api/providers.rs#L5037)

## Server 与 Web 的实现方案

### 1. 按账号取候选，同时支持新建和编辑

在管理端建立一个模型菜单读取契约，由 Registry 的 Profile、Driver 和操作能力决定允许的读取方式。把现有 Devin、Buddy 账号命令和已保存 Provider 命令接到同一份展示投影。保留已有命令的消费者及响应格式，新增能力可在同一管理 API 下演进。已有 `ProviderModelsFetchResult` 适合接各驱动取数，面向菜单还需保留来源、可用状态和用途。仅把所有 Driver 的 `discovery` 开关设为 supported 无法满足这些语义。[现有 Web 命令](../../assets/contract/web-runtime-contract.json#L1105) · [管理接口及分派](../../src/api/providers.rs#L3161)

| 调用场景 | 请求与后端处理 |
| --- | --- |
| 新建时已选托管账号，或编辑时换了账号 | 传 Family、Surface/Profile、用途、账号 ID、预期授权代次，以及影响目录身份的已审核选项。Server 由 Registry 和 AccountStore 决定固定 origin、站点、产品、短票和允许的请求身份。以单独的只读账号上下文复用驱动，不要求草稿先填合法固定模型。预览已有身份的模型可以发生在第一次保存之前。 |
| 编辑且绑定仍匹配 | 沿用 `app + providerId + revision + runtimeFingerprint`，Server 在出站前及返回时核验当前绑定。对已有缓存复用驱动自己的 scope，对跨 Provider 共用的账号数据只在有效上游身份相同时复用。选项、工作区或凭据来源变化后切到有效的草稿预览。 |
| 草稿身份不足以发起可信查询 | 缺账号时提示选择账号，需要已保存的身份设置时明确提示保存绑定，保留手填。若新建时填模型恰是保存的前置条件，应优先实现上一行的账号预览，避免要求用户先猜一个模型。复制 Bundle 时按新草稿确认的身份发起查询。 |

每类驱动先把“取得目录所需的凭据、身份和固定地址”从“准备一次生成”中提取出来，复用现有刷新、缓存和请求并发合并。Grok、Qoder、Kimi、Trae 等有依赖已保存 runtime 的校验，草稿预览必须显式绑定账号。预览结果不写入其他 Provider 的运行时缓存。复用 Bundle 草稿的身份解析规则，新命令独立执行目录 I/O，`validate_provider_bundle_draft` 保持纯校验。等待上游期间不持有账号 / Provider 写锁。刷新或删除后仅在仍为当前账号实例和授权代次时发布结果。[现有纯草稿校验](../../src/state/provider_bundle.rs#L9) · [Qoder 作用域示例](../../src/proxy/qoder_runtime.rs#L69) · [Buddy 登录代次校验](../../src/api/invoke/handlers.rs#L376)

### 2. 一次取数按字段投影

建议管理响应最少包含回显的范围标识、来源类别（账号返回、账号诊断、内置建议）、原始来源名、可空的采集时间、状态，以及候选的展示 ID、精确上游值、名称和可选原因。用途区分固定模型与测试模型，按 App 投影。需要表达的状态有完整非空、已确认空、缓存过期、协议不完整、暂不可用、鉴权失败及未支持。后端只返回审核过的展示字段。

- 当前已保存接口的 TypeScript 将 `fetchedAtMs` 定为必有数字，但 Kiro / Amazon Q 未取得目录时可返回空行和空时间，若照搬会显示“空目录”甚至 1970 年的更新时间。应从驱动结果携带状态，可信的完整空响应才能清除旧候选，退回内置 / 诊断源须单独标明。临时故障是否可展示上次观察值，遵循该驱动现有 stale 规则。[Web 返回类型](../../web-src/src/lib/api/providers.ts#L49) · [现有时间展示](../../web-src/src/server/providers/bundles/SavedModelSelector.tsx#L29) · [Kiro unavailable](../../src/clients/oauth/kiro_runtime.rs#L498) · [Amazon Q unavailable](../../src/clients/oauth/amazon_q_runtime.rs#L471)
- 以准确返回值写入字段。Qoder 的展示 alias 可能与上游 key 不同，Devin 的 effort 可体现在 UID 内，Buddy 的 `auto` 是本地选择语义。Codex 的探测修饰、Trae raw 的大小写与精确名按各自规则处理。共用的固定策略若覆盖多个已启用 App，应按目标 App 各自可路由的上游值求交集。当只有部分接口适用时，提示使用按 App 策略。继承与只读状态由运行时模型策略决定。[Qoder](../../src/proxy/qoder_runtime.rs#L260) · [Devin](../../src/domain/devin/catalog.rs#L183) · [测试模型解析](../../src/domain/providers/runtime.rs#L1328)
- 打开可用字段且选好绑定时自动加载，允许显式刷新。一个绑定有多个输入时共享查询和在途请求。关闭面板、切换账号、区域或授权代次时停止使用旧结果。手动刷新应通过服务端受控刷新或条件请求。当前已保存命令的 `refetch()` 只保证重新请求管理接口。显示上次真实获取时间，鉴权失败及时清除对旧身份的展示。[Devin 查询](../../web-src/src/server/providers/bundles/DevinModelSelector.tsx#L10) · [已保存接口](../../web-src/src/lib/api/providers.ts#L509)
- 列举、刷新和自动选择默认值分开。仅用户点击选项或键入才更新该字段。既有配置即使不在新目录，也保留原文并给出来源明确的说明。模型测试通过已有按钮显式运行。自动健康检查沿用已保存配置。这样管理员可以在目录不可用时继续编辑，也能分清“目录列出”和“本次探测成功”。[现有输入行为](../../web-src/src/server/providers/bundles/EditableModelInput.tsx#L26) · [模型测试入口](../../src/api/invoke/dispatch.rs#L1772)

### 3. 按测试能力展示诊断字段

供应商测试覆盖使用自动选中的测试 App，按 App 特例使用该行 App，分别取对应候选。两个 Buddy 的固定策略继续显示继承值，切换透传后，打开诊断区也要能启动目录查询。Devin 保留手动测试覆盖与固定路由自动健康检查的独立目标。其他类型按已有优先级应用 Surface 覆盖、所属测试 App 的 Bundle 覆盖、Profile 或全局默认，保留 raw_chat 显式模型要求。以服务端实际解析值对照 Web 的占位提示，特别验证关掉原测试 App 后的行为。[Web 绑定条件](../../web-src/src/server/providers/bundles/ProviderBundleEditor.tsx#L1735) · [Bundle 测试 App 切换](../../web-src/src/server/providers/bundles/bundleDraft.ts#L304) · [运行时继承](../../src/domain/providers/runtime.rs#L1328)

**按 App 特例已有可复现的继承差异。** 在本地调用现有草稿函数，同时启用 Codex 和 Claude，只给主测试 App Codex 填 B，两个 Trae raw 和 Grok 的 Claude 输入都会提示 B，保存载荷中 Claude 特例为空。Web 目前只有 Devin 检查这项覆盖属于哪个 App。Rust 编译运行计划时对所有 Bundle 都检查归属，Grok 的 Claude 接口读取本 App 默认值，Trae raw 的 Claude 接口则缺少必填的精确模型名。规划将归属判断应用于所有订阅类型，验收对照表单提示、序列化草稿、运行计划和显式探测四处的值。raw 的独立用例还要覆盖补填 Claude 特例后恢复可测。[Web 继承条件](../../web-src/src/server/providers/bundles/bundleDraft.ts#L171) · [特例占位提示](../../web-src/src/server/providers/bundles/ProviderBundleEditor.tsx#L3241) · [Rust 归属判断](../../src/domain/providers/runtime.rs#L1338) · [Trae raw 探测校验](../../src/api/providers.rs#L2166)

**选中的测试值还可能被固定策略改写。** 通用探测先用测试字段 B 构造请求，再执行 `enforce_model_policy`。固定策略会把实际上游模型写成 A，而通用测试响应的 `model` 仍填入开始时的变量 B。Grok 已有覆盖这种改写的回归，Devin 则有手动与路由探测实际发送不同 UID 的专门实现。建议对确实强制映射的路径显示“本次实际测试 A”，将 B 作为透传时可编辑的覆盖保留。结果分别记录配置的测试值和最终出站值，保留适用的 Codex 探测修饰。对支持独立手动测试的驱动才显示另一模型的可执行选项。验收应比较上游收到的模型、测试报告和 Share 健康归属，仅断言输入框显示 B 不够。[通用探测构造](../../src/api/providers.rs#L1407) · [固定策略写入](../../src/proxy/provider_ops.rs#L694) · [结果中的模型](../../src/api/providers.rs#L1611) · [Grok 回归](../../src/proxy/provider_ops.rs#L1638) · [Devin 的两个实际 UID](../../src/api/devin_tests.rs#L548)

**Qoder 还要核对探测走的协议。** 卡片的模型探测最终调用 `test_provider_inner`。这里为 Devin、Buddy、Trae 分流，Qoder 走通用 HTTP 请求；正常 Qoder 推理则进入 `forward_qoder`，由绑定账号的 COSY 通道解析并发送最终模型 key。因此当前测试结果不足以证明菜单上选定的 key 在该账号的 COSY 通道可用。接 Qoder 测试选择器时应复用已有原生转发入口，保留超时、取消和流式终态校验。在本地 COSY 模拟上游分别记录国内、国际 OAuth 账号选中 alias 后收到的 key，并与测试报告核对；打开目录时生成请求数应为零。[卡片探测调用](../../src/api/provider_health_scheduler.rs#L1395) · [探测驱动分派](../../src/api/providers.rs#L1301) · [通用请求发送](../../src/api/providers.rs#L1505) · [原生 Qoder 分派](../../src/proxy/forwarder.rs#L3137) · [COSY 传输回归](../../src/proxy/forwarder/qoder_http_tests.rs#L1370)

Kiro、Amazon Q、Copilot 先交付固定模型选择，并按 `operations.test` 同时禁用主测试输入和对应 App 特例，显示“支持地址连通性检查”。如需三个驱动也能选模型**并执行测试**，建议按驱动分别实现和验收模型探测。Kiro、Amazon Q 分别复用自身已绑定的生成与 EventStream 终态判断，Copilot 按席位目录选择允许的原生端点或现有协议桥。用实际返回的模型、有效输出及正确终态判定成功，鉴权、限流、模型拒绝、截断应能区分。驱动各自通过后再开放 Test，核对随之启用的手动测试、定时探测与 Share 健康投影。这样目录功能可以先交付，单独开放探测也能核算新增的自动请求量。[Registry 探测判定](../../src/domain/health.rs#L289) · [按现有转发执行探测的入口](../../src/api/providers.rs#L1636) · [Copilot 端点与套餐回归](../../src/proxy/forwarder/copilot_native_tests.rs#L1366)

## 交付顺序和验收

| 批次 | 交付内容 | 可观察的验收条件 |
| --- | --- | --- |
| 1 · 共用输入和已有账号目录 | 定义管理菜单契约及来源状态。先串通 Devin、两个 Buddy、已保存的 Grok / Kimi / Qoder，按 App 校正测试模型继承和可编辑条件，让 Qoder 探测进入原生通道。 | 打开两个区域只发一次同范围查询。Devin 仍可分别保存固定与诊断 UID。Buddy 固定时只读、透传时可选。Qoder 选择 alias 后，保存的 key 与 COSY 上游实际收到的 key 一致。主测试 App 的覆盖只出现在所属 App。刷新后保留用户草稿。 |
| 2 · 扩展现有驱动 | 为依赖已保存 runtime 的账号增加新建预览，接国内两条 Trae、Amazon Q、Copilot。Kiro 完成分页再接固定输入。 | 新建时选定账号即可看到该账号候选。固定策略下的 Share 即使只公布一个模型，编辑器仍能换到同账号另一模型。SOLO 显示配置名，国内 raw 只出现测试字段。Copilot 按端点 / 套餐投影，Amazon Q 默认项来自完整分页。 |
| 3 · Codex 管理 manifest | 提取可返回错误的取数原语，增加菜单投影、版本与工作区隔离，再开放管理发现。 | 覆盖新建、已保存和仅开 Claude Surface 的 Bundle。菜单 ID 取自 slug。空清单、全坏、重复项、认证拒绝、429、304 无同范围缓存和切工作区结果可区分。原生客户端的 manifest 仍按原协议工作。 |
| 4 · 新上游路径 | Claude 先上线静态建议，再验证管理主动发现。Trae 国际先上线诊断候选，再验证可测试集合。两者分别放行。 | Claude 至少比较两个套餐的分页、允许及拒绝样例。鉴权失败不显示成账号空清单。Trae 同一国际账号有分组目录与 raw 生成配对回执，未验证行仅作说明。两者开关可单独回退到手填或带来源的建议。 |
| 5 · 独立的模型探测能力 | 如产品要求为每个活跃类型提供真实模型测试，逐个补 Kiro、Amazon Q、Copilot 的 Test driver 合同。 | 每个驱动用一个允许模型和一个明确拒绝样例验收。地址可达、列举成功或收到 HTTP 200 不能代替生成终态。通过后的 App 才进入自动测试优先顺序。 |

每一批都应覆盖以下回归条件。

1. **身份竞争。** 账号 A 的请求慢于 B，切换绑定、重新授权、删除重建、同名跨站或相同产品不同账号后，A 的晚响应不能出现在 B 的输入。前端取消与回显比对、服务端 I/O 前后校验各自有测试。强制刷新不产生并发风暴。
2. **目录完整性。** 成功空、仅有被过滤的模型、坏页、重复游标、总时限或字节超限、401/403、429、5xx、可展示的旧快照各自有样例。完整空遵循各协议语义。Trae 诊断缺组或空响应不能撤权。Kimi 续页未受支持时应报告不完整。
3. **两个输入的实际效果。** 覆盖新建、编辑、复制、全局 / 按 App、透传 / 固定、未绑定、按 App 测试覆盖、仅开启单一 Surface、已有手填模型。读取不写 Provider，选择后只改对应字段，保存再打开得到同一值。触发模型测试时核对实际发送的 wire model 和对应账号。
4. **外部效果。** 将目录请求数和生成请求数分开断言。打开菜单不会执行模型探测、触发健康写入或更改 Share 公布目录。针对新开放的 Claude、Codex、Trae 国际管理读，各做一条原 Share/原生客户端路径的独立回归。
5. **实施时更新合同。** 按实际变更更新 Registry operation / Web 命令、相关供应商合同、协议证据和覆盖数据源，再生成受影响的矩阵。真实验收分账号、站点和通道记录脱敏时间、来源、数量及代表模型结果。当前资料只能支持方案可行性。[协议证据](protocol-evidence.md) · [覆盖矩阵](coverage.md) · [现有 Web 合同](../../assets/contract/web-runtime-contract.json)

本次复核在 Node 20.20.2、jsdom 下运行了四个现有 Web 测试文件，共 65 项通过。编辑器和草稿的 49 项覆盖 Devin 选择器、Buddy 继承、raw 测试模型等行为。Buddy 选择器和管理 API 的 16 项还涵盖自动加载、绑定切换后的晚回包、失败保留手填值与显式刷新。另在 Trae Hub 固定提交的临时副本运行 `test_live_catalog`，7 项离线样例通过，包含国际目录的同区请求、分组优先级和仅供诊断的模型。新增上游路径的账号可用性仍待真实回执验证。[Web 编辑器](../../web-src/src/server/providers/bundles/ProviderBundleEditor.test.tsx#L294) · [草稿](../../web-src/src/server/providers/bundles/bundleDraft.test.ts#L42) · [Buddy 选择器](../../web-src/src/server/providers/bundles/BuddyModelSelector.test.tsx#L89) · [管理 API](../../web-src/src/lib/api/providers.test.ts#L56) · [Trae 参考样例](https://github.com/shuishuipingan/trae2api-hub/blob/f34ece19720407525738a2537fb012eadedb170f/test_live_catalog.py#L20)
