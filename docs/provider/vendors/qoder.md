# Qoder

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Qoder 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / fixture_verified |
| 覆盖 Family | Qoder OAuth |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Qoder COSY 覆盖 Global OAuth、Global PAT 与 CN OAuth 三条 credential rail。实现重点是站点模型、COSY 签名、动态目录、工具续轮和严格错误分类。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Qoder OAuth | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex 请求经 canonical Chat 投影到 COSY。
- Global OAuth、Global PAT、CN OAuth 分别建会话和刷新，不互相借用。
- 动态目录按站点、路由、effort/context 与账号代际隔离。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Qoder COSY gateway]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Qoder runtime 管理 session、签名时钟/UUID nonce、目录 revision、quota bucket 和 response alias 发布。

## 协议原理

- COSY 错误码只在已审计分类内使用；未知 code 不回显为本地协议事实。
- `[DONE]` 只是候选终态，必须结合业务内容、EOF 和唯一终态判断。
- 工具调用 ID/名称是不透明身份；别名冲突、非法 index 或重复 choice 会失败关闭。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| qoder2api-hub | 目录 scene、终态投影、站点/路由快照和图片/工具差异。 | 参考 mock 方言、无独立厂商录制的 SOLO 字节或未证明权限。 |
| TokenRouter | Qoder 网关、认证/刷新、嵌套错误分类和用量别名交叉核对。 | 其他 Provider、调度、计费、UI 与 CN PAT 扩张。 |
| cli2api | 禁用额度包和 quota 测试对照。 | 自动签到、账号轮换和运营行为。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Global OAuth、Global PAT、CN OAuth 三条 rail 的真实 receipt 分别缺失，不能互相替代。

## 深入合同与证据

- [qoder-cosy](../qoder-cosy.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
