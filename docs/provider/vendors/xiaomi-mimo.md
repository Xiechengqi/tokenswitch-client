# Xiaomi MiMo

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Xiaomi MiMo 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | Xiaomi MiMo (China)；Xiaomi MiMo (Singapore) |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Xiaomi MiMo Token Plan 覆盖中国与新加坡。 该供应商属于 typed API Key Coding Plan：Provider 持有套餐 key，Claude/Codex 两个 Surface 使用 manifest 固定 origin、route、catalog 和 quota provenance。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Xiaomi MiMo (China) | Claude、Codex | experimental | anthropic_messages、open_ai_responses | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |
| Xiaomi MiMo (Singapore) | Claude、Codex | experimental | anthropic_messages、open_ai_responses | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex 两个 Surface 都由 Registry 中的 typed codingPlan Profile 描述。
- origin、route、catalog、quota、stream terminal 和 error policy 由 `coding-plan-registry-manifest.json` 固定。
- 不提供账号绑定、跨账号 fallback 或 console Cookie 额度抓取。
- Claude 使用 Anthropic Messages；Codex 使用 Responses；当前 quota provenance 为显式 unavailable。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Xiaomi MiMo token-plan endpoints]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- `src/domain/providers/coding_plan.rs` 把 manifest 编译成 runtime contract；漂移审计会拒绝未 review 的 Family、route、quota 或 maturity 变化。

## 协议原理

- 固定 HTTPS origin 与 route 是合同的一部分，不能跟随重定向或模型名猜测。
- quota unavailable 是显式状态，不用 endpoint、Cookie 或余额猜测补齐。
- tools capability 没有显式模型证据时保持不外推。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OmniRoute / 9router | origin、route、catalog、quota provenance、terminal 与 error policy 的只读 evidence baseline。 | 账号池、跨 rail fallback、console Cookie  scraping、无证据 tools 外推和 live_without_receipt。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 静态套餐的真实登录、订阅、inference、tool 和 quota receipt 均保持 live_pending。

## 深入合同与证据

- [api-key-coding-plans](../api-key-coding-plans.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
