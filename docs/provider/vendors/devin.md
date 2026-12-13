# Devin

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Devin 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental |
| 覆盖 Family | Devin OAuth |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Devin OAuth 是 server_extension。Server 通过授权中心一次性码或既有 CLI 会话导入账号，再把 Claude/Codex 请求转换到 Devin Connect 协议。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Devin OAuth | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 支持授权、会话导入、`/v3/self` 身份核对、日/周配额和模型目录。
- Claude、Codex、Chat Completions 与 Responses compaction 经自有转换接入。
- 模型 UID、名称和档位来自绑定账号目录，固定默认 `swe-2-1-max`。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Devin Connect API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Devin 模块处理 Connect 帧、签名、客户端工具与用量。目录退避、单个 Share 的模型繁忙和账号额度分别处理。

## 协议原理

- 身份响应必须包含稳定 user ID，账号按用户与组织保存。
- 保留权威空目录。目录暂时不可用时，优先使用同一账号及凭据版本最近 24 小时的目录并标注获取时间。冷启动只保留内置的默认和测试 UID。
- 流式成功依赖 Connect 尾帧和完整 HTTP 响应，不用表面 JSON 成功替代终态。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI | Devin PKCE、user status、model config 和 Connect wire 的只读协议基线。 |  Basic/device fingerprint 之外的未证明认证扩张、账号池和任意模型枚举。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 真实 Devin 账号的模型 entitlement、配额扣减与生成 receipt 仍需独立验收。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
