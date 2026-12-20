# DeepSeek

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 DeepSeek 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | API Key stable；Web account experimental |
| 覆盖 Family | DeepSeek Official；DeepSeek API |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

DeepSeek 有两条轨道：静态 API Key 走 Messages/Chat，Web Account 使用显式导入 bearer、session 与 PoW。两条轨道的凭据、域名和恢复语义不能混用。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| DeepSeek Official | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |
| DeepSeek API | Claude、Codex | stable | anthropic_messages、open_ai_chat | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- API Key Claude 入口走 Anthropic Messages，Codex 入口走 Chat。
- Web Account 固定访问 `chat.deepseek.com`，支持 Claude Messages 及经 Messages 桥接的 Codex Chat 和 Responses。
- 支持静态图片、工具参数校验及有界的 Responses 续聊、查询与删除。Gemini Web 和远程压缩仍未开放。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[DeepSeek API / chat.deepseek.com]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；Web bearer 认证失效需显式重导入。
- DeepSeek runtime 把 session、PoW、completion scope、搜索/尾读和 nonce-bound 文本工具模拟隔离在原账号。

## 协议原理

- 401/403 使当前 credential generation 失效，必须显式重导入，不自动借密码、Cookie 或 API key。
- 复用 session 遇到 400/404/409 可重建一次。合法空响应可在输出前用同一账号重试一次。
- 工具仍是 nonce-bound 文本模拟，不能标成 native tools。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| deepseek-web2api-free v4.3.0 | Responses 分支、工具批次校验、图片与 SDK 兼容性。 | 账号池、独立鉴权和外部运行时。 |
| OmniRoute | Web/session/PoW/stream 形状和 FINISHED 后搜索元数据窗口。 | 自动刷新、密码登录、native 工具权限和跨账号 session。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Web bearer、真实搜索引用延迟、401/session 失效计数和 Key 原生 Responses 仍需 receipt。

## 深入合同与证据

- [deepseek-web](../deepseek-web.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
