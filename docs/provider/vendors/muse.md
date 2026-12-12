# Muse Code 与 Muse Web

> 状态：**生成**。不要手工编辑。叙述性源数据在 `assets/contract/provider-docs-metadata.json`，Registry 事实来自 `assets/contract/provider-registry.json`；运行 `node scripts/generate-provider-docs.mjs` 重新生成。
>
> 本页是 Muse Code 与 Muse Web 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。

## 速览

| 项 | 值 |
| --- | --- |
| 状态 | Experimental |
| 覆盖 Family | Muse Code subscription；Muse Web |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

管理员可为 Share 绑定本人授权的 Meta Muse Code 订阅账号，也可单独绑定 muse.ai 网页账号。两种账号各自保存凭据和套餐观测。

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
| Muse Code subscription | Claude、Codex、Gemini | experimental | open_ai_responses | oauth | managed_account | ✓/✓/— |
| Muse Web | Claude、Codex | experimental | special | oauth | managed_account | ✓/—/✓ |

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

- Muse Code 提供 Responses、Chat Completions、Claude Messages、Gemini generateContent 和流式入口。CLI 可读取模型与配置，提交搜索和网页打开请求。
- Muse Web 提供文本对话、图片生成与编辑和视频任务。网页决定实际模型。文本流在网页完成后交付。

## 请求路径

```mermaid
flowchart LR
  A[Claude / Codex / Gemini client] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[Meta Responses 或 muse.ai 工作区]
  G --> H[唯一终态与 usage 记录]
```

## 实现架构

- 账号中心的 Muse Code 登录显示设备码。管理员在 Meta 确认后，服务端将设备令牌换成推理密钥。保存 Provider 时选定该账号，再将 Provider 绑定到 Share。
- 通过公开 Share 使用 CLI 辅助接口时，访问 `/v1/muse-code/` 下的 `GET models`、`GET config`、`POST search` 和 `POST browser_open`。Server 同时支持 `/muse-code/`。固定使用根路径的客户端需要 Router 放行对应的四个端点。
- Muse Web 在账号中心导入本人官网会话，并从网页设置读取套餐和周用量。原生部署需要在服务进程的 PATH 中提供含 Playwright 的 python3，以及 Chromium 或 Google Chrome。容器部署可运行 `docker build --target muse-web -t tokenswitch-client:muse-web .` 构建含浏览器的镜像。Muse Code 可直接使用默认镜像。
- 提交图片或视频时可传 `Idempotency-Key`。同一用户在原绑定上重试相同请求可取回原任务，即使生成已占满并发名额。使用签名 Share 访问 `GET /v1/muse/media/{id}` 查询状态，`GET /v1/muse/media/{id}/content` 下载，`DELETE /v1/muse/media/{id}` 取消。结果保留 24 小时。

## 协议原理

- 设备令牌只发送至签发端，推理和 CLI 使用签发的密钥。同一绑定的并发 401 合并换钥。请求等待上游期间 Share 换绑，恢复端返回 409。额度冷却使用上游给出的有效重置时间。
- 续接标识和媒体任务绑定用户、Share、Provider 与账号。重启后，已记录线程的任务可查询现有结果，提交状态不明的任务标记为中断。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI@8aaf875c8ddd | 设备授权、订阅换钥、Responses 和 CLI 端点。 | 多账号调度与客户端身份证明模拟。 |
| muse2api@ba547d04a54c | 会话轮换、工作区唤醒、使用量和媒体交互。 | 跨账号复用浏览器。 |

## 验收状态与边界

- 签名 Share 回环测试覆盖 Responses、Chat、Messages、Gemini、工具参数分片与换绑。受控 Chromium 页面覆盖会话轮换、文字、图像、视频和周用量。线上设备授权、带工具请求的客户端证明、真实媒体生成和实际扣额需要有效账号验收。

## 深入合同与证据

- [../share/extended-capabilities](../../share/extended-capabilities.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
