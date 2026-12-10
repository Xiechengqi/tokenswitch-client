# Kimi

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Kimi 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | OAuth stable contract；API Key experimental |
| 覆盖 Family | Kimi OAuth；Kimi API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Kimi 覆盖 OAuth `kimi_code` 与静态 Coding API Key。OAuth 固定 `.com` 设备身份，桥接 Messages/Chat；API Key 套餐按 region/surface 使用固定 Messages/Chat endpoint。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Kimi OAuth | Claude、Codex | stable | special | oauth | managed_account | ✓/✓/✓ |
| Kimi API Key | Claude、Codex | experimental | anthropic_messages、open_ai_chat | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- OAuth 支持 Device 登录、refresh、目录、K3 effort、thinking replay 和同账号一次 401 恢复。
- 静态 Key 的 Claude 入口走 `/coding/v1/messages`，Codex 入口走 `/coding/v1/chat/completions`。
- 本地展开工具 schema 的 JSON Pointer `$ref`，并有字节、节点和深度预算。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Kimi coding endpoints]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Kimi runtime 维护 thinking replay cache、目录代际、模型 capability 和固定 `.com` 身份；静态套餐由 coding plan contract 编译。

## 协议原理

- 目录声明、默认 effort、客户端别名和实际上游字段是三件独立事实。
- thinking replay 绑定账号/token generation/session；不能把其他供应商的 thinking 伪造成 Kimi 历史。
- 工具 schema 在本地展开，循环、远程引用和超限输入在网络前拒绝。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OmniRoute | 账号目录中的协议、effort、上下文和模态解析。 | 0.26.0 客户端元数据不替代本仓 KimiCLI/1.37.0 身份。 |
| CLIProxyAPI | Home/K3 capability 与 `/coding/v1/responses` 形状对照。 | 404 后换协议、按域名猜测能力和无证明的 Responses executor。 |
| 桌面参考仓 | `.com`/`.ai` 域名配对证据。 | 桌面注入、账号池或地区自动切换。 |
| OmniRoute / 9router | 静态 Coding Plan 的 origin、route、catalog、quota evidence baseline。 | console Cookie 抓额度和无证据 tools 外推。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Kimi 国际区、原生 Responses 第二轮工具和真实套餐目录仍需独立 receipt。

## 深入合同与证据

- [kimi-code](../kimi-code.md)
- [api-key-coding-plans](../api-key-coding-plans.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
