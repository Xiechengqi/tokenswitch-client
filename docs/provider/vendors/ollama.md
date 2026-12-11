# Ollama Cloud

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Ollama Cloud 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable contract |
| 覆盖 Family | Ollama API Key；Ollama Subscription |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

Ollama Cloud 支持 API key 和浏览器设备授权。Claude Messages、Codex Responses 和 Chat 通过 Cloud Chat 推理。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Ollama API Key | Claude、Codex | stable | open_ai_chat | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |
| Ollama Subscription | Claude、Codex | experimental | open_ai_chat | ollama_signature | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- API Key 使用 Bearer。实验性 Ollama Subscription 使用管理员在浏览器绑定的设备密钥。
- Claude 和 Codex 经 Chat 传递工具调用、续轮结果和可重放思考文本。
- 用量卡片显示七天活动、套餐内余额或旧套餐窗口、重置时间和购买余额。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Ollama Cloud Chat API]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- Rust Provider Registry 以 Family、Profile、Driver 三层声明身份、App Surface、上游协议、认证方式与能力；转发热路径不读取外部参考项目。
- `src/domain/providers/runtime.rs` 把已保存 Provider 解析成不可变 runtime plan，`src/proxy/forwarder.rs` 在请求开始时捕获 Provider、账号、凭据和 revision 的 BindingSnapshot。
- Server 在 S2 加密凭据槽保存设备私钥。管理员创建 Ollama Subscription 后，在卡片开始授权，打开官网完成绑定，再点确认。撤销会向官网注销设备。仍以 S1 文件存储 Provider 的安装需要先停服，运行 config migrate-provider-store 预检，再加 --apply 执行迁移。已切换到 SQLite 的空 Provider 库可直接创建。
- 管理端并发读取 POST /api/me、GET /api/usage?range=7d&group_by=model 和 GET /api/balance。每部分独立处理 Retry-After 和过期数据。
- Share 使用 Router 已有的额度字段传递套餐内已用金额、上限和重置时间，旧套餐传递会话与周窗口。购买余额可在 Server 卡片和用量接口查看。

## 协议原理

- Chat finish_reason 是终态必要条件之一，不能因为出现 `[DONE]` 就忽略缺失 finish。
- quota partial、redirect、body limit 和认证清理独立处理。
- 官方 daemon Responses 路由不自动成为本仓上游协议。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| ollama | 官方源码 41f5fe100 的设备绑定、Ed25519 签名、注销和现行 Cloud 余额及用量协议。 | 本地 daemon NDJSON 或无需认证的假设。 |
| 9router | Ollama NDJSON 转换差异对照。 | 把本地 NDJSON 转换器当作 Cloud Chat 合同。 |
| OmniRoute / 9router | coding-plan baseline 中的 Cloud quota endpoint 证据。 | 非官方余额推断和 console cookie scraping。 |

## 验收状态与边界

- 离线 fixture 只证明本仓实现的本地合同；真实账号、区域、模型 entitlement、价格和延迟必须各自由 live receipt 关闭，不能由参考项目或 mock 提升为真实通过。
- 请求始终使用 Share 明确绑定的 Provider 与账号；不会因 quota、并发、cooldown 或上游错误切换到其他账号或供应商。
- 真实账号的浏览器绑定、模型权益与 Cloud 原生 Messages/Responses 仍待联调。可用相同的 OLLAMA_API_KEY 和 OLLAMA_LIVE_MODEL 运行忽略的 ollama_hosted_native_live 对照。

## 深入合同与证据

- [api-key-coding-plans](../api-key-coding-plans.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
