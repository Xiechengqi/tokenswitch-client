# OpenAI / Codex

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 OpenAI / Codex 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable |
| 覆盖 Family | OpenAI OAuth；OpenAI API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

OpenAI 入口覆盖 Codex OAuth 与 OpenAI API Key。Codex OAuth 同时服务 Claude 与 Codex Surface，核心工作是 Responses/Chat 双向转换、WebSocket 生命周期、图片能力和额度/重置券语义。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| OpenAI OAuth | Claude、Codex | stable | open_ai_responses | oauth | managed_account | ✓/✓/✓ |
| OpenAI API Key | Codex | stable | open_ai_responses | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 暴露 `POST /v1/responses`、`POST /v1/chat/completions`、Responses WebSocket 与图片生成/编辑。
- Responses 与 Chat 可以双向互转，并保留工具、reasoning、usage 与唯一终态。
- Codex OAuth 处理 Device/CLI PKCE、refresh、quota、reset credits 和模型能力。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[OpenAI Responses API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- `oauth.openai_codex` driver 固定 Codex CLI outbound identity；API Key 使用 `http.openai_responses` driver。WS prewarm、compaction 和 Hosted Images 各自有独立能力开关。

## 协议原理

- Responses 生命周期以 response id、sequence、terminal event 和提交点划界；post-commit 不重放。
- WS 断连可在提交前走 HTTP/SSE fallback；已交付业务事件后不再透明重试。
- 429 按证据区分账号额度、模型容量和连接容量，不把所有限流都写成账号冷却。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI | 错误范围、模型目录、Images 路径、WS interrupt/late write 和并发 refresh 对照。 | 自动故障转移、跨账号 token 复用和无提交点语义的重试。 |
| codex2api | 独立文本驱动、跨连接上下文、WHAM expiry/subscription 对照。 | 把参考项目的连接策略或账户文件格式作为运行时输入。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Codex Images、WS prewarm、GPT Image 2.5 等能力在真实 receipt 前保持独立 live_pending。

## 深入合同与证据

- [codex-oauth](../codex-oauth.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
