# tokenswitch-client 部署说明

`tokenswitch-client` 目标是单 binary + config dir 长期运行。

## GitHub Release 通道

Release CI 使用共享的 AMD64/ARM64 musl 构建流程，并为每个 binary 同时发布 `.sha256`：

- `main` 每次 push 触发 `Publish latest server release`，只更新可变的 `latest` tag/Release。并发发布会串行化，发布前再次确认 Commit 仍是 `main` HEAD，避免旧任务把 `latest` 倒退。
- `Publish immutable server commit release` 只可手动触发，输入 `main` 历史中的 7-40 位 Commit ID。工作流解析完整 SHA，以前 7 位作为 tag、Release 名称与下载版本；已有 tag/Release、7 位前缀冲突或资产不完整都会失败，绝不覆盖已有 Commit Release，也不会修改 `latest`。

Router 可以继续用默认 `latest` 安装，也可以在 Settings 中选择已手动发布的 7 位 Commit Release。Commit Release 是新安装时的兼容性 pin，不改变本 Server 管理端的一键自升级策略；自升级仍从 GitHub `latest` 获取目标版本。

## 本地验证

静态受限场景（不编译、不部署、不启动服务）：

```bash
scripts/static-checks.sh
```

完整本地验证：

```bash
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
node scripts/audit/audit-proxy-bridge-contract.mjs --check
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
scripts/audit/validate-local.sh
scripts/smoke/smoke-local.sh
MODE=binary scripts/smoke/deployment-smoke.sh
RUN_TESTS=1 RUN_REAL=0 RUN_DEPLOYMENT_TESTS=1 scripts/release-readiness.sh
```

`RUN_TESTS=0` 仅用于负向审计：脚本会记录 `local-contracts-unverified`，输出 `decision=blocked` 并以状态码 `1` 退出；不得将其作为本地合同或发布验收通过证据。

`validate-local.sh` 固定执行：

```bash
export RUST_MIN_STACK="${RUST_MIN_STACK:-67108864}"
cargo fmt --check
cargo check
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
node scripts/audit/audit-proxy-bridge-contract.mjs --check
cargo test
```

## CLI 运维命令

`tokenswitch-client` 无子命令时默认启动 HTTP server；也可以显式使用 `serve`：

```bash
tokenswitch-client serve --host 0.0.0.0 --port 15721
```

部署前或排障时优先使用只读命令：

```bash
tokenswitch-client config path
tokenswitch-client config print
tokenswitch-client config validate
tokenswitch-client doctor
```

`config print` 只输出脱敏摘要。`config validate` 和 `doctor` 不启动 HTTP server、router 注册、SSH tunnel 或后台监听器。需要同时检查端口可绑定时使用：

```bash
tokenswitch-client doctor --check-port
```

## 远程关闭和恢复对外连接

Router 首页 Client 卡片的「运维」菜单提供「重启」和「关闭」：

- **重启**：权限与「升级」相同（未出租时为 Client 所有者，出租期间为租户）。Client 按当前部署方式（systemd / OpenRC / 容器 / 独立进程）重启自身；已下载未生效的升级会随本次重启生效。
- **关闭**：只有已验证的 Client 所有者和 Router 所有者可用，出租中的 Client 任何人都不能关闭（Client 端以 `workspace_leased` 拒绝）。Client 处理完进行中的请求后退出，并保持停止：systemd 单元会 `disable`，OpenRC 服务移出 default runlevel。

关闭时 Client 在数据目录写入 `shutdown-latch.json`，记录发起人角色、原因和启动方式。只要该文件存在，再次启动的进程就会在监听端口之前退出。

若本机页面显示「对外连接已停止」，请以数据目录所属的服务账号在这台机器上运行第一条命令。只停了对外连接时，运行中的 Client 会在几秒内开始恢复，无需重启。若进程未运行，请按平时的方式启动，启动时会处理请求。通过本机页面查看地址和连接状态，页面会自动更新。

```bash
tokenswitch-client resume              # 恢复对外连接，如有关闭标记也清除并按原方式启动
tokenswitch-client resume --no-start   # 登记恢复请求并清除关闭标记，不启动进程
tokenswitch-client --config-dir /path/to/data resume
```

未指定 `--config-dir` 时，`resume` 依次查找默认数据目录、`/var/lib/tokenswitch-client` 和 `/data/tokenswitch-client`。多实例主机请明确指定目标目录。若整台 Client 曾关闭，默认会重新启用并重启 systemd 或 OpenRC 服务。容器可能需要手动执行 `docker start`。没有关闭标记且对外连接未停止时，命令不改动任何数据。

