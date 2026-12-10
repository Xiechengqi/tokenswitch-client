# Custom Provider

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Custom Provider 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

> Custom 的 Registry 行不显示固定 driver capability，因为实际 driver 由每个 binding 的上游协议在运行时解析。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable |
| 覆盖 Family | Custom |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Custom Provider 是用户自定义上游。它可以在 Claude、Codex、Gemini 三个 Surface 中选择 Anthropic Messages、OpenAI Chat、OpenAI Responses 或 Gemini Native 上游。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Custom | Claude、Codex、Gemini | stable | — | — | custom | —/—/— |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 三个 App Surface 都可创建 Custom binding。
- 上游协议、认证、headers、模型策略和 endpoint 由表单显式配置。
- 不提供快捷预设；身份、认证和模型行为都按保存的绑定解释。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex / Gemini client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Custom upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Custom 的 driver 在运行时按 binding 解析，不由 Registry 固定；`resolve_custom_binding` 是边界。

## 协议原理

- Custom 的能力是绑定驱动与上游能力的交集，不因选择某个 Logo 或名称改变分类。
- 完整目录读取拒绝错误信封；Gemini Native 另有候选分段与动作交集合同。
- 自定义 header 不得覆盖认证、hop-by-hop 或受保护代理身份命名空间。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

当前文档没有记录外部实现作为该供应商的协议证据。行为以本仓 Registry、官方接口形状和离线 fixture 为准。

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 每种 Custom 上游协议都要按实际绑定分别验收；不能用其他 Custom 的 receipt 替代。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
