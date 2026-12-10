# GitHub Copilot

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 GitHub Copilot 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | GitHub Copilot |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

GitHub Copilot 通过短票、席位目录和 entitlement 检查，把 Claude/Codex 请求桥到 Copilot 原生 Messages/Responses/Chat。github.com 与 GHES 需分开验收。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| GitHub Copilot | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 支持 token exchange、model/quota、套餐/SKU、premium 月界和 Claude/Codex bridge。
- 生成前按目录 `billing.restricted_to`、账号权益和端点检查。
- 原生 Responses 输出项 ID、双工具续轮和非流终态有回环合同。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[GitHub Copilot API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Copilot optimizer/model map 是本仓维护的适配边界；专用 resident catalog 与 quota 客户端按账号 generation 隔离。

## 协议原理

- 目录声明、套餐字符串和实际 entitlement 是独立事实，未知套餐标 unverified。
- 有限 premium、组织池与 Share 月界分别计量，不把 plan 字符串当作账单。
- Decisions 是独立非流操作，不能用普通 chat receipt 替代。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI | Copilot executor 与 Decisions 非流端点对照。 | 把 Decisions 混进普通生成或忽略端点限制。 |
| magpie | 套餐、SKU、教育账号和 plan model 证据。 | 教育/付费 plan 字符串相同不代表 entitlement 相同。 |
| OmniRoute | GitHub/GHE Copilot executor 形状对照。 | 外仓账号池和任意 enterprise 推断。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- github.com/GHES、套餐升降级、企业域、短票轮换与 Decisions 真实验收仍 pending。

## 深入合同与证据

- [copilot](../copilot.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