## CLI 初始化

Router 引导安装仅需要 Router URL 和 Owner 邮箱。请确认 Router 可信且邮箱正确。控制台会按账号的所有权和租约授权。安装不会验证你能否接收该邮箱的邮件。切勿复制他人的邮箱。

服务首次启动前，以服务账号使用实际数据目录执行以下命令。省略密码与显式 `--no-password` 等效。Client 没有本机密码。启动后可在本机页面查看并打开 Client 地址，刷新后地址仍会显示。

```bash
tokenswitch-client init --router-url "$TOKENSWITCH_ROUTER_URL" \
  --owner-email "$TOKENSWITCH_OWNER_EMAIL" --no-password
```

安装脚本、CLI 及 Web 引导均不允许设密。两个 `scripts/bootstrap/server-init-*.sh` 脚本使用 `TOKENSWITCH_OWNER_EMAIL` 和 `TOKENSWITCH_ROUTER_URL`，拒绝旧变量 `TOKENSWITCH_ADMIN_PASSWORD`。HTTP 初始化只应通过受保护的管理通道执行。先升级 Router，再安装配套 Client。

网页安装时，提交按钮上方会显示收验证码的邮箱。请核对拼写，填成别人的邮箱可能让对方先激活这台 Client。激活前，本机页面只显示遮挡后的地址。安装通知已经发出时无法撤回。

普通 `init` 重跑时会核对邮箱、Router 地址和显式指定的子域名。相同则成功退出，省略子域名沿用已有值。不同则显示当前设置并以非零状态退出，不覆盖安装。`--force` 不用于改邮箱。`--install-summary` 仍供安装脚本读取，重复安装时仍会报错。

### 激活前改正归属邮箱

用数据目录所属的服务账号在这台机器上操作。先查完整邮箱、公开地址和激活状态，查询期间可以保持服务运行。

```bash
tokenswitch-client owner-email
```

未指定目录时会检查默认目录、`/var/lib/tokenswitch-client` 和 `/data/tokenswitch-client`。找到多个安装或使用自定义目录时，在子命令前加 `--config-dir /path/to/data`。

若显示 `Activated: no` 且邮箱填错，按查询结果逐行停机、更正、启动，把 `YOUR_EMAIL` 换成自己的邮箱。命令只显示操作步骤，不会替你启停服务。只停止对外连接仍会占用数据目录。

- systemd 用 `systemctl stop tokenswitch-client.service` 停机，改完用 `systemctl start tokenswitch-client.service` 启动。
- OpenRC 用 `rc-service tokenswitch-client stop` 停机，改完用 `rc-service tokenswitch-client start` 启动。
- nohup 或未识别出唯一服务管理器时，按原部署方式停机和启动。停机后执行更正命令，例如

```bash
tokenswitch-client owner-email --set seller@example.test
```

命令沿用原 Router，重新登记安装身份。原子域名被占用时会自动换一个。按原方式启动服务，打开命令输出的 **Client URL**，用正确邮箱登录激活。如果之前手动停止过对外连接，再执行 `tokenswitch-client resume`。旧身份不会重新连接，Client 也不会重试旧安装通知。

- 已激活、已挂售、出租中、有服务、账号、分享或用量数据时不能用这条命令。请登录后在「设置 → 分享 → Client」换绑，并验证新邮箱。若陌生人已激活，先保持服务停止，联系 Router 管理员处理。
- 无法确认激活状态时会拒绝修改。先检查网络、Router 和安装登记，再重新查询。不要删除数据目录。
- 登记和地址申领成功后，命令会在数据目录备份原始 `server.json` 到 `server.before-owner-<UUID>.json`，再原子替换配置。备份含旧身份密钥，须保密。失败时保留原配置。若文件系统故障导致自动回退失败，保持停机，按命令提示从备份恢复原文件并检查归属和权限。恢复旧身份也会恢复旧邮箱和通知状态，重新启动前请先核实归属。

### 登录与恢复

- 打开 Client URL 会跳到 Router 登录页，用 TokenSwitch 账号的邮箱验证码或 Router 密码登录。首次登录同时完成认领，需要 10 分钟内的新登录，旧会话不能认领。只认领自己控制或信任的主机。陌生安装可点「不是我安装的？」拒绝并关闭隧道。
- Client 没有本机密码，也不在自身页面接收邮箱验证码。安装邮件不包含密码或 API Key。改密和找回密码都在 Router 账号页完成。
- Router 不可用时无法登录 Client Web，请先恢复连接。本地 API Token 仍可用于脚本。

