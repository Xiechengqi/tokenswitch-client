# OpenRouter

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 OpenRouter 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable |
| 覆盖 Family | OpenRouter |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

OpenRouter 是静态 Key 上游。Claude Profile 使用 Anthropic Messages，Codex Profile 使用 OpenAI Responses；不能用参考项目的默认 Chat 配置替代本仓 Profile 事实。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| OpenRouter | Claude、Codex | stable | anthropic_messages、open_ai_responses | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude Surface 走 `http.anthropic_messages`，Codex Surface 走 `http.openai_responses`。
- 凭据由 Provider 持有，支持固定模型或透传策略。
- 目录与连接测试使用同一 runtime plan。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[OpenRouter upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- OpenRouter 没有专用 OAuth runtime；复杂性集中在通用 HTTP driver、协议转换和模型路由策略。

## 协议原理

- 同一 API Key 不意味两个 Surface 使用同一上游协议。
- 模型能力取决于上游模型与本仓 adapter 交集，不用参考目录外推 tools。
- 错误透传和 usage 以所选协议为准。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OmniRoute | OpenRouter registry/default Chat 差异对照。 | 默认 Chat 配置不能代表本仓 Messages/Responses Profile。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 真实 key 的模型可用性、价格和限流以 OpenRouter receipt 为准。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
