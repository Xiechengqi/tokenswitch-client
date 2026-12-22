# WorkBuddy

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 WorkBuddy 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | WorkBuddy |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

WorkBuddy 覆盖国内和国际站 OAuth、目录、推理、套餐、资源包及个人账号签到。中国站个人账号另有成长与奖励活动。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| WorkBuddy | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex 请求经 Buddy runtime 转换，保留目录默认档、工具和 reasoning。
- 原生双站 OAuth、旋转刷新、企业身份和目录 origin 分开建模。
- 中国站个人账号首次有效绑定后默认每天北京时间 09:00 签到。国际站个人账号默认关闭，须核实活动时区才能开启。
- 中国站个人账号有效绑定后默认开启日历同步、昨日补签和 7、14、28 天自动兑换。后台按官方资格及保留卡数执行，已保存的活动策略优先。
- “成长任务”和“猫猫旅行”共用“自动领取一只 Buddy”开关，默认关闭。开启后按需接取 single 新手任务，官方确认任务完成且本人已同意协议后自动领取。本人可在账号运维查看并确认协议，后台不会自动签署。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[WorkBuddy CLI upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- WorkBuddy 在 CodeBuddy 共享协议原语上叠加独立产品身份、站点目录和套餐/资源包模型。

## 协议原理

- 目录 origin 与 OAuth origin 不混用；企业身份校验必须走正确站点。
- 签到与活动由账号控制面管理，推理请求不会触发。官方用量、分享额度和推理冷却独立计算。
- 完整分页失败不能覆盖汇总用量；积分失效与周期重置分开。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| cli2api | WorkBuddy 聚合器、usage、档位和错误形状。 |  Choices 省略之外的新 wire 外推。 |
| workbuddy-switch | 按站点扫描官方用量与每日签到证据。 | 自动签到之外的国际区策略冲突和运营轮换。 |
| workbuddy-cliproxy | WorkBuddy CLI proxy 对照。 | 未经证实的 Desktop/新身份。 |
| magpie | 产品图标、插件参数、Schema、错误和套餐处理证据。 | CodeBuddy 与 WorkBuddy receipt 混用。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 真实双站登录、旋转刷新、目录、四入口 stream/nonstream、429、取消和撤销回执仍为 live_pending。

## 深入合同与证据

- [workbuddy-oauth](../workbuddy-oauth.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