升级时旧版本设置的本机密码会被忽略，下次保存配置时清除。已初始化节点的 `passwordHash` 固定写为 `!`，旧版回滚不会因此显示首次设密框，也无法用此标记登录。请勿手工清除字段。

## systemd

参考 `deploy/tokenswitch-client.service`。生产环境建议显式设置：

- `--host 0.0.0.0`
- `--port 15721`
- `--config-dir /var/lib/tokenswitch-client`
- `--web-dist-dir /opt/tokenswitch-client/web-dist`

常用命令：

```bash
sudo install -m 0755 target/release/tokenswitch-client /usr/local/bin/tokenswitch-client
sudo install -m 0644 deploy/tokenswitch-client.service /etc/systemd/system/tokenswitch-client.service
sudo systemctl daemon-reload
sudo systemctl enable --now tokenswitch-client
sudo journalctl -u tokenswitch-client -f
```

升级和回滚：

1. 停止服务：`sudo systemctl stop tokenswitch-client`
2. 备份旧 binary：`sudo cp /usr/local/bin/tokenswitch-client /usr/local/bin/tokenswitch-client.bak`
3. 安装新 binary 并启动：`sudo install -m 0755 target/release/tokenswitch-client /usr/local/bin/tokenswitch-client && sudo systemctl start tokenswitch-client`
4. 如需回滚：`sudo cp /usr/local/bin/tokenswitch-client.bak /usr/local/bin/tokenswitch-client && sudo systemctl restart tokenswitch-client`

Web 管理端的一键升级使用同文件系统 staging 和持久 rollback：

- staging：`/usr/local/bin/.tokenswitch-client.new`
- rollback：`/usr/local/bin/tokenswitch-client.bak`
- 任务状态：`<config-dir>/upgrade-state.json`
- 自动跳过的版本：`<config-dir>/upgrade-skip.json`

自动升级先下载，连续 10 秒没有请求时重启，最多等 6 小时。关闭自动升级会保留已下载的版本。重新打开后继续按原期限等待。主动回滚或启动失败并成功恢复后，自动升级会跳过退回的版本。仍可手动安装。

release binary 和 checksum 下载请求使用目标 commit 作为 cache key。下载后必须通过 release `.sha256`、`--help`、staged binary `version --json` commit 校验和 `doctor --startup-contracts-only` 只读启动契约预检，全部成功后才允许停止当前服务，避免 mutable `latest` CDN 返回上一版资产或带有不完整 Provider/Web Session registry 的 binary 进入替换阶段。该模式读取内嵌注册表及配置、供应商、账号、分享和隧道，重建内存索引。已提交的 SQLite 库只核对读取契约和核心数据，跳过用量计数和全检。旧文件存储只检查用量清单。预检不检查目录可写性、不绑定端口、不写回状态。预检在替换前运行，此时 SQLite 仍是旧 binary 的 schema，因此接受目标 binary 能迁移的全部旧版本（迁移仍只在新进程启动时执行），只拒绝高于目标 binary 的 schema。失败时升级日志会写出未通过的检查项及原因。

在 cgroup v2 有限内存环境中，staged binary 预检前还要求 memory limit 至少 96 MiB、working-set headroom 至少 32 MiB；不满足时以 `resource_preflight_failed` 在旧进程仍运行时拒绝升级。Client 在核算前 best-effort 释放已经完成 `fsync` 与 checksum 的 staged binary 文件页，并按 `memory.current - memory.stat:inactive_file` 计算 working set，避免把可回收的下载/checksum 页缓存误报为 `0 MiB` 余量；失败诊断同时列出 limit、current 与 inactive_file。历史 `memory.events` 中存在 `oom_kill` 只产生 warning。systemd 部署通过独立 transient helper 原子替换 binary，重启后检查 `/version` 的 commit；`activating` 视为启动中，只有明确的 `failed`/`inactive`/`dead` 或 replacement 子进程已退出才提前失败，其他情况等待健康检查 deadline。检查失败会恢复 rollback。standalone 模式只终止当前 PID，不使用进程名全局 kill。容器内默认禁用一键升级，必须发布并部署新 image。

