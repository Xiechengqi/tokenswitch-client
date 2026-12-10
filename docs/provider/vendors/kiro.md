# Kiro

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Kiro 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | Kiro OAuth |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Kiro OAuth 把 Claude/Codex 请求桥到 CodeWhisperer/EventStream 生态。实现重点是 region/profile、模型目录、ToolSearch、Prompt Cache 计量和图片处理预算。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Kiro OAuth | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex Surface 共用 `special.kiro` driver，forward/discovery/connectivity supported，test 不走通用探针。
- 支持工具、图片、结构化输出、停止序列、EventStream 解码和用量尾帧。
- Prompt Cache 有本地 SQLite 计量合同，图片处理有字节、动画保真和 blocking 预算。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Kiro / CodeWhisperer EventStream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Kiro runtime 维护 endpoint、client features、history、wire frame/decoder、tool bridge 和 prompt-cache resident state。

## 协议原理

- 权威 `metadataEvent.tokenUsage` 优先；缺失时才使用带来源标记的 prompt cache 估算。
- ToolSearch 引用必须保序并在第二轮可被模型选用；不能把引用降级为无结构文本后宣称工具成功。
- 共享/远端缓存当前不启用；Redis、session affinity 和命中驱动路由未迁入。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| kiro.rs | 上游 tokenUsage、模型上限、图片缩放和跨请求图片缓存对照。 | 本地缓存估价、账号调度、Redis/remote hit 和命中驱动路由。 |
| cli2api | Kiro 路径移除本地缓存估价的决策对照。 | 把缺失 usage 伪装成权威 zero。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- ToolSearch、真实账号额度、Amazon Q 差异和图片 cache 命中率仍需真实回执。

## 深入合同与证据

- [kiro-prompt-cache](../kiro-prompt-cache.md)
- [kiro-images](../kiro-images.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
