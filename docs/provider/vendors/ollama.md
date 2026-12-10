# Ollama Cloud

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Ollama Cloud 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable contract |
| 覆盖 Family | Ollama API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Ollama Cloud 使用 Provider 持有的 Cloud key，把 Claude/Codex 请求桥到 OpenAI Chat。官方 daemon 的 Responses/cloud passthrough 只作为对照。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Ollama API Key | Claude、Codex | stable | open_ai_chat | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex Surface 都走 `http.openai_chat` driver。
- 保留 finish 后的合法尾部 usage，迟到内容按协议错误处理。
- 账号/profile/plan 与 usage 通过官方 Cloud endpoints 读取。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Ollama Cloud Chat API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Ollama Cloud 的 quota client 并发读取 `/api/me` 与 `/api/usage`，使用 Provider-owned key 和同 generation stale 规则。

## 协议原理

- Chat finish_reason 是终态必要条件之一，不能因为出现 `[DONE]` 就忽略缺失 finish。
- quota partial、redirect、body limit 和认证清理独立处理。
- 官方 daemon Responses 路由不自动成为本仓上游协议。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| ollama | 官方 daemon `/v1/responses`、cloud passthrough 与 ChatHandler 路由对照。 | 本地 daemon NDJSON 或无需认证的假设。 |
| 9router | Ollama NDJSON 转换差异对照。 | 把本地 NDJSON 转换器当作 Cloud Chat 合同。 |
| OmniRoute / 9router | coding-plan baseline 中的 Cloud quota endpoint 证据。 | 非官方余额推断和 console cookie scraping。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Cloud 原生 Responses、第二轮工具结果、长度终止和计量仍需真实 Cloud key receipt。

## 深入合同与证据

- [api-key-coding-plans](../api-key-coding-plans.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
