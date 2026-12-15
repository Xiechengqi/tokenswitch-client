# Agent Client Compatibility

本文说明 Agent 客户端（Claude Code、Codex、WorkBuddy 等）与 Provider 类型之间的兼容性如何记录、观测和维护。客户端指发出请求的 Agent 程序，与请求使用的 App 入口（`claude`、`codex`）不是一回事：WorkBuddy 经 Chat Completions 调用时走 `codex` 入口，但它的提示词和工具模板与 Codex CLI 完全不同，上游的拒绝也因此不同。

## 数据来源

| 数据 | 来源 | 作用 |
| --- | --- | --- |
| 兼容性合同 | `assets/contract/provider-client-compatibility.json`，由人审核 | 记录某客户端版本在某 Provider 的某入口上有什么证据、已知限制和回归测试 |
| 协议候选 | `assets/contract/agent-client-protocols.json` | 按入口列出可安排验证的客户端和协议组合。没有适用记录时显示待验证 |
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

## 供应商与接口匹配

兼容性合同 v2 以 `familyId`、`surface`、`protocol`、`client` 和 `clientVersion` 定位一项审核结果。`providerType` 与 Registry 的对应关系由审计核对。可选的 `profileId`、`site`、`minClientVersion` 进一步限定范围。后者指部署的 TokenSwitch Client 版本。没有可靠的站点或构建信息时，限定记录只作条件说明。WorkBuddy 中国站的验证不能替代国际站验收。

- Client 列表只取 `enabledApps`。新建、复制和编辑按当前草稿中启用的接口与 Profile 预览。仅保存过的供应商可以查询自己的近期观测。已停用的接口不会因保留旧配置而进入统计。
- Router 按 Share 的绑定 ID 找当前接口。旧数据没有 family 时，只允许在 Registry 中由 App 与 ProviderType 唯一确定的组合。通用的 `claude`、`codex` 类型不能推断官方 API Key。未绑定、身份冲突、已停用或未开放的接口不进支持统计。
- 每个接口按客户端和协议保留最具体的记录，再按验证日期、新版本和更保守的结论排序。旧记录仍可展开。摘要按客户端去重，跨协议出现不同结论时提示部分支持。只有本地测试的客户端单列。已知问题或不支持的记录单独出现在详情里。
- `capabilities` 只列当前证据直接覆盖的能力。模型目录、生成、流式、工具调用与回传、多轮、会话恢复、图片输入和推理分别审核。未列出代表没有在这一条记录中确认。
- `publicLimitations` 是面向用户的中英文简短说明。公开导出只读取允许公开的字段，保留内部 `limitations`、证据、测试名和回执在工程记录中。

协议候选按客户端公开的接入方式维护。Pi 的依据包括 `earendil-works/pi@e3cbc23cd206efce6f294a36ca6f618f39189a71` 的 `packages/ai/src/types.ts` 第 67–80 行和已安装的 1.7.0 版本。OpenCode 的依据包括 `anomalyco/opencode@ea5c269094dd28e5269497f21c37d666747f0b41` 的 `packages/ai/src/protocols/`。协议目录不参与请求检测或选路，更新时无需访问其他仓库。

## 离线复核与真实验收

`node scripts/clients/compatibility-matrix.mjs` 列出所有可创建的供应商接口、候选协议和已有记录。可传入一个或多个 family ID 过滤，`--json` 输出机器可读清单，`--test-names` 输出合同引用的回归测试。没有证据时保持 `unverified`。

以下命令使用本机单独安装的 Pi CLI。测试建立隔离目录、签名入口与回环上游，关闭工具和扩展。未安装 Pi 时去掉 `--include-ignored`，并把该项标为未执行。

```bash
mapfile -t tests < <(node scripts/clients/compatibility-matrix.mjs --test-names)
test "${#tests[@]}" -gt 0 && RUST_MIN_STACK=67108864 TOKENSWITCH_TEST_PI_CLI="$(command -v pi)" \
  cargo test --locked --offline --lib -- --include-ignored --test-threads=3 "${tests[@]}"
```

真实验收分别记录 Share Owner、授权用户和统一 API 的实际访问结果。先检查模型目录和显式模型，再检查基础生成、流式终态、工具回传、多轮与恢复。对比全局和独立策略下的固定上游、白名单与黑名单。未取得凭据、账号权限或测试额度的组合保持待验证。真实回执只保存脱敏摘要，入表前仍需人工审核。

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

## 发布与 Router 展示

发布时显式指定目标 Router 工作目录。Client 与 Router 的日常构建独立运行。双仓发布校验也可以设置 `TOKENSWITCH_ROUTER_CHECKOUT` 后运行 `scripts/static-checks.sh`。当指定工作目录时，过期的 Router 投影会使检查失败。

```bash
node scripts/generate-readme-compatibility.mjs --export-router "$TOKENSWITCH_ROUTER_CHECKOUT"
node scripts/generate-readme-compatibility.mjs --check --export-router "$TOKENSWITCH_ROUTER_CHECKOUT"
```

该命令一次更新两端的公开目录、中文 README 中标记的兼容性区块和 `docs/assets/compatibility/` 下的图标与校验清单。省略 `--export-router` 时只处理 Client。若供应商展示目录有变动，先按 [供应商展示目录说明](presentation.md) 同步。Router CI 根据本仓库的公开目录和清单检查表格及图片，跨仓校验则从审核合同重新生成两个仓库的预期内容。

README 仅展示至少有一个 ✅ 的行和列。先按当前可创建的供应商类型、站点、接口与协议取最新适用记录，再汇总每个 Agent。全部适用结论为 `supported` 且至少一条超出本地模拟验证才打勾。限定站点或同品牌不同凭据的记录在行名中区分。存在最低部署版本限制时，通用表格保守留空。不同版本、能力与验证方式见 [详细记录](coverage.md#agent-client-compatibility)。

公开目录分别为 Client 的 `assets/generated/agent-client-compatibility.json` 和 Router 的 `frontend/lib/generated/agent-client-compatibility.json`。两端均从本地投影加载，目录校验和覆盖候选协议、Registry 的身份对应和审核记录。Router 的 Share 编辑、查看、市场卡片和租用确认使用同一套规则。模型限制依据最近已发布的策略显示，Share 接口开关立即反映当前草稿。租用确认只在当前列表与报价接口匹配时读取展示数据，兼容性不会写入报价。

Router 宣告 `shareRequestClientIdentityV1` 后，Server 在 Share 请求日志中附 `clientFamily` 和 `clientVersion`。未宣告时省略。日志与兼容性摘要共用本地图标，使用请求自报信息不会改变审核结论。

## 回滚边界

Usage 记录新增的 `clientFamily` 和 `clientVersion` 为可选字段，值为空时不序列化。`UsageLog` 拒绝未知字段，因此回滚到不认识这两个字段的旧版本后，旧版本无法读取新版本写入的带客户端信息的记录。这与此前 Usage 新增字段的回滚边界相同：需要回滚时，先回滚到包含这两个字段定义的版本，或在回滚前导出用量。

读取时遇到不认识的客户端族 key（例如由更新的版本写入）按未知处理，不报错。
