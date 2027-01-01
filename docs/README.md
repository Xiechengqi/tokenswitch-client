# 文档索引

> 本文件是 tokenswitch-client 全部文档的**唯一索引**。新增文档必须在此登记并标注状态，否则 `scripts/static-checks.sh` 的文档检查会失败。
>
> 最后核对：2026-12-31。

## 状态标记

| 标记 | 含义 |
| --- | --- |
| **权威** | 描述当前实现，可据以判断行为；改代码时必须同步更新 |
| **生成** | 由脚本生成，**不要手工编辑**，改动源在脚本或 `assets/contract/` |
| **历史** | 已归档，只作过程与决策证据保留；**不得**据此判断当前实现 |
| **数据** | 不是叙述性文档，是脚本消费的固定装置或样本 |

## 非文档目录

`.ai-bridge/` 是 agent handoff 工作区，不是产品文档，不参与本索引。其中的计划、状态和问题清单可能过期；稳定决策必须迁入 `docs/adr/` 或对应权威文档。

## 项目 README

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [README.en.md](README.en.md) | 权威 | 根 `README.md` 的英文完整版；根 README 为中文版 |

## 架构 `docs/architecture/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [overview.md](architecture/overview.md) | 权威 | 三角色拓扑、资金边界、两条链路、模块分层与强约束。**架构叙述的真值来源** |
| [ui-terms.md](architecture/ui-terms.md) | 权威 | Client 界面四语叫法及例外 |
| [request-debug.md](architecture/request-debug.md) | 权威 | Owner 联动调试、协议采集与离线重放 |
| [router-contract.md](architecture/router-contract.md) | 权威 | Server 侧 Router 协议：控制面、探针、IngressContext、Share v7 兼容、v8–v16 能力协商与按量市场来源 |
| [storage.md](architecture/storage.md) | 权威 | 数据目录、文件清单、凭据加密、用量存储、备份、写入锁序 |
| [usage-accounting.md](architecture/usage-accounting.md) | 权威 | Usage token 计量口径 |
| [startup-recovery.md](architecture/startup-recovery.md) | 权威 | 流式启动恢复、有界历史缓存、增量请求恢复与升级就绪判定 |
| [client-identity-recovery.md](architecture/client-identity-recovery.md) | 权威 | 原 Client 身份恢复、控制隧道依赖、永久失联下架与历史修复边界 |

## 指南 `docs/guide/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [getting-started.md](guide/getting-started.md) | 权威 | 启动、三种初始化方式、远程 CLI OAuth、常用命令、本地验证与真实验收 |
| [configuration.md](guide/configuration.md) | 权威 | **全部**配置项与环境变量、请求体上限、Provider 存储格式迁移 |
| [router-integration.md](guide/router-integration.md) | 权威 | Router 联调步骤、验收重点、相关 API、排障 |
| [deployment.md](guide/deployment.md) | 权威 | 生产部署 |
| [alpine-128.md](guide/alpine-128.md) | 权威 | 默认自适应资源管理、Alpine 安装和隔离验证，单核 128 MiB 最低规格待验收 |
| [service-alerts.md](guide/service-alerts.md) | 权威 | 服务异常通知：六种渠道、触发与恢复规则、Webhook 格式、排障 |
| [data-migration.md](guide/data-migration.md) | 权威 | 用下载的备份换机器，或整目录迁移 |
| [remote-debugging.md](guide/remote-debugging.md) | 权威 | 远程环境调试 |

## Provider `docs/provider/`

先读 [Provider 文档导读](provider/README.md)。每个供应商一个单页，深入合同与证据保持分层。

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [README.md](provider/README.md) | 权威 | Provider 文档分层、阅读路径、共同反代模型与证据纪律 |
| [vendors/README.md](provider/vendors/README.md) | **生成** | 全部供应商单页索引；由 `scripts/generate-provider-docs.mjs` 生成 |

