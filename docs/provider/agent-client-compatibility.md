# Agent Client Compatibility

本文说明 Agent 客户端（Claude Code、Codex、WorkBuddy 等）与 Provider 类型之间的兼容性如何记录、观测和维护。客户端指发出请求的 Agent 程序，与请求使用的 App 入口（`claude`、`codex`）不是一回事：WorkBuddy 经 Chat Completions 调用时走 `codex` 入口，但它的提示词和工具模板与 Codex CLI 完全不同，上游的拒绝也因此不同。

## 两类数据

| 数据 | 来源 | 作用 |
| --- | --- | --- |
| 兼容性合同 | `assets/contract/provider-client-compatibility.json`，由人审核 | 记录某客户端版本在某 Provider 的某入口上有什么证据、已知限制和回归测试 |
| 运行观测 | Usage 记录中的 `clientFamily` / `clientVersion`、`GET /web-api/usage/clients` 聚合与指标 `tokenswitch_provider_client_outcome_total` | 按客户端和版本统计实际请求的结果，用于发现新版本带来的回归；Web 的 Usage “客户端”页签、客户端筛选和 Provider 编辑页的“Agent 客户端”卡片使用同一聚合，未记录客户端的旧记录归为 `unrecorded` |

运行观测只用于发现问题，不会自动提升合同中的状态。合同中的条目只能由人基于证据修改，并由 `scripts/audit/audit-provider-client-compatibility.mjs` 校验。

## 客户端识别

客户端族的定义在 `src/domain/usage/agent_client.rs`，识别规则在 `src/proxy/agent_client.rs`，注册表在 `assets/contract/agent-clients.json`，三者由审计保持一致。

- 识别只读请求头，不读请求体，对所有 Provider 相同，在转发路径上没有额外开销。
- 识别结果是调用方的自报，只是观测，不参与鉴权、路由、配额和计费。Provider 的请求整形（例如 Devin 对 Claude Code 身份行的处理）仍按请求内容判断，因为子代理请求可能带着其他客户端的内容却没有对应的请求头。
- 每条规则至少需要两个信号，或一个专属的产品名；只有通用 SDK 头（如 `x-stainless-lang`）时记为 `other`。
- 只保存客户端族和规范化后的版本号。版本必须以数字开头、最长 32 个字符、只含 `[0-9A-Za-z.+-]`，否则丢弃而不是截断。原始 `User-Agent` 不落盘。
- 与 Router `agent_detect` 共有的客户端使用相同的 key；`workbuddy`、`codebuddy`、`gemini-cli` 目前只有 Server 识别。
- 健康检查请求不记录客户端。

## 状态与验证级别

`status` 描述兼容结论：

| 状态 | 含义 |
| --- | --- |
| `supported` | 已知的上游拒绝均已处理，主流程可用 |
| `partial` | 部分能力或部分路径尚未验证，或仍有已知的上游限制 |
| `known_issue` | 已复现问题且尚未修复，`limitations` 写明现象与绕过方法 |
| `unsupported` | 明确不支持；可以没有回归测试 |

`verificationLevel` 描述证据强度，从弱到强：

| 级别 | 含义 |
| --- | --- |
| `fixture_verified` | 只有使用合成请求或签名 Share fixture 的自动化测试 |
| `replay_verified` | 抓取的真实客户端请求（或在真实账号上的合成对照）经真实上游重放通过，但部署后的真实客户端尚未验收 |
| `controlled_verified` | 真实客户端二进制经真实 Router/Server 连到受控上游通过 |
| `live_verified` | 真实客户端二进制经生产路径连到真实上游完成，必须附 `receipt` |

## 提升规则

- 新增条目或提升级别时，先在 `docs/provider/protocol-evidence.md` 记录证据小节，条目的 `evidence` 引用该小节的完整标题行。
- `tests` 至少列出一个 `src` 中实际存在的回归测试函数名（`unsupported` 除外），审计会核对函数存在。
- 只有 `live_verified` 可以带 `receipt`，且必须带。`receipt` 引用记录真实验收的证据小节，并用一句话说明验收内容。
- 运行观测中的成功率不能作为提升依据；它可以触发调查，调查结论再按上面的流程写入。
- Provider 编辑页对验证日期超过 60 天的条目显示“需复验”。该判断在展示时计算，审计不因日期推移失败。
- 一个条目只对应一个客户端版本。新版本验证后新增条目，旧条目保留，便于对比回归。
- 单个账号、单个站点的结论不外推到其他站点或同 Adapter 的其他 Provider；共用 Adapter 的 Provider 只能按其自身证据定级。

## 维护

