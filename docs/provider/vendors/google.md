# Google Gemini

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Google Gemini 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable API Key；OAuth 隐藏/退役边界 |
| 覆盖 Family | Google OAuth；Google Gemini API Key |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Gemini API Key 是当前主线 Gemini Surface。Google OAuth/Gemini CLI 保留隐藏或 legacy reader 边界；Custom Provider 也可以按绑定桥接 Gemini Native、Messages、Chat 或 Responses。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Google OAuth | Claude、Gemini | stable | gemini_native | oauth | managed_account | ✓/✓/✓ |
| Google Gemini API Key | Gemini | stable | gemini_native | api_key、query | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- 暴露 `POST /v1beta/*` 与 `GET /v1beta/models`，覆盖 generate、streamGenerateContent、countTokens 和嵌入动作交集。
- Gemini API Key 使用原生 Gemini 协议；Custom 可按绑定选择 Gemini Native 或跨协议桥。
- 目录分页有页数与字节预算，坏行、重复 token、错误信封和半份目录失败关闭。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Gemini client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Google Gemini API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- 协议适配、SSE/JSON 转换、严格终态、取消所有权、usage 记录和有限恢复都在 `src/proxy/` 内完成；首个 401 只允许同账号刷新后有界重放。
- `http.gemini_native` driver 使用 API key/query；隐藏 OAuth profile 使用 `oauth.gemini_code_assist`，legacy Gemini CLI 只读。

## 协议原理

- List/Get 公开模型声明方法与 driver 实际动作的交集，避免把嵌入模型展示成可生成模型。
- 检查点/续段只按通道真实语义传递；不把两段输出合并成无来源的单一 usage。
- Gemini RPC/status、grounding、response identity 与候选分段都在本地严格验证。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OpenCode | Gemini checkpoint/续段行为的只读对照。 | 自动重发、任意 checkpoint 语义或把检查点当成账号状态。 |
| OmniRoute | 分页模型目录、逐模型方法解析和 embedding/生成动作交集。 | 其 OAuth fixture 或账号-device header 不直接成为本仓 wire。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- Gemini CLI OAuth 新建能力已退役；旧记录读取不代表当前可用反代。

## 深入合同与证据

- [gemini-cli](../gemini-cli.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
