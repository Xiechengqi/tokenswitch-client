# Router 联调

> 状态：**权威文档**。最后核对：2026-12-07。
>
> 协议与契约细节见 [`../architecture/router-contract.md`](../architecture/router-contract.md)；验收剧本见 [`../acceptance/router-share-acceptance.md`](../acceptance/router-share-acceptance.md)。
>
> Router 内建 Token 市场、Share 市场 与 Client 市场。旧独立市场的注册、出售与代理接口仍返回 `410 Gone`。

## 1. 联调步骤

1. 启动 Client，打开 `http://server-host:15721` 完成 setup。
2. Router URL 填 router API base，例如 `https://router.example.com`。
3. setup 会同步执行 `register → owner bind → client tunnel claim`；子域名冲突会在初始化阶段直接报错。Router 不可达时允许完成本地 setup，但健康状态会提示隧道未注册。子域名留空时 Client 会自动生成唯一名称。
4. 点击「添加服务」，选择供应商并配置账号或密钥，点击「保存并连接」创建分享。分享子域名留空时由 Client 自动生成。
5. 启动分享隧道后，Client 会认领分享子域名、申请 `http` lease 并建立 SSH reverse tunnel。
6. share descriptor 会在创建、修改、删除时自动同步，并在 client 启动或重新注册 router 后自动校准，无需人工全量同步。
7. Router 内建 Share 市场 entitlement 会通过 pending share edit 下发；Client 后台监听 edit event，也可手动调用 `POST /api/router/share-edits/pull` 拉取并回写 ack。
8. router 优先经 client tunnel、再经在线 share tunnel 调 `/_share-router/health`、`/_share-router/request-logs`、`/_share-router/share-runtime` 和 `/_share-router/model-health/batch-v2`；`batch`/单目标 `model-health` 仅保留兼容用途。
   Router 还可独立签名读取 `GET /_share-router/supplier-models` 获取安装级定价目录，支持 ETag，无需选择 Share。
9. `/_ctl/apply_share_settings` 和 `/_ctl/refresh_share_usage` 使用 router `control_secret` HMAC、timestamp、nonce 防重放。
10. Router Share URL 请求由已验签 ingress context 中的 Share 身份选择 binding。Client 只同步 Router Share/Gateway observation 所需的脱敏 request log；Router migration 21 已将可安全关联的旧 usage 最小化迁入 canonical Share log，并物理删除旧 Market 明细与 archive。

### 在终端使用分享

在 Client 的「连接 → 快速配置」选择应用和操作系统。默认「一直生效」。按每一步的路径手动新建文件或合并同名项，保留其他设置。未登录 Router 时，可粘贴自己的密钥，或复制后替换占位文字。不要把含密钥的文件提交到仓库。

| 应用 | 保存位置 | 换回原来的账号 |
| --- | --- | --- |
| Claude Code | `~/.claude/settings.json` 的 `env` | 删除新增项或恢复原值，重开 Claude Code |
| Codex | `~/.codex/config.toml` 和 `~/.codex/.env` | 删除新增配置，至少要删掉 `config.toml` 里的 `model_provider` 行，`model` 行（如有）删掉或改回原来的值，再重开 Codex |
| Gemini CLI | `~/.gemini/settings.json` 选择 API Key，`~/.gemini/.env` 保存地址、密钥和可选模型 | 删除各个 `.env` 中新增的行，重开 Gemini CLI，用 `/auth` 选回原登录方式 |

Windows 下用 `%USERPROFILE%` 代替 `~`。保存后重开工具。Gemini 只读项目或上级目录中的那份 `.env` 时，也要把这些行加到那份文件里。只在确认目录安全后选择信任。

选择「只用这一次」可直接在当前终端执行命令。Claude Code 优先采用 settings.json 中的同名设置。Codex 用 `TOKENSWITCH_ONCE_KEY` 和 `-c` 启动，无需编辑 config.toml。Gemini 如提示登录，选择「Use Gemini API Key」。

## 2. 联调验收重点

- router client 表中 0 share client 也应显示在线/健康。
- router share 表能看到 server share 的 owner、subdomain、app runtime、provider 和 quota 展示字段。
- signed Gateway/Share route 能调度 server share（真实 Gateway 输入缺失时标记 blocked）。
- Router Share URL 能经 Router 调用 server Share，request log 不重复且保留 country/IP/source。
- Router 内建 Share 市场 entitlement add/revoke 能通过 pending share edit 幂等应用到 Client 的分享。
- Router 每个 UTC 半小时只为 Share 选择一个带可执行 `modelProbe` 的已启用 App（Codex → Claude → Gemini；不可测试项顺延），Client 按服务的运行配置 去重探测；v2 重试返回相同 `observationId` 和稳定结果，不重复消耗模型请求。
- Client 与 Share 市场 侧边栏热力图只使用半小时 Provider 模型探针，不混入每 30 秒一次的 tunnel 连通性结果。

### 站内 Token 市场

1. 先升级 Router 再升级 Client，使用隔离站点和可丢弃的测试钱包。核对 v16、`tokenMarketV2`、`tokenMarketSourceV1`、`tokenMarketListingV1` 和 `tokenMarketExecutionV1`。
2. Router 站长在「管理 → 设置」发布供应商、API、策略、模型和价格。自定义来源由 Router 站长单独指定。仅分享所有者能在「Token 市场 → 挂售」提交范围、时段及额度，普通授权表只读。
3. 用专用 Key 核对 `/v1/models` 与授权范围。确认在允许时段内完成受控的付费请求，超出时段或撤销后不再获取新许可。核对用量、订单与钱包凭证，勿在日志中记录凭据。

