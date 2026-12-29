# OpenRouter

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 OpenRouter 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Stable |
| 覆盖 Family | OpenRouter |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

新建 OpenRouter 服务时，Claude 和 Codex 默认使用客户端选择的模型。已保存的服务沿用原设置。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| OpenRouter | Claude、Codex | stable | anthropic_messages、open_ai_responses | api_key、bearer、custom_header | static_secret | ✓/✓/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Claude 使用 Messages，Codex 使用 Responses。两个接口共用一个 API Key。
- 默认检测模型分别为 `anthropic/claude-haiku-4.5` 和 `openai/gpt-5.6-luna`。连接命令不会指定这两个自动检测模型。
- 切回固定模式后，Codex 预填 `openai/gpt-5.4`。编辑或复制已有服务会保留原来的固定模型。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[OpenRouter upstream]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- 先用请求中的模型名检查名单，再按设置选定模型。转发和健康检测都在 `src/proxy/provider_ops.rs` 中补全最后发送的模型名。
- `src/proxy/openrouter_model_map.rs` 为 Claude、GPT 和 o 系列、Gemini 分别补上 `anthropic/`、`openai/`、`google/`。
- Claude 名称去掉末尾的 `[1m]` 和八位日期，版本号使用小数点。例如 `claude-haiku-4-5-20251001` 会变成 `anthropic/claude-haiku-4.5`。

## 协议原理

- 已含斜杠的名称和无法识别的名称保持原样。保留 `:free`、`:nitro` 等后缀，不改换型号或版本。
- 只改发送的请求，不改保存的设置。请求记录分别显示原始名称和实际发送的名称。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| OmniRoute | OpenRouter registry/default Chat 差异对照。 | 默认 Chat 配置不能代表本仓 Messages/Responses Profile。 |

## 验收状态与边界

- 检查普通请求、流式请求和健康检测。旧服务中固定的 `gpt-5.4` 应发为 `openai/gpt-5.4`。
- 公开目录只用于核对名称。推理接口和真实密钥尚未验证。

## 深入合同与证据

- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
