# Anthropic Claude

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Anthropic Claude 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable |
| 覆盖 Family | Claude OAuth；Anthropic API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Anthropic 入口覆盖官方 API Key、bearer relay 与 Claude OAuth。OAuth 版本把 Claude Code 的 Messages/count_tokens 身份、thinking、cache control、工具 ID 和套餐信号固定在一个明确账号上。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Claude OAuth | Claude | stable | anthropic_messages | oauth | managed_account | ✓/✓/✓ |
| Anthropic API Key | Claude | stable | anthropic_messages | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 暴露 `POST /v1/messages` 与 count_tokens；API Key 与 OAuth 都走 Anthropic Messages。
- 保留流式、工具、图片、thinking、cache usage 和多轮工具结果关联。
- Claude OAuth 读取套餐、周窗和模型能力投影，但不把目录可见性当作真实 entitlement。

## 请求路径

```mermaid
flowchart LR
  A[Claude client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Anthropic Messages API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Claude OAuth 使用 `oauth.claude_messages` driver 和 Claude Code wire identity；API Key 使用 `http.anthropic_messages` driver，出站不伪装成 CLI。

## 协议原理

- Messages 请求在出站前做语义校验。无法无损表达的 system、tool、thinking 或 cache 形状会失败关闭。
- 空白无签名 thinking 只在明确边界内清理；完整空轮返回 400，不伪造历史。
- usage 以最终上游观测为准，失败前已观察用量也写入唯一失败记录。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI | Claude effort、OAuth 身份、目录与刷新差分；固定多个 commit 作为只读证据。 | 账号池、TLS 指纹复制、无 deadline 的 detached drain 和猜测 advisor/密文规则。 |
| codex2api | 订阅 OAuth 分页模型目录和 Claude OAuth 发现对照。 | 跨账号调度、任意协议 fallback 和未经证明的自动恢复。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Fable 5.2 等专项真实验收需要 `node scripts/smoke/claude-real-receipt.mjs --operation fable_5_2` 和独立 receipt。

## 深入合同与证据

- [claude-oauth](../claude-oauth.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
