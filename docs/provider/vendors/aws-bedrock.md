# AWS Bedrock

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 AWS Bedrock 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental / planned contract |
| 覆盖 Family | AWS Bedrock AK/SK；AWS Bedrock API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

AWS Bedrock 覆盖 AK/SK SigV4 与 bearer 两条凭据 rail，二者都进入 Converse。实现重点是 SigV4、EventStream CRC、messageStop、metadata 和 Claude Messages 转换。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| AWS Bedrock AK/SK | Claude | experimental | bedrock | aws_sig_v4 | aws | ✓/✓/✓ |
| AWS Bedrock API Key | Claude | experimental | bedrock | bearer | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude Surface 可使用 AK/SK SigV4 或 bearer。
- 流式响应校验 CRC、messageStop 和尾部 metadata。
- guardrail、stop_sequence、签名 thinking 与工具碎片按合同处理。

## 请求路径

```mermaid
flowchart LR
  A[Claude client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[AWS Bedrock Converse]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- `src/proxy/bedrock.rs` 与 adapter 测试固定 Converse/EventStream/TokenUsage 形状；两种凭据 rail 独立解析。

## 协议原理

- Converse 的 messageStop 是业务终态核心，不以 TCP EOF 或空 chunk 替代。
- SigV4 签名材料与 bearer 不互相 fallback。
- 官方文档摘要和 OmniRoute executor 只是形状证据，真实模型 entitlement 另验。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OmniRoute | Bedrock executor/config/SigV4 形状证据。 | 其账号、region 选择和重试策略不直接迁入。 |
| AWS 官方 Converse/EventStream/TokenUsage 文档 | 消息、流、CRC 与 usage 的权威形状。 | 未在文档或 fixture 中出现的模型能力。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Bedrock 双凭据、公开目录、工具和错误映射仍需真实 AWS receipt。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