回环联调命令和恢复场景见[站内 Token 市场联调](../share/access-policy.md#站内-token-市场联调)。

## 3. 相关 API

| 路径 | 说明 |
| --- | --- |
| `POST /api/router/register` | installation 注册 |
| `POST /api/router/heartbeat` | 心跳 |
| `GET /api/router/status` | Router 连接状态 |
| `GET /api/router/diagnostics` | 诊断快照 |
| `GET /api/router/tunnels` | 隧道列表 |
| `POST /api/router/client-tunnel/claim` | 申领客户端隧道子域 |
| `POST /api/router/client-tunnel/lease` | 启动对外连接，恢复已开启的分享 |
| `POST /api/router/client-tunnel/reconnect` | 平滑重新连接，保留现有分享连接 |
| `POST /api/router/client-tunnel/stop` | 仅限直连的管理员脚本，停止网页地址和所有分享的连接 |
| `POST /api/router/share-edits/pull` | 手动拉取 pending share edit |
| `POST /api/shares/:id/tunnel/start` | 启动 Share 隧道 |
| `POST /api/shares/:id/tunnel/stop` | 停止 Share 隧道 |
| `POST /api/shares/tunnels/restore` | 恢复全部 Share 隧道 |

完整接口以 `src/api/mod.rs` 的 `app_router()` 定义为准。

### 对外连接

网页地址和所有分享都依赖对外连接。临时断线时，在「设置 → 连接 → 归属和地址」点「重新连接」即可。新连接就绪后才会断开旧连接。若重试失败，卡片内外都会显示最近一次失败的原因。若页面提示需要恢复身份，请核实身份和域名后点「重新检查」。

未登录时，`/web-api/auth/methods`、`/web-api/context`、`/api/setup/status` 和初始化响应的归属邮箱字段为空。仅在直连且 Router 签名查询确认未激活时，`/web-api/context` 才提供 `auth.maskedOwnerEmail`。公开地址和分享地址不提供该提示。激活前填错邮箱可在主机上执行 `tokenswitch-client owner-email` 核对，按[部署说明](deployment.md#激活前改正归属邮箱)停机改正。更正命令会再次查询旧身份，子域名被占时改用新子域名。旧登记仍由 Router 保存。

已初始化的本机页面会显示可打开、可复制的 Client 地址。打开这个地址，用 TokenSwitch 账号登录。连接停止时，请在 Client 所在机器上以服务账号运行 `tokenswitch-client resume`。进程正在运行时会自动处理，无需重启。进程未运行时会在下次启动时处理。网页地址和原先开启的分享一起恢复，暂停项、名单和额度不变。需要关闭整台 Client 时，用「设置 → 通用 → 关闭 Client」。

使用 API Token 的管理员脚本可直连停止接口。挂售时须先下架，出租或结算期间不能停止。经 Router 验签的公开地址调用停止接口或通过 `update_client_tunnel` 写入 `stopped` 会收到 HTTP 409 和 `client_tunnel_stop_needs_local`。停止后调用重新连接会收到 HTTP 409 和 `client_tunnel_stopped`。租客不能操作对外连接。

手动停止写入 `server.json`，重启、升级、新建或修改分享均不会恢复连接。本机恢复、换机恢复和命令行导入都保留目标机器原来的启停选择。新机器默认尝试连接。恢复请求不随备份迁移。

## 4. 排障

- 旧版换过 Router 后，若网页报 502 且所有分享离线，升级并启动 Client。申请或续订连接时，只有已登记的 Router 明确返回 HTTP 400、提示 `routerId does not match this Router`，且指定的主机名与 `url` 或 `apiBase` 的主机名核对一致、与当前域名不同时，Client 才会修正域名、地区和界面设置。每次启动最多修复一次。日志出现 `restored the registered Router domain` 后，网页和已开启的分享会自动重新申请连接。核对本机页面、邀请和连接弹窗的地址。
- API 地址和公开域名可以不同。仅地址不同、Router 不通或返回其他错误时均不会改域名。若日志提示 `unlist Client before changing installation identity or transport`，须先在 Router 处理租约和结算并下架，再让 Client 重试。无法下架时联系 Router 管理员核对原登记，不要清空身份或重新初始化。
- Router 不可达：setup 仍可完成，健康状态会提示隧道未注册；检查 `GET /api/router/status` 与 `GET /api/router/diagnostics`。
- 子域名冲突：初始化阶段直接报错，改用留空让 server 自动生成。
- ingress 验签失败：Server 返回空正文 `401`，并通过 `x-tokenswitch-internal-ingress-*` 头向 Router 提供原因码与时间诊断。**这些内部响应头必须由 Router 剥离，不得传给公网调用方**；普通业务 `401` 不附该诊断头。
- 时钟偏移：ingress 新鲜度窗口非对称——最多接受 30 秒前签发、最多接受未来 5 秒签发。
- 远程环境调试见 [`remote-debugging.md`](remote-debugging.md)。
