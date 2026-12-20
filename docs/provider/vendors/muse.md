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
- Muse Web 提供图文对话、图片生成、图片编辑和视频任务。网页决定实际模型。流式对话按顺序交付本轮的多个助手回复。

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

- 账号中心的 Muse Code 登录显示设备码。管理员在 Meta 确认后，服务端将设备令牌换成推理密钥。设备授权失效后，已有推理密钥可继续使用。缺少订阅和签发被拒分别显示，可手动复查。周用量和短窗口分别显示采集与重置时间，过期读数标为未知。保存 Provider 时选定该账号，再将 Provider 绑定到 Share。
- 使用签名 Share 访问 `/v1/muse-code/` 或配套 Router 新版的 `/muse-code/`。支持 `GET models`、`GET config`、`POST search` 和 `POST browser_open`。配置请求支持 ETag 与 304。
- Muse Code 默认公开五个参考型号。明确配置的自定义型号标为未验证，仅接受文本输入。工具参数可展开本地 JSON Pointer，无法保真的多模态转换会在发送前被拒绝。普通 Responses 的历史末尾可放单个 `compaction_trigger`，每次触发按一次摘要推理计量。返回的加密摘要最长保留 24 小时，明文最多 128 KiB，只能在原用户、Share、Provider、账号及型号下回放。独立 compact 入口未开放。
- Muse Web 在账号中心导入本人官网会话，并从网页设置读取套餐、周用量、重置日期及额外额度。原生部署需要在服务进程的 PATH 中提供含 Playwright 的 python3，以及 Chromium 或 Google Chrome。容器部署可运行 `docker build --target muse-web -t tokenswitch-client:muse-web .` 构建含浏览器的镜像。Muse Code 可直接使用默认镜像。
- 网页对话只接收用户消息内的 PNG、JPEG 或 WebP 内联图片，最多四张，合计限制 12 MiB。重复图片只上传一次，文字保留每次引用的位置。发送前需确认页面已挂载附件，并重新检查授权和绑定。网页登录失效时请重新导入会话。
- 使用 `POST /v1/images/generations` 或 `POST /v1/images/edits` 生成和编辑图片，可传 `async: true` 获取任务 ID。视频可用 `POST /v1/videos` 或 `POST /v1/videos/generations`。每次生成一个结果，最多接受四张内联参考图，输入合计限制 12 MiB。页面不支持多图时会返回错误。指定尺寸、时长、质量或蒙版会被拒绝。 `muse-image-2.0` 和 `muse-video-2.0` 分别是 `muse-image` 和 `muse-video` 的兼容别名。别名不保证实际使用某个版本。
- 提交图片或视频时可传 `Idempotency-Key`。同一用户在原绑定上重试相同请求可取回原任务，即使生成已占满并发名额。使用签名 Share 访问 `GET /v1/muse/media/{id}` 查询状态，`GET /v1/muse/media/{id}/content` 下载，`DELETE /v1/muse/media/{id}` 取消。结果保留 24 小时。取消优先停止本地交付，`upstream_stop_confirmed` 表示网页是否确认停止。

## 协议原理

- 设备令牌只发送至签发端，推理和 CLI 使用签发的密钥。同一绑定的并发 HTTP 401 合并换钥，至多重放一次。成功 HTTP 响应内的错误保留可信用量，禁止自动重放。换绑后恢复返回 409。只有上游明确给出订阅额度重置时间才设置账号冷却。
- 续接标识和媒体任务绑定用户、Share、Provider 与账号。重启后，已记录线程且能核实本轮消息的任务可查询现有结果。提交状态不明且缺少线程的任务标为中断。结算按原请求和尝试去重。旧版任务缺少原请求时显示待核对。
- 网页任务通过 `error.code` 区分拒绝、额度耗尽、暂时繁忙、生成中和结果未知。临时故障只读原线程，在创建后 30 分钟内最多恢复三次，分别等待 5、10、20 秒，查询结果用 `retry_after` 提示剩余秒数。明确的视频额度提示仅对该账号新增视频设置 60 秒等待。视频时长无法核实时，任务返回 `metering: verification_required`。

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |
| --- | --- | --- |
| CLIProxyAPI@4bcc50d0f164 | 设备授权、订阅换钥、Responses、CLI 端点、工具参数和历史压缩。 | 多账号调度与客户端身份证明模拟。 |
| muse2api@3db24a118e61 | 会话轮换、工作区唤醒、多气泡回复、图文附件、媒体查看器及额度提示。 | 跨账号复用浏览器和长效网页登录凭据。 |

## 验收状态与边界

- 签名 Share 回环测试覆盖 Responses、Chat、Messages、Gemini、工具参数分片与换绑。受控 Chromium 页面覆盖会话轮换、文字、图像、视频和周用量。线上设备授权、带工具请求的客户端证明、真实媒体生成和实际扣额需要有效账号验收。

## 深入合同与证据

- [../share/extended-capabilities](../../share/extended-capabilities.md)
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
