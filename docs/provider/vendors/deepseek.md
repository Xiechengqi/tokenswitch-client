# DeepSeek

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 DeepSeek 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | API Key 可用，DeepSeek Official 已归档 |
| 覆盖 Family | DeepSeek Official（已归档）；DeepSeek API |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

新接入使用独立的 DeepSeek API Key。DeepSeek Official 网页账号反代存在封控风险，已于 2026-12-20 归档，后续不再接入。历史驱动信息只用于识别旧记录。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| DeepSeek Official（已归档） | Claude、Codex | experimental | special | oauth | managed_account | ✓/✓/✓ |
| DeepSeek API | Claude、Codex | stable | anthropic_messages、open_ai_chat | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude 接口使用 Anthropic Messages，Codex 接口使用 Chat。
- 以供应商身份区分 API Key 与历史网页账号，其他供应商提供的 DeepSeek 模型不受影响。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[api.deepseek.com]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- DeepSeek API 的密钥由供应商持有。已有 Web 账号不会自动转换为 API Key。
- 归档的网页账号从供应商列表和账号中心隐藏，停止新增配置及自动探测。保留已有绑定和用量记录。

## 协议原理

- API Key 访问 `api.deepseek.com`。请求始终使用显式绑定的供应商和凭据。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

当前文档没有记录外部实现作为该供应商的协议证据。行为以本仓 Registry、官方接口形状和离线 fixture 为准。

## 验收状态与边界

- 检查 Claude 和 Codex 均可选择 DeepSeek API。归档的 DeepSeek Official 不再安排真实账号验收。

## 深入合同与证据

- [deepseek-web](../deepseek-web.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
