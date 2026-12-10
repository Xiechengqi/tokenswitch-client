# Amazon Q

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Amazon Q 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental |
| 覆盖 Family | Amazon Q Developer |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Amazon Q Developer 与 Kiro 共享部分协议原语，但有独立区域、目录、权益和账号类型。文档把它作为独立供应商验收。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Amazon Q Developer | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex Surface 共用 `special.amazon_q` driver。
- 目录分页、模型上限、权益和 region profile 独立投影。
- 复用 Kiro 类 EventStream、图片和工具边界，但 receipt 独立。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Amazon Q Developer upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Amazon Q runtime 使用独立 resident 模块与 device OAuth client，不继承 Kiro 账号或目录。

## 协议原理

- 同名模型也必须按 Amazon Q 自己的目录准入。
- 明确拒绝会使旧目录失效，不用 Kiro 结果补位。
- 官方 `amazon-q-developer-cli` wire 是协议对照，不是运行时依赖。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| amazon-q-developer-cli | 官方 CLI wire、region/model/endpoint 形状。 | 把 Kiro entitlement、账号或目录当作 Amazon Q 证据。 |
| kiro.rs | 共享 EventStream/usage/image 形状的交叉证据。 | Amazon Q 独立权益和端点不能由 Kiro 推断。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Amazon Q 的权益、模型、工具和图片验收必须单独完成。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
