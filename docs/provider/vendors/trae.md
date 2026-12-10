# Trae

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Trae 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | Trae CN Solo；Trae CN raw_chat；Trae Intl raw_chat |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Trae 覆盖国内 SOLO、国内 raw_chat 与国际 raw_chat 三条独立驱动。三者端点、设备身份、图片和工具能力不同，不能互换。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Trae CN Solo | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/— |
| Trae CN raw_chat | Claude、Codex | experimental | special | oauth | managed_account | ✓/—/✓ |
| Trae Intl raw_chat | Claude、Codex | experimental | special | oauth | managed_account | ✓/—/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- SOLO 支持结构化工具但拒绝图片；raw_chat 支持图片，文本工具模拟需显式开启。
- CN 与 Intl 使用不同 OAuth origin、浏览器 origin、设备 proof 和目录。
- 目录、额度、模型缓存和会话准备按通道与账号代际隔离。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Trae SOLO / raw_chat]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Trae runtime 分别处理 SOLO/raw decoder、设备私钥签名、目录缓存、会话准备和工具续接。

## 协议原理

- `auth_callback_url` 必须满足官网 `127.0.0.1:<port>/authorize` 白名单，否则登录在官网阶段失败。
- raw 图片与工具模拟是独立能力，不因同一 ProviderType 或账号而扩张到 SOLO。
- 目录变化会撤销旧准备结果；国际 raw 使用显式模型。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| trae2api-hub | SOLO/raw 端点、图片限制、模型组和客户端行为对照。 | mock 字节方言、参考缓冲输出、EOF 补 stop 和无证明新 decoder。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 三条通道的登录、轮换、模型、首段、工具第二轮和图片理解 receipt 必须分别验收。

## 深入合同与证据

- [trae-solo](../trae-solo.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