升级助手由升级前运行的程序启动，首次升级仍沿用旧助手的时限。新版助手核对 `startup-state.json` 的进程身份、阶段和工作量。总预算 14 分钟，其中为回滚预留 5 分钟。新旧进程在持续推进时均可等待超过 180 秒，停滞 45 秒判失败，无有效进度文件时最多等待 180 秒。看到「旧版本仍在启动」时，先观察进度、`/version` 与 `/ready`，避免重复拉起进程。详见[启动恢复与历史用量](../architecture/startup-recovery.md)。

普通重启与升级替换分开执行：systemd 部署通过延迟 transient unit 调用 `systemctl restart --no-block`；standalone/nohup 部署启动独立 helper，终止当前 PID 后从 `/proc/self/exe` 对应的实际 binary 路径恢复原启动参数。替代进程将 stdout/stderr 写入 `<config-dir>/log/server.log`，不依赖 `/usr/local/bin` 或 `/var/log` 权限；helper 自身输出写入 `<config-dir>/log/restart-helper.log`。管理页同时以 PID 和 `processInstanceId` 判断重启完成。

replacement helper 会把最后一次本机 `/version` probe 的连接、HTTP、JSON 或 commit mismatch 原因和 rollback 结果写入任务日志，并持久化 `failureCode`、`stage`、可选 `exitCode` 与最多 4096 字节的单行 `diagnostic`。Client Tunnel 在进程替换期间可能短暂返回 Router 404/503；Web 会持续按原 task ID 恢复 status，只有 replacement commit 通过校验才 reload，回滚则显示 failed 和 helper 诊断。手动安装目标提交并启动成功后，同一任务恢复成功并清除旧诊断。Router 对同一目标 commit 在两个不同 installation 上出现 `startup_contract_preflight_failed` 或 `replacement_exited` 时打开 rollout circuit，拒绝继续批量重试；下载、网络、checksum、资源余量和单纯健康检查超时不会触发这个确定性熔断。

Client Tunnel 下所有非登录类 `/web-api/*` 都由 Router 先做 owner/admin 鉴权。SSE 使用带 `Authorization` 的 fetch stream，不允许把 access token 放入 query string。

Client/share SSH tunnel 通过签名的 `/v1/tunnels/lease/renew` 在原连接上续期。正常 lease 到期不会重建 SSH 或短暂删除 public route；续期网络错误和 Router 5xx 会保留当前连接并重试，只有身份、lease 或 route 归属等终态拒绝才回退到重新申请 lease。部署时应先升级 Router，再升级 Server；Server 遇到尚未支持续期接口的旧 Router 会按终态错误回退到旧的重连流程。

## Docker

示例：

```bash
docker build -t tokenswitch-client .
docker run -d --name tokenswitch-client \
  -p 15721:15721 \
  -v tokenswitch-client-data:/data/tokenswitch-client \
  tokenswitch-client
```

容器健康检查应访问宿主暴露的 `/health`，或在编排系统里配置 HTTP healthcheck：

```yaml
healthcheck:
  test: ["CMD", "curl", "-fsS", "http://127.0.0.1:15721/health"]
  interval: 30s
  timeout: 5s
  retries: 3
```

## Client/Router Share 联调

在 server 已启动并登录拿到 bearer token 后：

```bash
TOKENSWITCH_CLIENT_TOKEN=... \
SERVER_URL=http://127.0.0.1:15721 \
SHARE_ID=share-id \
scripts/smoke/router-share-smoke.sh
```

脚本只通过 Server/Router HTTP API 探测，不修改 Router、Server 或其他仓库代码。

## TLS/反代

建议外层使用 Caddy/Nginx/Cloudflare Tunnel 终止 TLS，再反代到 `127.0.0.1:15721` 或内网地址。`router` tunnel 暴露的 public URL 与本机管理入口可以并存，请尽量将本机管理入口限制在回环地址。本地 API Token 请按密钥保管。

