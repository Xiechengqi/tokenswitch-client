# CodeBuddy

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 CodeBuddy 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | CodeBuddy |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

CodeBuddy 是独立 ProviderType，覆盖国内与国际站。实现固定 CLI 身份、OAuth/refresh、目录、套餐、工具和严格终态，不与 WorkBuddy 混用账号或 receipt。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| CodeBuddy | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex Surface 共用 `special.codebuddy_oauth` driver。
- 目录默认档、固定模型、工具、reasoning、图片与 usage 经 Buddy runtime 转换。
- 国内/国际站点、套餐、资源包和官方用量分别建模。供应商列表和账号运维按同一账号汇总有效积分。
- 国际站个人账号首次有效绑定后默认每天 09:00 签到。后台先核实官方状态和时区，保留已保存的关闭设置和自定义时间。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[CodeBuddy CLI upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- CodeBuddy runtime 使用产品/站点/平台身份缓存指纹；出站保留 CLI preamble 和 schema 约束。

## 协议原理

- EOF 成功门槛由本仓定义，首个 `[DONE]` 不足以证明业务成功。
- usage 尾帧可省略或显式空 `choices`，但必须通过对象校验。
- 未知业务码保留 HTTP 状态，不能伪装成额度或认证失效。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| workbuddy2api-hub | CLI/站点/档位和部分 Buddy wire 对照。 | Desktop/VSCode 可切换身份不是本仓必采行为。 |
| cli2api | body/SSE 上限、非流聚合、模型档位与错误处理差分。 | 参考项目的运营轮换、进程改写和桌面式切换。 |
| codebuddy2openai | 国内 Chat 出站形状对照。 | 把转换器当成完整账号生命周期。 |
| magpie | WorkBuddy 插件参数、Schema、错误与套餐处理证据。 | Desktop 身份和新模型接受性在未回执前不启用。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- CodeBuddy 与 WorkBuddy receipt 独立；不能用一个产品的真实成功替代另一个产品。

## 深入合同与证据

- [codebuddy-oauth](../codebuddy-oauth.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
