# Antigravity / Agy（已退役）

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Antigravity / Agy（已退役） 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Retired |
| 覆盖 Family | Antigravity OAuth；Antigravity |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Antigravity OAuth 与 Agy OAuth 已退役。升级和备份恢复会清理 Share 引用、供应商与账号凭据；历史用量和结算记录保留。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Antigravity OAuth | Claude、Gemini | experimental | special | oauth | managed_account | —/—/— |
| Antigravity | Claude、Gemini | experimental | special | oauth | managed_account | —/—/— |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 启动与恢复按固定顺序清理 Share 引用和凭据。
- 多绑定 Share 保留其他可用接口，单绑定 Share 通知 Router 删除。
- 历史类型只用于迁移、退役响应和历史用量读取。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Gemini client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Retired Antigravity upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Registry 中 Antigravity/Agy driver 全部 operations unsupported；退役迁移由启动/恢复路径执行。

## 协议原理

- 退役响应不是普通上游错误，不能触发重新登录或跨供应商 fallback。
- 有 Market 权益或终止确认的记录仍按既有结算路径处理。
- 历史证据可解释迁移，不代表当前可用能力。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI / Antigravity-Manager | 历史目录、quota、Cloud Code 与 Gemini/Claude wire 证据。 | 恢复 Antigravity 生产反代、复制 Manager 桌面行为或推断 Project entitlement。 |

## 验收状态与边界

- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 验收目标是清理、引用保护、历史用量保留和 Router 通知，不是推理成功。

## 深入合同与证据

- [antigravity-oauth](../antigravity-oauth.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