1. 修改 `assets/contract/provider-client-compatibility.json` 或 `agent-clients.json`。
2. 运行 `node scripts/audit/audit-provider-client-compatibility.mjs` 校验。
3. 运行 `node scripts/audit/audit-provider-coverage.mjs` 重新生成 `docs/provider/coverage.md` 中的兼容性表格，再用 `--check` 确认同步。
4. 新增客户端族时，同时修改 `AgentClientFamily`、识别规则及其测试、`agent-clients.json` 和 Web 文案；与 Router 共有的客户端还需核对 Router 的 `agent_detect` key。

## 新版本回归排查

客户端升级后某 Provider 开始失败时：

1. 在 Provider 详情的客户端观测中确认失败集中在哪个客户端版本，或用请求详情中的“请求客户端”核对单条请求。
2. 用 `node scripts/clients/capture.mjs --out capture.json [--count N] [-- <客户端命令>]` 在本机回环抓取该客户端版本的真实请求。抓取服务只监听回环地址，对每个请求返回 400 且不转发上游；认证类请求头和名称像凭据的查询参数（如 `key`、`token`）在写盘前替换为 `<redacted>`，文件权限为 0600。例如 Claude Code 可用 `-- claude --print "<合成提示>"`。带命令时客户端在新建的空临时目录中运行，`ANTHROPIC_BASE_URL`、`OPENAI_BASE_URL` 指向抓取服务，凭据为占位值，临时目录在退出时删除。客户端仍应使用独立配置，避免读取真实项目和账号。
3. 用 `TOKENSWITCH_SHARE_URL=… ROUTER_API_TOKEN=… node scripts/clients/replay-bisect.mjs capture.json [--report report.json]` 经同一 Share 重放并逐级二分。顺序为整个请求、去掉工具、每个工具单独发送（系统文本替换为占位）、每段系统文本单独发送，再对被拒的工具描述或系统文本按段落、行、句子二分，定位被拒绝的最小片段。Share 地址和密钥只从环境变量读取，`ROUTER_API_TOKEN_HEADER` 可改用 `x-api-key` 等请求头；非回环地址必须是 https。每次重放把输出上限压到 `--max-tokens`（默认 32），默认间隔 500 ms、最多 200 次。只有 400、403、422 或流中的内容类错误事件算作拒绝；遇到 401、413、429、5xx 或过载、限流类错误时立即停止，不据此二分。重放时去掉被替换的查询参数。报告只保留状态码、错误类型与错误码，以及上游消息的长度和摘要。
4. 用 `node scripts/clients/synthesize-fixture.mjs capture.json --out fixture.json` 生成回归 fixture。它保留识别客户端的请求头、系统文本和工具定义，把用户和助手轮次、工具结果替换为合成文本，去掉 `metadata`，并替换家目录路径、邮箱、UUID 和常见令牌格式。提交前仍需人工检查，再写成 Rust 测试。
5. 按“提升规则”在 `protocol-evidence.md` 记录证据并新增条目。

记录证据时不写入上游返回的原始拒绝消息，只记录长度与摘要；不记录凭据、Share 密钥或完整的原始 `User-Agent`。

## Router 展示

- 兼容性合同的公开投影由 `scripts/generate-agent-client-compatibility.mjs` 生成：Server 内为 `assets/generated/agent-client-compatibility.json`，发布时用 `--export-router <Router checkout>` 写入 Router 的 `frontend/lib/generated/agent-client-compatibility.json`，`--check` 校验同步。投影只含 Provider 类型、App、客户端、版本、状态、验证级别和日期；证据、测试、`receipt` 与 `limitations` 是工程记录，不对买家公开。
- Router 的共享市场卡片按 Share 各 App 的 `providerType` 列出 `supported` / `partial` 的客户端，租用确认的技术明细列出每个 App 的全部条目。没有 `providerType` 或没有条目时不显示，展示不影响租用。
- Router 宣告 `shareRequestClientIdentityV1` 后，Server 在 Share 请求日志中附 `clientFamily` / `clientVersion`；未宣告时省略。Router 校验格式后存入 `share_request_logs`，并在请求记录中显示。

## 回滚边界

Usage 记录新增的 `clientFamily` 和 `clientVersion` 为可选字段，值为空时不序列化。`UsageLog` 拒绝未知字段，因此回滚到不认识这两个字段的旧版本后，旧版本无法读取新版本写入的带客户端信息的记录。这与此前 Usage 新增字段的回滚边界相同：需要回滚时，先回滚到包含这两个字段定义的版本，或在回滚前导出用量。

读取时遇到不认识的客户端族 key（例如由更新的版本写入）按未知处理，不报错。