### 供应商单页 `docs/provider/vendors/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [Anthropic Claude](provider/vendors/anthropic.md) | 生成 | Claude Messages 原生反代与 Claude Code OAuth。 |
| [OpenAI / Codex](provider/vendors/openai.md) | 生成 | Codex Responses、Chat、WebSocket 与 OAuth 反代。 |
| [Google Gemini](provider/vendors/google.md) | 生成 | Gemini `/v1beta/*` 原生入口与模型目录。 |
| [xAI Grok](provider/vendors/xai.md) | 生成 | Grok OAuth、Grok Build 与 Composer 反代。 |
| [Kimi](provider/vendors/kimi.md) | 生成 | Kimi OAuth 与 Coding API Key 双轨反代。 |
| [Qoder](provider/vendors/qoder.md) | 生成 | Qoder COSY 三凭据 rail 反代。 |
| [Devin](provider/vendors/devin.md) | 生成 | Devin OAuth 与 SWE 模型反代。 |
| [CodeBuddy](provider/vendors/codebuddy.md) | 生成 | CodeBuddy 双站 OAuth 反代。 |
| [WorkBuddy](provider/vendors/workbuddy.md) | 生成 | WorkBuddy 双站 OAuth 与资源包反代。 |
| [OpenCode Zen](provider/vendors/opencode-zen.md) | 生成 | OpenCode Zen 免 Key 免费车道。 |
| [Trae](provider/vendors/trae.md) | 生成 | Trae SOLO 与 raw_chat 三通道反代。 |
| [Kiro](provider/vendors/kiro.md) | 生成 | Kiro OAuth、EventStream、prompt cache 反代。 |
| [Amazon Q](provider/vendors/amazon-q.md) | 生成 | Amazon Q Developer OAuth 反代。 |
| [Ollama Cloud](provider/vendors/ollama.md) | 生成 | Ollama 订阅设备授权、API key、Chat 桥接与余额。 |
| [GitHub Copilot](provider/vendors/copilot.md) | 生成 | GitHub Copilot 席位与原生端点桥。 |
| [DeepSeek](provider/vendors/deepseek.md) | 生成 | DeepSeek API Key 与网页账号归档范围 |
| [AWS Bedrock](provider/vendors/aws-bedrock.md) | 生成 | Bedrock Converse 双凭据反代。 |
| [OpenRouter](provider/vendors/openrouter.md) | 生成 | OpenRouter Messages/Responses 双协议反代。 |
| [NVIDIA](provider/vendors/nvidia.md) | 生成 | NVIDIA OpenAI-compatible Chat 反代。 |
| [Zhipu GLM](provider/vendors/zhipu.md) | 生成 | Zhipu GLM Coding Plan。 |
| [Alibaba Bailian](provider/vendors/bailian.md) | 生成 | Alibaba Bailian Coding Plan。 |
| [MiniMax](provider/vendors/minimax.md) | 生成 | MiniMax Coding Plan。 |
| [Volcengine](provider/vendors/volcengine.md) | 生成 | Volcengine Coding Plan。 |
| [Xiaomi MiMo](provider/vendors/xiaomi-mimo.md) | 生成 | Xiaomi MiMo Coding Plan。 |
| [Custom Provider](provider/vendors/custom.md) | 生成 | 自定义 HTTP 上游与协议桥。 |
| [Muse Code 与 Muse Web](provider/vendors/muse.md) | 生成 | 订阅授权、Share 推理和网页媒体任务。 |
| [Cursor（已退役）](provider/vendors/cursor.md) | 生成 | Cursor 退役与 Grok Build 迁移。 |
| [Antigravity / Agy（已退役）](provider/vendors/antigravity.md) | 生成 | Antigravity/Agy 退役迁移。 |
| [Perplexity Web（隐藏）](provider/vendors/perplexity.md) | 生成 | Perplexity Web Cookie session 反代。 |