Client 默认等待首个流式业务事件 300 秒，与非流式请求的默认总时限一致。全局首字时限为默认的 300 秒时，OpenCode Zen 使用 120 秒。改为其他值后，Zen 跟随全局设置。单个供应商的设置优先。后续空闲时限默认仍为 300 秒。升级时，Client 会一次性把旧配置中恰好为 120 秒的全局首字时限改为 300 秒，保留其他值和单个供应商的设置。详情见[转发运行时](configuration.md#5-转发运行时)。

Codex OAuth 的普通 Responses SSE 和 Images 穿过 Nginx/Cloudflare 时，反代必须流式透传源站 Body 并关闭响应缓冲。Nginx 至少应对这些路径设置 `proxy_buffering off`、`proxy_cache off`，并让 `proxy_read_timeout` 高于首字和空闲两项时限。不要依赖把超时设得很短来发现断流。Cloudflare Worker 不能调用 `.text()`、`.json()` 或 `.arrayBuffer()`，必须直接返回上游 `ReadableStream`，并确认约 15 秒一次的 SSE comment/JSON 空白能立即 flush。普通文本 keepalive 只在首个业务或终态事件已提交后启动，不会掩盖首包前真实错误，也不会延长 Server 对上游的 first-event/idle deadline。Server 会固定 Responses 下游的 `Content-Type`、`Cache-Control: no-store, no-cache, must-revalidate, no-transform`、`X-Accel-Buffering: no` 与 `X-Content-Type-Options: nosniff`，中间层不得覆盖或重新压缩/聚合这些小帧。

`TOKENSWITCH_OUTBOUND_HTTP2_KEEPALIVE_ENABLED=1` 只适合在已确认 OpenAI 出站协商 HTTP/2、且真实长链路存在中间网络静默回收时灰度启用。协议级 PING 默认关闭，不能用来放宽 `STREAM_FIRST_BYTE_TIMEOUT_MS`、`STREAM_IDLE_TIMEOUT_MS` 或终态检查；HTTP/1.1 链路也不会从该开关获益。启用前后都应通过同一 Share 做超过 60 秒的真实流，并观察 transport/protocol error 指标。

Capability URL 的 host 固定来自 Router 签名 Share context，不从源站 Host 或 forwarded header 推导。Capability 文件默认持久化到 `<config-dir>/image-capabilities`；多副本应把 `TOKENSWITCH_IMAGE_STORE_DIR` 指向同一个支持跨进程文件锁、atomic rename 和目录同步的挂载目录，让 `/v1/images/files/<token>` 的 Router 鉴权 GET/HEAD 可落到任一副本。不能共享该目录时才配置生成与下载的粘性回源。Cloudflare/WAF 上传规则需允许 48 MiB Codex Images HTTP envelope。Images 响应和 capability 文件都必须保持 `no-store`；详细约束和 524 验收见 [`../provider/codex-oauth.md`](../provider/codex-oauth.md#cloudflare-proxy)。

## OAuth/代理桥接运维

`/api/accounts/capabilities` 的 `loginFlows` 是 OAuth 登录方式的权威能力列表；旧客户端可继续读取由它派生的 `supportsStartLogin` 和 `supportsCallback`。Claude OAuth 支持 browser/CLI manual callback，OpenAI OAuth 还支持 device code。该接口只描述 Server 已实现的控制面能力，不代表真实账号、上游配额或 Router callback 已完成验收。

跨协议 reasoning envelope 使用 accounts 根密钥经 HKDF 派生的独立 HMAC-SHA256 key。轮换 `accounts.key` 或 `TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY` 会同时改变该验证 key；旧请求历史中的 Server envelope 将按 fail-closed 处理，不能把这一行为改成接受未认证 opaque 内容。tool schema、tool-result media、reasoning、Anthropic 请求合法化、stream lifecycle 和 Responses 失败语义的可执行基线位于 `assets/contract/proxy-bridge-protocol.json` 与 `tests/fixtures/proxy_bridge/`。

Responses JSON、SSE、WebSocket 和 WS→HTTP fallback 共享下游提交边界。`response.created` 等 lifecycle 事件不会提交响应、不会记录首 token，也不会延长 `STREAM_FIRST_BYTE_TIMEOUT_MS`；首个业务或终态事件之后才切换到 `STREAM_IDLE_TIMEOUT_MS`。Provider-origin 失败仅可在提交前 failover，client validation 失败原样返回，`response.incomplete` 按有效部分终态处理。

事故回滚只设置 `TOKENSWITCH_PROXY_SEMANTIC_GUARD_ENABLED=0` 并重启服务；默认值为开启。回滚会关闭普通 Responses 的语义分类/提交门禁，但不会关闭 HMAC reasoning envelope 验证。包含 `image_generation` tool 的 Responses 图片传输仍强制执行最小 lifecycle/terminal 检查：它已经用心跳提交 wire `200`，因此必须继续把 `response.failed`、`response.incomplete` 和客户端取消写成真实终态，不能由该事故开关回滚。观察 `/metrics`：

- `tokenswitch_proxy_semantic_guard_total{surface,observation}`：`lifecycle`、`business`、`success_terminal`、`incomplete_terminal`、`client_failure`、`provider_failure`、`protocol_error`。
- `tokenswitch_responses_sse_transport_total{surface,observation}`：canonical event、comment/control/text/event/JSON liveness、`[DONE]` 与 protocol error 的有界分类；labels 不含模型、账号、Share 或 response id。
- `tokenswitch_reasoning_bridge_total{direction,outcome}`：reasoning envelope encode/decode 成功、过大、MAC 或 envelope 校验失败。

真实 Claude/OpenAI OAuth、ChatGPT upstream、Router callback、Market 和 Share grant 仍按 `docs/acceptance/real-acceptance-runbook.md` 提供输入后执行；离线 fixture、mock 和 readiness 不能标记这些项目真实通过。

## 数据目录

配置目录包含：

- `server.json`
- `server-store.sqlite3`（providers/accounts/shares/usage 的权威库）与 `server-store-migration.json`
- `accounts.key`
- `tunnels.json`
- 首次 SQLite 迁移前的 `providers.json`、`accounts.json`、`shares.json`、`usage/`（提交后移入只读 `migration-backups/`）

完整清单见 [`../architecture/storage.md`](../architecture/storage.md)。

这些文件使用原子写入方式保存。`accounts.json` 中的账号 token 以及 S2 `providers.json` 中的 Provider credential slot 共用一个根密钥，但通过 HKDF 派生为不同用途的密钥。根密钥默认保存在 `accounts.key`；也可以用 `TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY` 提供 32 字节 base64 密钥，环境变量优先于文件。备份时直接备份整个 config dir，不能只备份 JSON 而漏掉匹配的 `accounts.key` 或部署环境密钥。

### Provider S1 → S2

新安装首次提交 Provider 时直接使用 S2。已存在的未迁移 `providers.json` 保持 S1；启动时只建立内存兼容视图，不会静默改盘。先执行只读预检：

```bash
sudo -u tokenswitch-client tokenswitch-client \
  --config-dir /var/lib/tokenswitch-client \
  config migrate-provider-store
```

确认 JSON 报告中 `sourceFormat=s1`、`canApply=true`、`blockedCount=0`、`runtimePlanParity=true`，然后停止服务执行写操作：

```bash
sudo systemctl stop tokenswitch-client
sudo -u tokenswitch-client tokenswitch-client --config-dir /var/lib/tokenswitch-client \
  config migrate-provider-store --apply
sudo systemctl start tokenswitch-client
```

写操作会获取数据目录进程锁；服务仍运行时必须失败。切换后的 S1 快照位于 `provider-migrations/s1-to-s2/`。回滚和显式清理同样必须停服：

```bash
sudo -u tokenswitch-client tokenswitch-client --config-dir /var/lib/tokenswitch-client \
  config migrate-provider-store --rollback
sudo -u tokenswitch-client tokenswitch-client --config-dir /var/lib/tokenswitch-client \
  config migrate-provider-store --cleanup-snapshot
```

在至少两个稳定 bridge release 且不少于 14 天的观察窗口完成前，不清理降级快照，也不删除 S1/name/URL reader 或旧 Provider compatibility endpoint。当前门禁记录在 `assets/contract/provider-compatibility-window.json`。

S2 只降低 `providers.json` 或不含根密钥的单个快照泄露风险。Provider 列表和详情接口保持脱敏，但已登录的 Server 管理员可在供应商编辑页查看或复制单个已分类凭据。攻击者若取得管理员会话、完整数据目录、`accounts.key`、环境根密钥或 Server OS 用户权限，仍可获得 Provider 和 Account 凭据。

日常备份、下载和换机器用 Web 的「设置 → 高级 → 备份与恢复」，见 [`data-migration.md`](data-migration.md)。自动备份成功后，若可用空间低于 2 GiB 和磁盘容量 10% 中的较大值，Client 会从最旧的未改名自动备份开始清理，直到空间足够或仅剩最新一份。空间不足以创建新备份时会报错并保留旧备份。

如需整目录归档，请按以下步骤操作。

1. `sudo systemctl stop tokenswitch-client`
2. `sudo tar czf tokenswitch-client-config.tgz -C /var/lib tokenswitch-client`
3. 恢复时解压到同一路径并确认权限属于服务用户。
4. `sudo systemctl start tokenswitch-client`
5. 登录 Web 或调用 `/api/router/diagnostics` 检查 router/share/tunnel 状态。
