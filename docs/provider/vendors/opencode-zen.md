# OpenCode Zen

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 OpenCode Zen 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / free lane |
| 覆盖 Family | OpenCode Zen |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

OpenCode Zen 是免 Key 免费车道。Server 不使用 OpenCode Go、付费 API Key、账号池或出口轮换，而是固定 `https://opencode.ai` 与 `Bearer public`，按目录选择三条推理路径。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| OpenCode Zen | Claude、Codex | experimental | special | none | static_secret | ✓/✓/— |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude/Codex Surface 共用 `special.opencode_zen`；Gemini 不开放。
- 按目录选择 Messages、Chat 或 Responses 路径，未知协议和未审路径不可选。
- 维护 session 铸造、目录缓存、免费/付费/未知价格分类和严格终态。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[OpenCode Zen inference]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- Zen 运行时使用独立子进程和有界 stdio 协议；官方 Bun runtime 固定版本、固定 SHA-256、原子安装。

## 协议原理

- Session 是可解码时间戳前缀加随机尾部，六天重铸；下游不能直接指定上游 session。
- free-lane 429 按结构化错误分类，不把所有 429 都解释成套餐耗尽。
- 成功目录原子写盘；过期、未来时间或超限快照无效。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| zen-gate | 免费目录、Bearer public、session 前缀、`/inference/v1` 路径和协议收尾。 | 付费 API Key、OpenCode Go 凭证、账号池和旧 `/zen/v1` 指纹。 |
| opencode | 1.19.5 CLI 系统提示兼容文本和身份证据。 | 运行时下载 latest、复制完整 CLI 或执行未审工具。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 真实免费 lane 的模型可用性、地区限制和免费额度仍以 live receipt 为准。

## 深入合同与证据

- [opencode-zen](../opencode-zen.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