### 横向证据、矩阵与计划

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [protocol-evidence.md](provider/protocol-evidence.md) | 权威 | Provider 合同权威与外部协议证据边界；按日期追加的协议证据记录 |
| [enhancement-plan.md](provider/enhancement-plan.md) | 计划 | 订阅账号反代与参考仓对比、当前增强计划及实施记录 |
| [订阅 OAuth 模型发现计划](provider/oauth-model-discovery-plan.md) | 计划 | 14 个可新建类型的固定上游模型与测试模型选项、按账号取数依据、实施顺序和验收条件 |
| [presentation.md](provider/presentation.md) | 权威 | 真实供应商身份、单一市场分类、同源图标资产与独立能力协商 |
| [agent-client-compatibility.md](provider/agent-client-compatibility.md) | 权威 | Agent 客户端识别、Provider×客户端兼容性合同的状态与提升规则、新版本回归排查、Router 展示投影与请求日志能力，以及 Usage 客户端字段的回滚边界 |
| [coverage.md](provider/coverage.md) | **生成** | 由 `scripts/audit/audit-provider-coverage.mjs` 生成，源为 `assets/contract/provider-coverage.json` |
| [regression-matrix.md](provider/regression-matrix.md) | 权威 | Code Agent 回归矩阵的说明与判读口径；矩阵数据本身以同目录 `regression-matrix.json` 为准 |
| [regression-matrix.json](provider/regression-matrix.json) | 数据 | 矩阵**真值来源**；被 smoke、static checks 与 release readiness 消费 |
| [transform-coverage.md](provider/transform-coverage.md) | 权威 | 跨协议 transform 覆盖 |

### 深入实现合同

这些文档面向改代码和审协议的人。入门阅读请先使用供应商单页。

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [claude-oauth.md](provider/claude-oauth.md) | 权威 | Claude OAuth 单账号反代 |
| [codex-oauth.md](provider/codex-oauth.md) | 权威 | Codex OAuth 单账号反代 |
| [grok-oauth.md](provider/grok-oauth.md) | 权威 | Grok OAuth 单账号反代 |
| [copilot.md](provider/copilot.md) | 权威 | Copilot 精确账号目录、原生端点、请求语义保护与 scope fencing |
| [kimi-code.md](provider/kimi-code.md) | 权威 | Kimi Code 单账号反代 |
| [qoder-cosy.md](provider/qoder-cosy.md) | 权威 | Qoder COSY 单账号反代、站点/凭据 rail、动态 capability 与签名边界 |
| [codebuddy-oauth.md](provider/codebuddy-oauth.md) | 权威 | CodeBuddy OAuth 单账号反代实现合同 |
| [workbuddy-oauth.md](provider/workbuddy-oauth.md) | 权威 | WorkBuddy 独立产品、原生双站 OAuth 与真实验收边界 |
| [trae-solo.md](provider/trae-solo.md) | 权威 | Trae SOLO / raw_chat 单账号反代合同 |
| [deepseek-web.md](provider/deepseek-web.md) | 权威 | DeepSeek Official 归档决定与存量绑定边界 |
| [api-key-coding-plans.md](provider/api-key-coding-plans.md) | 权威 | typed API Key Plan、外部证据漂移门禁与 Ollama Cloud |
| [web-session.md](provider/web-session.md) | 权威 | Grok/Perplexity Web Session 隐藏 typed Provider 与 live-pending 门禁 |
| [opencode-zen.md](provider/opencode-zen.md) | 权威 | OpenCode Zen 免 Key 免费车道。现行[目录与缓存版本 5](provider/protocol-evidence.md#opencode-zen-目录与缓存版本-5) |
| [kiro-prompt-cache.md](provider/kiro-prompt-cache.md) | 权威 | Kiro Prompt Caching 语义、usage 来源与 SQLite 持久化边界 |
| [kiro-images.md](provider/kiro-images.md) | 权威 | Kiro/Amazon Q 图片字段预算、动画保真与取消资源归属 |
| [gemini-cli.md](provider/gemini-cli.md) | 权威 | Gemini CLI 退役、历史只读兼容与账号迁移边界 |
| [cursor.md](provider/cursor.md) | 权威 | Cursor 退役与 Grok Build 迁移 |
| [antigravity-oauth.md](provider/antigravity-oauth.md) | 权威 | Antigravity OAuth 退役、Share 迁移与历史数据 |

## Share `docs/share/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [access-policy.md](share/access-policy.md) | 权威 | Share 授权、站内 Token 市场挂售与官验、执行限制及一次性迁移 |
| [user-usage-rebase.md](share/user-usage-rebase.md) | 权威 | Share 用户用量重基线 |
| [account-reset.md](share/account-reset.md) | 权威 | 账号重置周期实现、全供应商门槛、53项离线映射、存储恢复和review；真实验收独立live_pending |
| [market-trials.md](share/market-trials.md) | 权威 | v9 一次性市场试用、请求阶段归属、迟到用量、重启隔离与正式授权确认 |
| [market-termination.md](share/market-termination.md) | 权威 | Share 立即退租的原 entitlement 撤权、SQLite 最终消费归档、独立能力协商和不可变签名回执；资金仍由 Router 管理 |
| [quota-unit-conversions.md](share/quota-unit-conversions.md) | 权威 | 普通授权 Token / USD 即时切换、历史证据、签名预览、校准、原子回执与恢复 |
| [extended-capabilities.md](share/extended-capabilities.md) | 权威 | v14 个人媒体与工具权限、Token 与美元计量、请求详情及升级恢复 |
| [value-quotas.md](share/value-quotas.md) | 权威 | v10 双口径额度、有界预占与结果分类结算、作用域阻断与对账、生效规则、错误码、规范签名与 knownRevision、就绪诊断和 live_pending 门槛 |
| [daily-quota.md](share/daily-quota.md) | 权威 | 按每日美元额度出售的授权：能力协商、并发、平台价限制与签名日报 |
| [universal-value-metering.md](share/universal-value-metering.md) | 权威 | 全供应商美元等值额度、统一准入与终结、传输及资源计量覆盖和验收边界 |

## 验收 `docs/acceptance/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [real-acceptance-runbook.md](acceptance/real-acceptance-runbook.md) | 权威 | 真实验收 runbook |
| [manual-ui-checklist.md](acceptance/manual-ui-checklist.md) | 权威 | UI 人工验收清单 |
| [router-share-acceptance.md](acceptance/router-share-acceptance.md) | 权威 | Router / Share 联调验收 |

## 决策记录 `docs/adr/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [0001-web-terminal-ops-shell.md](adr/0001-web-terminal-ops-shell.md) | 权威 | Web 终端运维 shell |

## 历史 `docs/history/`

以下文档**全部为归档件**，每份开头带只读横幅。它们记录了迁移与整改的过程与决策，**不代表当前实现**，不得据以判断目录结构、行号、测试数量、能力状态或产品边界。

| 文档 | 说明 |
| --- | --- |
| [deepseek-web.md](history/deepseek-web.md) | DeepSeek Official 网页账号原协议与验证记录 |
| [architecture-refactor-plan.md](history/architecture-refactor-plan.md) | 架构重构计划 |
| [code-audit-gap-plan.md](history/code-audit-gap-plan.md) | 代码审计缺口计划 |
| [code-plan-enhancement-plan.md](history/code-plan-enhancement-plan.md) | 代码计划增强 |
| [system-audit-and-normalization-plan.md](history/system-audit-and-normalization-plan.md) | 三方系统审计与规范化 |
| [market-replacement-sub2api-plan.md](history/market-replacement-sub2api-plan.md) | 独立 Market 候选实现评估 |
| [token-market-decoupling-plan.md](history/token-market-decoupling-plan.md) | 旧 Token Market 解耦实施计划 |
| [token-market-decoupling-review.md](history/token-market-decoupling-review.md) | 旧 Token Market 解耦 Review |
| [server-pre-fix.md](history/server-pre-fix.md) | Server 前置修复记录 |
| [provider-enhancement-ledger.md](history/provider-enhancement-ledger.md) | 2026-08 至 2026-12-01 反代增强总账（原根目录 `tokenswitch-client-enhance.md`） |
| [proxy-comparison-plan-2026-11-27.md](history/proxy-comparison-plan-2026-11-27.md) | R6 成熟反代对比与增强计划（已关闭，跟踪见总账 §24） |
| [proxy-provider-focus-plan-2026-11-27.md](history/proxy-provider-focus-plan-2026-11-27.md) | R6F 五类供应商深度对比（已关闭；Antigravity/Agy 轨道已退役） |
| [proxy-implementation-review-2026-11-27.md](history/proxy-implementation-review-2026-11-27.md) | R6 / R6F 21 项实施与整体 review |
| [code-plan-delta-2026-08-23.md](history/code-plan-delta-2026-08-23.md) | 2026-08-23 Code Plan 协议增量 |
| [code-plan-enhancement-2026-08-24.md](history/code-plan-enhancement-2026-08-24.md) | 2026-08-24 七类低分 Code Plan 追踪（全部完成） |
| [code-plan-implementation-2026-08-30.md](history/code-plan-implementation-2026-08-30.md) | 2026-08-30 低分 Code Plan 实施循环 |
| [quota-hardening.md](history/quota-hardening.md) | 2026-11-18 额度加固实现与 review 记录 |

## 其他

| 路径 | 状态 | 说明 |
| --- | --- | --- |
| [provider-fixtures/](provider-fixtures/) | 数据 | Provider 固定装置目录，由 `scripts/release-readiness.sh` 的 secret audit 遍历 |
| `remaining-work-index.md` | — | **本地-only 工作索引，已 gitignore，不提交**；仓库中不存在该文件属正常 |

## 第三方声明 `docs/legal/`

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [third-party-notices.md](legal/third-party-notices.md) | 权威 | 第三方代码、资产许可证与归属；`SOURCE_PROVENANCE.json` 的 `notice` 字段指向此处 |

## 仓库根目录

根目录只放 `README.md` 和 `AGENTS.md`，其他文档一律放进 `docs/` 的分类目录。`scripts/audit/audit-docs-index.mjs` 会拒绝根目录中的其他 Markdown 文件。

| 文档 | 状态 | 说明 |
| --- | --- | --- |
| [../README.md](../README.md) | 权威 | 产品定位、能力矩阵、快速入口 |
| [../AGENTS.md](../AGENTS.md) | 权威 | 开发约定：产品边界、依赖方向、状态写入、UI 独立性、验证清单 |

## 外部真值来源

| 主题 | 位置 |
| --- | --- |
| Router 内部架构与术语表 | `tokenswitch-router/docs/architecture/overview.md`（§0 术语表为词汇标准） |
| Router ↔ Server 协议线格式 | `tokenswitch-router/docs/architecture/protocol.md` |
| 站内按量市场准入、调度与结算 | `tokenswitch-router/docs/architecture/token-market.md`，卖家操作见[挂售与时段](https://docs.tokenswitch.org/token-market/selling/) |
| Market 资金模型（平台钱包、充值与 Provider 收益自动到账） | `tokenswitch-router/docs/wallet/market-platform-wallet.md`、`tokenswitch-router/docs/wallet/market-earnings-automatic-credit.md` |
| Router UI 测试计划 | `tokenswitch-router/docs/ui/ui-test-plan.md` |
| Router 文档索引 | `tokenswitch-router/docs/README.md` |
| 系统级文档站 | `tokenswitch-docsify` → https://docs.tokenswitch.org |
| Provider 产品范围与身份 | `assets/contract/server-provider-requirements.json` 与 `assets/contract/provider-registry.json` |

## 旧路径映射

2026-08-20 的文档重组把散落在根目录与 `docs/` 平铺层的文件收进分类子目录；2026-12-07 又把根目录剩余文档移入 `docs/`。外部引用旧路径时按下表更新：

| 旧路径 | 新路径 |
| --- | --- |
| `PROTOCOL_EVIDENCE.md` | `docs/provider/protocol-evidence.md` |
| `THIRD_PARTY_NOTICES.md` | `docs/legal/third-party-notices.md` |
| `client-enhance.md` | `docs/provider/enhancement-plan.md` |
| `tokenswitch-client-enhance.md` | `docs/history/provider-enhancement-ledger.md` |
| `docs/provider/proxy-comparison-plan-2026-11-27.md` | `docs/history/proxy-comparison-plan-2026-11-27.md` |
| `docs/provider/proxy-provider-focus-plan-2026-11-27.md` | `docs/history/proxy-provider-focus-plan-2026-11-27.md` |
| `docs/provider/proxy-implementation-review-2026-11-27.md` | `docs/history/proxy-implementation-review-2026-11-27.md` |
| `docs/provider/code-plan-delta-2026-08-23.md` | `docs/history/code-plan-delta-2026-08-23.md` |
| `docs/provider/code-plan-enhancement-2026-08-24.md` | `docs/history/code-plan-enhancement-2026-08-24.md` |
| `docs/provider/code-plan-implementation-2026-08-30.md` | `docs/history/code-plan-implementation-2026-08-30.md` |
| `docs/share/quota-hardening.md` | `docs/history/quota-hardening.md` |
| `docs/usage-token-accounting.md` | `docs/architecture/usage-accounting.md` |
| `docs/deployment.md` | `docs/guide/deployment.md` |
| `docs/server-data-migration.md` | `docs/guide/data-migration.md` |
| `docs/remote-debugging.md` | `docs/guide/remote-debugging.md` |
| `docs/provider-coverage.md` | `docs/provider/coverage.md` |
| `docs/code-agent-regression-matrix.md` | `docs/provider/regression-matrix.md` |
| `docs/code-agent-regression-matrix.json` | `docs/provider/regression-matrix.json` |
| `docs/transform-coverage.md` | `docs/provider/transform-coverage.md` |
| `docs/claude-oauth.md` | `docs/provider/claude-oauth.md` |
| `docs/codex-oauth.md` | `docs/provider/codex-oauth.md` |
| `docs/grok-oauth.md` | `docs/provider/grok-oauth.md` |
| `docs/kimi-code.md` | `docs/provider/kimi-code.md` |
| `docs/cursor-agentservice-acceptance.md` | `docs/provider/cursor.md` |
| `docs/share-access-policy.md` | `docs/share/access-policy.md` |
| `docs/share-user-usage-rebase.md` | `docs/share/user-usage-rebase.md` |
| `docs/real-acceptance-runbook.md` | `docs/acceptance/real-acceptance-runbook.md` |
| `docs/manual-ui-checklist.md` | `docs/acceptance/manual-ui-checklist.md` |
| `docs/router-market-acceptance.md` | `docs/acceptance/router-share-acceptance.md` |
| `docs/web-terminal-ops-shell-adr.md` | `docs/adr/0001-web-terminal-ops-shell.md` |
| `docs/architecture-refactor-plan.md` | `docs/history/architecture-refactor-plan.md` |
| `docs/code-audit-gap-plan.md` | `docs/history/code-audit-gap-plan.md` |
| `docs/code-plan-enhancement-plan.md` | `docs/history/code-plan-enhancement-plan.md` |
| `docs/system-audit-and-normalization-plan.md` | `docs/history/system-audit-and-normalization-plan.md` |
| `docs/market-replacement-sub2api-plan.md` | `docs/history/market-replacement-sub2api-plan.md` |
| `docs/token-market-decoupling-plan.md` | `docs/history/token-market-decoupling-plan.md` |
| `docs/token-market-decoupling-review.md` | `docs/history/token-market-decoupling-review.md` |
| `server-pre-fix.md`（仓库根） | `docs/history/server-pre-fix.md` |

## 已下线主题

以下历史设计**不得**在权威文档中被描述为当前可用功能；权威文档可说明其退役边界，完整过程仅在 `docs/history/` 中作为历史记录：

- 旧 Token Market 集成：Market host、`market-http` tunnel、Market proxy 与 Share 出售字段；Router 上的旧注册、出售和代理接口返回 `410 Gone`
- Tauri 桌面端作为 Router 客户端
- Server 内的价格、余额、账单或结算逻辑。资金只存在于 Router：Token Market / Share Market / Client Market 的计费、平台钱包、充值与 Provider 收益自动到账见外部真值来源；Server 执行拼车授权和按量订单的本地校验，回传用量事实
- Share Contract v1 字段：`acl`、`forSale`/`for_sale`、`officialPricePercent`、`forSaleOfficialPricePercentByApp`、`sharedWithEmails`、`marketAccessMode`、`accessByApp`、`appSettings`
