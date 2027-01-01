# 本地存储与数据目录

> 状态：**权威文档**。最后核对：2026-12-31。
>
> 本目录下的所有文件都可能含 token、密钥或用户数据，**任何情况下都不得提交到 git**。

## 1. 数据目录

- 默认位置：用户目录下 `.tokenswitch-client`
- 覆盖方式：环境变量 `TOKENSWITCH_CLIENT_CONFIG_DIR`
- 目录权限：`0700`；进程持有独占文件锁 `.tokenswitch-client.lock`（`0600`）

同一数据目录同时只能被一个进程使用。离线迁移命令在服务运行时会因拿不到锁而直接失败，错误信息提示先停止 `tokenswitch-client`。实现见 `src/infra/storage.rs`。

## 2. 文件清单

| 路径 | 内容 | 敏感 |
| --- | --- | --- |
| `server.json` | 管理员密码 hash、owner email、Router 配置与密钥、client tunnel 子域、`requestBodyLimits`（三档 ingress body 上限与单请求生命周期内存预算） | 是 |
| `providers.json` | 首次 SQLite 迁移前的 Provider 配置；提交后移入只读 migration backup | 是 |
| `accounts.json` | 首次 SQLite 迁移前的 Provider 账号与 OAuth 凭据；提交后移入只读 migration backup | 是 |
| `accounts.key` | 凭据根密钥 | 是 |
| `shares.json` | 首次 SQLite 迁移前的 Share 定义；提交后移入只读 migration backup | 是 |
| `tunnels.json` | 隧道状态 | 是 |
| `email-auth.json` | 邮箱验证码登录状态 | 是 |
| `service-alerts.json` | [服务异常通知](../guide/service-alerts.md)的渠道地址、Token 和通知状态。只在设置后存在，关闭通知时删除 | 是 |
| `provider-health.json` | Provider 健康采样 | 否 |
| `model-pricing.json` | 模型定价表 | 否 |
| `grok-media-tasks.json` | Grok 媒体任务队列 | 否 |
| `usage/` | 首次 SQLite 迁移前的用量账目；提交后移入只读 migration backup | 部分 |
| `server-store.sqlite3` | providers/accounts/shares/usage 的事务型权威库与加密回滚 blob | 是 |
| `server-store-migration.json` | SQLite schema、源摘要与 authority 状态 marker | 否 |
| `server-store-check.json` | 后台全库检查断点、时间和结果，详见[启动恢复与历史用量](startup-recovery.md) |
| `server-store-activation-request.json` | Web 管理端提交的一次性 authority 切换请求（`pending`／`failed`），下次启动消费 | 否 |
| `account-reset-restore-fence.json` | 恢复前独立持久化的quota stream/用券安全栅栏，不进入备份且禁止manifest覆盖 | 否 |
| `share-sync-restore-fence.json` | 本次恢复的分享同步下限，随文件替换一起回退，写入分享后移除，不进备份 | 否 |
| `share-value-quota-restore-fence.json` | USD 等值恢复安全边界；独立于备份，旧窗口不按零放行 | 含额度身份 |
| `share-value-quota-degraded.json` | shadow 金额覆盖持久化故障标记，仅阻止 USD，不阻止 Token；禁止备份覆盖 | 否 |
| `migration-backups/server-store-*/` | 权威切换时生成的一次性只读 legacy 回滚集 | 是 |
| `image-capabilities/` | 图像能力探测结果 | 否 |
| `backups/` | 备份归档（见 §5） | 是 |
| `backups/last-download.json` | 上次下载备份的时间，只有时间 | 否 |
| `backups/startup-restore.json` | 下次启动要执行的跨安装恢复，或上次未成功的原因 | 否 |
| `backups/.backup-*.importing/` | 正在接收的导入文件。正常结束、失败和取消时删除，中断后由下次启动清理 | 是 |
| `.tokenswitch-client.lock` | 数据目录独占锁 | 否 |

`store.json` 与 `.codex-workspace-rebind-transaction.json` 为迁移/事务过程文件，不是稳定契约。

启动构建并验证 `shadow_verified` 后，以下任一触发会经 `prepared` 原子推进到
`committed`（`ActivationTrigger`）：

- **Required**：marker 已是 `prepared`（roll-forward），或显式设置
  `TOKENSWITCH_CLIENT_SQLITE_AUTHORITY=committed`。失败即启动 fail closed。
- **Requested**：Web 管理端「设置 → 通用 → 数据存储 → 迁移并重启」写入
  `server-store-activation-request.json`（`pending`）后重启。成功后删除请求；若在 `prepared`
  之前失败（shadow 无效、备份失败等），请求改为 `failed` 并带错误，Server 继续以 legacy
  文件启动，管理端显示错误并可重试或取消。
- **FreshInstall**：发布二进制（`main` 调用 `enable_fresh_install_sqlite_authority`）启动时，
  providers／accounts／shares／usage 全空即直接提交，新装 Server 不再停在 shadow。以库方式
  嵌入（测试）不启用该触发。

后两者失败时只要 marker 仍是 `shadow_verified` 就不阻止启动；一旦进入 prepared/committed，
后续启动会强制 roll-forward。marker 为
`committed` 时 SQLite 是唯一权威；根目录下重新出现的旧 JSON/JSONL 不会被反向导入，
并会在验证数据库后清理。`accounts.key` 始终留在数据库外。

## 3. 凭据加密

实现见 `src/infra/credentials.rs` 与 `src/domain/providers/store_v2.rs`。

- 根密钥文件 `accounts.key`，也可由环境变量 `TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY` 提供（base64，标准与 URL-safe 两种编码都接受）。
- 根密钥按用途派生出两把子密钥，info 串固定：
  - Provider：`tokenswitch-client/provider-credentials/v1`
  - Account：`tokenswitch-client/account-credentials/v2`
- 密码学算法：**XChaCha20-Poly1305**（24 字节 nonce）。
- `provider_key_id()` 由 Provider 子密钥派生出稳定标识，用于判断密文是否与当前密钥匹配。

`tokenswitch-client config print` 输出的是脱敏摘要：**不得**打印密码 hash、API token hash、Router 私钥、`control_secret` 或任何 Provider / 账号 token。

## 4. 用量存储

迁移前的格式实现见 `src/domain/usage/store.rs`，目录 `usage/`：

| 文件 | 说明 |
| --- | --- |
| `manifest.json` | 元数据，`USAGE_SCHEMA_VERSION = 2`，兼容读取v1 |
| `requests.json` | 明细快照 |
| `events/YYYY-MM-DD.jsonl` | 事件日志，`USAGE_JOURNAL_VERSION = 1` |
| `rollups.json` | 聚合桶 |

这些文件在 migration backup 中用于离线降级。committed 运行态改为
`usage_records` 单记录 UPSERT，以 `request_id` 为 CAS/幂等键，不再在请求热路径同步
重写快照或 JSONL。关键 legacy 常量：

- 明细保留 `USAGE_DETAIL_RETENTION_DAYS = 32` 天
- 聚合桶粒度 `USAGE_ROLLUP_BUCKET_MS = 60_000`（1 分钟）
- 每 `USAGE_COMPACT_EVERY_EVENTS = 500` 个事件触发一次压实

计量口径与字段语义见 [`usage-accounting.md`](usage-accounting.md)；Share 维度的用量重基线见 [`../share/user-usage-rebase.md`](../share/user-usage-rebase.md)。

账号周期的毫秒级账项与详情在同一事务中提交，独立于详情保留期限。`losslessExactArchive` 策略保留全部已有水位和原始证据。新写入只为配额状态变化、恢复状态变化或版本跳跃增加水位。ShareStore 保存周期事件、公共游标、兑换回执与人工基线。详见[账号周期恢复与回退](../share/account-reset.md)。

SQLite schema v3 另增 USD 等值 snapshots／coverage／attempts／revisions／adjustments／daily checkpoints，与 usage revision 同事务更新；不对金额 TEXT 做浮点聚合，不随详情清理归零。终态有界压缩保留最高修订及去重身份，未知用量不压缩；百万 attempt／4 GiB 仅告警而非删账限额。托管恢复覆盖前写独立 fence，Router 水位领先则冻结，不能删标记消除真实使用量。具体限制见 [value-quotas.md](../share/value-quotas.md)。

跟随账号重置的 USD 额度在 `meta` 的 `value_hour:v1:` 前缀下按授权、账号归属键和 UTC 小时保存汇总，无归属的请求和覆盖缺口单独计数。每个进程首次读取某个库的授权、账号和周期时，按原始账项逐小时核对，之后只在整小时使用已核对的汇总，两端不足一小时的部分仍读明细。汇总缺失、多出、损坏或不一致时按原始账项计算，在写事务内重建，修复失败也不影响请求。

## 5. 备份

HTTP 响应结束或被丢弃时，Client 在启动异步用量结算前登记该任务。创建备份和恢复时，先等待此前登记的任务结束，再获取各存储的写锁。恢复前的安全备份会保留这些任务已成功写入的记录。后续新登记的任务不延长本次等待，仍按原有存储锁顺序写入。等待被取消时，下一次操作会继续等待尚未结束的任务。此机制不替代持久化、账本校验或故障恢复。

实现见 `src/infra/backup.rs`：

- 目录 `backups/`，每个备份带 `manifest.json`
- 自动备份按最近一次成功的自动备份时间加上 `backupIntervalHours` 计算，默认间隔 12 小时。启动时从清单读取时间。没有记录、已经到期或记录在未来时，启动 2 分钟后备份。更改间隔会重新计算。手动备份和调整保留数量不影响计时。间隔设为 0 时停止自动备份，仍会清理旧备份。
- 自动备份失败后按 1 小时和设置间隔中的较短者重试。失败时间和脱敏原因只保存在内存中，下次成功后清除。
- `backupRetainCount` 默认是 3。未改名的自动备份单独保留最新 3 份，恢复前和其他程序创建的备份合计另留最新 3 份，包括工作区导出。手动备份和改过名的备份不会自动删除。自动备份成功后若因磁盘空间不足额外清理，`status.automaticSpaceLimit` 会报告当次实际保留的未改名自动备份数，直到下一次成功或进程重启。
- 备份改名只写清单的可选字段 `displayName`，原有 `reason` 不变。旧清单的 `label:` 后缀作为名字，按手动备份处理。改名后的自动备份仍参与计时。
- 启动、策略变更和普通备份创建后执行清理，同时移除未完成的暂存目录和符合编号格式但缺少清单的目录。恢复前创建安全备份时不裁剪，下一次清理时计入限额。
- 新备份先写入同文件系统的私有 staging 目录，文件与 manifest 落盘后再原子 rename；创建失败不会
  暴露新的 `backup-*` 目录。SQLite 权威模式同时备份数据库与 migration marker。
- SQLite 权威模式下，自动和手动备份在写锁内刷完计数、清空 WAL、建立只读事务并暂存其他文件，随后释放写锁。复制压缩和清理期间新写入留在 WAL，结束后尝试回收；有长查询使 WAL 清不空时，改用 SQLite 备份接口从该读事务复制，同样不占写锁，恢复前的安全备份仍全程持锁。
- 新建备份时，数据库用 zstd 压缩为 `server-store.sqlite3.zst`，手工取用请先在工作副本中执行 `zstd -d server-store.sqlite3.zst`。清单保留原文件名和原始长度，列表显示实际存储大小，下载归档仍包含未压缩的 `server-store.sqlite3`。
- 创建、列出、裁剪、删除、重命名与恢复由 `ServerState` 的备份协调器串行化，避免保留清理与
  pre-restore 安全备份并发修改同一目录
- 创建备份和恢复暂存共用同一套复制与长度校验。Linux 按可用内存和资源上限选择大文件的处理间隔，每复制 1 至 8 MiB 就提示内核释放已读页，目标文件完整同步后再提示释放。内核可以忽略提示，校验、权限、文件与目录同步仍然有效。
- 恢复先按块复制到私有暂存目录并整组验证。替换前必须完成安全备份，保存回退文件和替换清单。数据目录下的 `backups/.restore-pending` 标记一旦存在，下次启动须先在独占锁内恢复原文件组。保留该目录和恢复栅栏供故障恢复，禁止手工删除。
- 本机、租客工作区、换机和命令行恢复分享时，先找出备份和当前数据中最大的分享配置、同步及回执计数。用该数加一和恢复时刻的毫秒数中较大的一个作为下限。这个下限单独写入替换清单管理的文件，备份原件和已校验的文件保持不变。启动或热加载先将分享计数提高到下限，清除旧回执，写回 SQLite 或 `shares.json` 后移除标记。断电后重复应用同一下限，普通重启和升级无需执行这一步。
- Router 因设置较新拒收整批时，逐条重发并继续处理后续批次。有失败或仍有此类拒收时跳过远端清理。同一份设置在本次运行中暂停重发，内容或计数变化、重启后可再试。直接拷回数据目录不会自动覆盖。站长确认「用这台的设置」后，只重新发布受影响的分享。该操作不合并权限，也不新增远端删除操作。
- quota恢复在覆盖前独立写restore fence，恢复后换同步stream、提高coverage并暂停新用券；缺失历史不计零。当前没有用券reconcile解锁接口，不能删fence绕过。backup/reload已统一reference/provider/workspace/quota→各persistence gate顺序，见账号周期文档。
- 目录 `0700`、文件 `0600`

对应 API：`GET/POST /api/backup`（别名 `/api/backups`）、`POST /api/backup/:id/restore`。

列表沿用 `backups` 数组和各份清单的原有字段，增加 `kind`（`automatic`、`manual`、`preRestore`、`import`、`other`）、`displayName` 和 `sizeBytes`。来自另一台安装的备份另带 `otherInstallation`（原网址 `url` 和 Owner 邮箱 `ownerEmail`）。顶层 `status` 包含上次成功时间 `lastAutomaticAtMs`、下次时间 `nextAutomaticAtMs` 和最近失败 `lastFailure`（`atMs` 和 `reason`）。时间均为毫秒，缺失值为 `null`，关闭时下次时间为 `null`。`lastDownloadAtMs` 是上次下载时间，从未下载或超过 30 天时页面提示下载。`lastRestoreFailure` 是上次启动时恢复未成功的时间和脱敏原因，已知原因另带错误码 `code`，页面据此显示本地化说明。

Web 命令 `list_db_backups` 默认仍返回数组，保留 `filename` 和毫秒数字串 `createdAt`。传入 `includeStatus: true` 时返回 `{ backups, status }`，没有备份时也能查看计划。

### 5.1 备份文件与跨机器恢复

下载得到一个用密码加密的 `.tsbackup` 文件，操作步骤见[换机器](../guide/data-migration.md)。实现见 `src/infra/backup/archive.rs`、`src/state/backup_transfer.rs` 和 `src/api/backup_transfer.rs`。

**文件格式（版本 1，整数均为大端）**

| 位置 | 内容 |
| --- | --- |
| 0–7 | `TSBACKUP` |
| 8–9 | 格式版本，目前为 1 |
| 10–21 | Argon2id 参数 m（KiB）、t、p，各 4 字节 |
| 22–37 | 盐，16 字节 |
| 38–56 | nonce 前缀，19 字节 |
| 57 起 | 密文块。每块明文 64 KiB，末块可短，各带 16 字节校验 |

- 密钥由密码经 Argon2id（v0x13）派生 32 字节。读取时拒绝高于本机默认值的内存成本，以免文件要求过多内存。
- 每块使用 XChaCha20-Poly1305，57 字节文件头是关联数据，nonce 为前缀、4 字节块序号和 1 字节末块标记。改动文件头、截断、换序、拼接都会校验失败。
- 明文依次为 4 字节索引长度、JSON 索引（含备份清单）和清单中的各文件。Client 逐块读写，内存占用不随备份大小增长。
- 设置了 `TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY` 时，包内的 `accounts.key` 写入实际生效的密钥。导入时环境变量相同则不落盘该文件，不同则拒绝。目标没有该变量时使用包内的 `accounts.key`。

**导入**

1. 只接受备份清单允许的文件名，拒绝绝对路径、`..`、重复项和未知文件。解密到 `backups/` 下权限 `0700` 的私有暂存目录，边写边落盘。
2. 收完后用与恢复相同的规则检查整组数据，通过后改名为普通备份，类型为 `import`，不参与自动清理。任何失败都删除暂存目录。
3. 恢复仍需另行确认。本机的备份按 §5 的方式在线恢复，不重启。

**恢复另一台安装的备份**

备份中的 installation 身份与当前不同时按跨安装处理。运行中的进程不替换自己的身份：

1. 确认原来那台已停止后，写入 `startup-restore.json` 并重启进程。
2. 下次启动取得数据目录锁后、打开任何存储前，先建恢复前备份，再按 §5 的替换清单换入整组文件。目标原有而备份没有的文件一并移走，避免两套数据混用。
3. 写入额度恢复栅栏，再用原来的身份启动。旧登录全部失效。
4. 失败时回到原来的数据启动，页面显示一次原因，不自动重试。

恢复前备份保留目标原来的身份。挂售、出租或有待结算事项时拒绝。`tokenswitch-client backup import` 走同一流程，要求进程已停止并取得数据目录锁。

**接口**

- `POST /web-api/backups/:id/download`，密码在请求体。同一时间只允许一个下载。被下载的备份在完成前不会被清理或删除。
- `POST /web-api/backup-imports` 提交密码、文件大小和文件头，再按返回的 `chunkBytes` 依次向 `POST /web-api/backup-imports/:id?offset=N` 发送原始字节。重复的分片会被忽略。`GET` 查看进度，`DELETE` 取消。同一时间只允许一个导入，3 分钟没有新数据即放弃。网页上限 2 GiB，更大的文件用命令行。

这些接口只对经 Router 登录的安装所有者开放，出租期间全部拒绝。密码和密钥不写入日志、清单、状态文件或响应。

## 6. 写入规则

跨存储写操作必须按字段声明顺序取锁：

```
config → providers → accounts → usage → shares → ui_settings → service_alerts → sessions → oauth_logins
```

新代码禁止在 `state.rs` 之外对 `ServerStateInner` 的存储字段 `.write().await` 后直接改数据。shares 写路径只允许经由 `mutate_shares_immediate` / `try_mutate_shares_immediate` / `mutate_shares_debounced` / `mutate_share` / `replace_shares` / `validate_share_invocation`。完整规则见 [`../../AGENTS.md`](../../AGENTS.md)。

## 7. 迁移

跨版本数据迁移步骤见 [`../guide/data-migration.md`](../guide/data-migration.md)。Provider 存储格式迁移实现在 `src/domain/providers/storage_migration.rs`；历史 Token Market 数据的一次性清理在 `src/domain/sharing/legacy_token_market_migration.rs`（仅历史清理，不是可用能力）。

### 7.1 SQLite schema 与不变量

实现见 `src/repository/server_sqlite.rs`，当前 schema version 为 14。历史迁移保留各自 checksum，并通过独立迁移追加。启动恢复、有界缓存及按需读取见 [启动恢复与历史用量](startup-recovery.md)。

- `providers` 主键为 `(app, provider_id)`，保留 revision、credential generation 和原始 S2 密文 record；
- `accounts` 主键为 `(provider_type, account_id)`，保留 auth identity/token refresh generation 和原始字段级密文；
- `provider_accounts`、`shares`、`share_bindings` 使用 foreign key 校验 Provider/Account/Share 图；
- `usage_records` 以 request id 为主键，按创建时间和 Share 建索引，payload 保留未知扩展字段；可兼容的 `usage_query_schema_v1` 扩展增加派生查询列及 Provider/探测身份/导出序列索引，独立 checksum 与索引在同一事务安装，不提升基础 schema 版本，v10 起的 writer 均可维护这些派生索引；
- `usage_start_exceptions_idx` 仅保存开始和创建时间不一致的记录，用于缩小报表查询的读取范围。首次创建会读取旧记录。它与 Provider 统计索引都由 SQLite 在原写入事务中维护，无需修改已校验的迁移。
- 新建及低版本迁移时为非探测记录增加 `usage_provider_statistics_idx_v2` 表达式索引。保留原有扩展校验值与旧索引。已有 v14 库核对已安装索引的 SQL 定义，缺少时沿用旧索引，测试检查 SQLite 指令是否直接读取索引中的字段。
- `quota_usage_entries` 按request/revision保存精简账项、唯一watermark、来源/用户/开始毫秒索引与payload SHA256；metadata digest及完整水位连续性另校验，详情replace不删除精简账；
- v3 `value_quota_*` 保存 USD 等值额度的执行价目快照、请求预占及尝试结算；这是使用限额账本，不是平台资金。没有任何请求用过的价目快照保留 7 天和每个 Router 最新 3 份，每次整理最多删 8 份；
- v4 `market_settlement_requests/market_settlement_receipts` 保存原市场 entitlement 的完整 admission／最终消费证据和不可变撤权回执，独立于展示日志保留；`market_settlement_ack_outbox` 在网络确认与 Share 标记持久化之间提供崩溃重试。真实归档起点及升级／ACK 规则见 [Share 市场退租](../share/market-termination.md)；
- v11 `evidence_based_value_settlement` 给 `value_quota_attempts` 增加 `settlement_version/evidence_due_ms`，并新增 `value_quota_legacy_credits`、`value_quota_receipt_corrections`，用于基于证据的额度结算与回执更正；
- v12 `value_quota_tool_charges` 按 request/attempt 保存软限额的原窗口、额度、计量与实扣上限，以及工具估价、独立回执和缺失部分。主账本与检查点的 `usage_picos` 仍表示实扣；
- v13 在 `usage_records` 增加可空的 `archive_id`。未归档时 `payload_json` 是原文，已归档时它只包含 SQL 所需的字段，`payload_sha256` 始终对应原文。读取明细、额度证据及导出必须经过仓储层。压缩块 `usage_archive_blocks` 和按块分组的 Provider 小时统计 `usage_archive_hourly` 与原记录共享事务、WAL 和备份。
- v14 在 `quota_usage_entries` 增加 `archive_id`、`through_revision` 和 `through_sha256`，将连续等价观察的最高版本与原文摘要绑定。`quota_archive_blocks` 保存压缩原文，`quota_storage` 保存请求数、归档条数及在线和归档字节数。首次升级扫描旧表、建立索引和计数，已有水位一律保留。后续写入在同一事务增量更新计数，启动和备份验证时重算核对。
- `legacy_blobs` 保存原始加密 JSON/JSONL 字节，供一个发布窗口内精确 DB→legacy 回滚；`accounts.key` **不进入 SQLite**，回滚仍必须同时持有数据目录根密钥。

#### 自动整理用量历史

Client 启动约 90 秒后开始整理已提交的 SQLite 库，独立于自动备份开关。默认保留最近 7 天的未压缩详情，且同时限制条数和 JSON 字节数。设有效内存为 M MiB，目标条数为 M × 48，限制在 4,096 到 131,072 条之间。目标容量为 M / 8 MiB，限制在 12 到 256 MiB 之间，再取磁盘可用空间的 1/32 作为上限，磁盘侧的上限至少为 4 MiB。可通过[配置](../guide/configuration.md)收紧。最近 5 分钟内创建、结束或刚获 Router 确认的请求受保护。

每批最多检查 64 条，原文连同长度、查询字段摘要、普通额度 Token 数和用户请求标志合计最多 128 KiB。按创建时间和请求 ID 由旧到新处理。跳过未结束的请求、未确认当前修订的 Router 分享、状态不明的流、待处理媒体、未完成的异步任务和市场结算、待补计量证据等。单条过大或整批压缩收益不足也会跳过。未决请求不会让后面的候选永久排队。积压时约每 2 秒处理一批，通常每 5 分钟检查。前台写入繁忙、备份或还原进行中、资源紧张或可用磁盘不足 16 MiB 时延后。

压缩在写事务外进行。Client 验证 Zstd 回读一致后，以 IMMEDIATE 事务重新检查每条原文摘要和结算条件，保留原 rowid、请求 ID、修订号与导出序号，原子替换为查询字段，并同时写入压缩块和统计。失败则整批回滚。迟到的有效修订在同一事务内恢复所属块、移除对应统计，再走原有更新流程。旧修订仍被拒绝。每个读取器只缓存一个块。普通 Share 额度查询读取块中的逐笔 Token 数和请求标志，先验证块、原文、请求身份和查询字段的摘要。启动和还原时还会从原文重算两项数值。补充用量只累计 Token，健康探测不计入额度。

新建库采用增量回收模式，空闲页达到 64 页后每次最多回收 32 页。原有 `auto_vacuum=NONE` 库让后续写入复用空闲页，文件可能不缩小。升级过程不会强制全库重写。以上策略不删除原始用量、精确账项和修订。数据库和备份仍随永久证据增长，应监测实际余量。调试日志 `Usage archive maintenance` 包含归档条数、压缩前后字节与回收页数，压缩字节不含必要的查询字段和索引。

账号周期用量账本有独立的后台任务。启动约 120 秒后开始，每批检查最多 256 条，压缩前连同长度前缀合计最多 128 KiB。按开始时间和水位推进，积压时约 2 秒一批，空闲时约 5 分钟检查一次。默认只压缩开始超过 7 天、早于已知当前周期且已结算的请求。缺少周期证据、周期争议、兑换结果未定、未完成或待恢复请求、待同步计量和待发布计数均受保护。压缩和回读在写事务外完成，在 IMMEDIATE 事务内重新检查结算与原文摘要，再原子更新块、定位键和计数。迟到的等价观察可推进原条目的最高版本，改变用量的更正追加在线修订，旧水位仍可查。

在线修订数等于累计水位减去归档条数。在线字节只计未归档的原始 JSON，归档字节只计压缩块。原请求索引、摘要和水位保留，数据库文件、WAL 与备份仍会增长。升级前须备份并为迁移和 WAL 留出空间。旧版程序不能读取 v14 库。如需回退，保留升级后账本并核对新增结算，使用匹配版本的升级前备份，防止遗漏新增用量。

所有时间写入 SQLite 时使用 Unix 毫秒并限制在 signed 64-bit 范围。所有 generation
必须非负且不会在导入时重编号。数据库开启 `foreign_keys=ON`、`trusted_schema=OFF`、
WAL、`synchronous=FULL`、5 秒 busy timeout 和 1000 page auto-checkpoint；这些参数是
schema v1 的明确崩溃合同，后续只能凭故障/性能数据修改。常规连接按当前内存上限设置 512 KiB 至 4 MiB 的页缓存，内存紧张时新连接收缩至 256 KiB。同步全检使用独立的 4 MiB 页缓存。正常启动将历史全检延后至就绪 3 分钟后，后台检查连接的页缓存各为 512 KiB。临时排序使用磁盘。

服务就绪前为已提交的 SQLite 权威库保留一个空闲只读连接。它完成一次读取后立即结束读事务，避免每个短连接关闭时都触发最后连接检查点。用量和 Share 写入仍在各自的事务中逐笔同步到 WAL。每次 Share 提交后检查 WAL 大小。达到当前页缓存的两倍（512 KiB 至 2 MiB）或 500 帧时，尝试通过 SQLite 执行 `wal_checkpoint(TRUNCATE)`。该操作不等待被占用的锁。遇到读事务阻塞时，允许后续提交重试检查点，已提交的业务事务不会因此重试。单笔大事务和并发写入可能超过这个软目标，1,000 页自动检查点保持生效。`journal_size_limit=0` 仅在新一代事务提交时截去旧帧。中途退出仍可能留下不完整帧或旧盐值，启动时对这些日志拒绝加载并保留原件。在线备份、还原前检查点和完整性检查保持生效。还原操作在持有写入锁时释放空闲连接，在新库重载成功后重新打开。影子库和离线迁移沿用原有连接生命周期。

各版本迁移事务提交后原子补 marker；数据库已升级而 marker 仍是旧版本时按 authority 幂等恢复，不重新导入旧 JSON。未知更高 schema 拒绝。只读入口（`doctor`、`config validate`／`print`）可读取尚未迁移的旧 schema，写入口始终要求当前版本。写入新 schema 后不可直接换旧 binary；回退必须保留新 reader／账本，旧 schema 迁回须另设计离线迁移。

### 7.2 Shadow import、切换与验证

Server 已持有数据目录独占锁后，启动会执行以下过程：

1. 读取 providers/accounts/shares/usage 源文件，按相对路径、长度和 SHA-256 生成总摘要；
2. 在随机临时路径创建 SQLite，单事务写入全部表；
3. 校验逐表计数、Provider/Account 关键 generation 哈希、foreign-key graph 与 `integrity_check`；
4. Account/Provider payload 只能取自磁盘密文，禁止序列化内存明文；非空 Provider S1 会拒绝导入，须先迁到 S2；
5. checkpoint、fsync 后原子替换影子数据库，原子写 `shadow_verified` marker；
6. 管理员在 Web 管理端请求「迁移并重启」、停服后运行
   `tokenswitch-client config migrate-server-store --apply`，或显式设置
   `TOKENSWITCH_CLIENT_SQLITE_AUTHORITY=committed` 再启动（空数据目录的首次启动自动进行），
   生成确定路径的只读 migration backup，依次持久化 DB/marker 的 `prepared` 与 `committed`；
7. 验证 committed DB 后移除根目录 legacy 源，后续启动从 SQLite 加载必要运行状态，历史详情与精确额度按需读取。

在临时库创建、事务提交或替换前失败不会改变上一个已验证数据库。Required 触发的切换
失败会使启动 fail closed，Requested／FreshInstall 在 `prepared` 前失败则保留 legacy 权威并
记录原因；已有 `committed` marker 时禁止从旧文件反向覆盖数据库。

### 7.3 权威切换与崩溃状态机

冻结的状态机为：

```text
legacy_authoritative + shadow_verified
  → prepared (DB、源摘要、回滚集全部验证)
  → committed (SQLite reader/writer 成为唯一权威)
```

- `prepared` 前的进程退出：删除临时文件或继续使用上一份 shadow；
- `prepared` 后的进程退出：必须按 marker/source digest 确定性 roll forward，不能双写猜测；
- `committed` 后：禁止重新从 legacy 导入，legacy 只存在于带时间戳的只读 migration backup；
- 降级/回滚：停服、取得数据目录锁、使用 `legacy_blobs` 加现有 `accounts.key` 导出到新目录，验证后再替换；
- SQLite 备份在既定锁序下冻结 writer、执行 WAL checkpoint，再纳入 manifest；仓储层同时
  提供 online backup API 给离线/故障验证，不复制未 checkpoint 的 WAL 主文件。
- Provider/Account/Share 写入分别使用短事务；跨三域的 Codex workspace rebind 使用单一
  `persist_reference_graph` 事务；普通 Usage 写入只 UPSERT 一条记录。归档后的修订先恢复其所属块。

离线操作先停服，所有命令都会取得数据目录独占锁：

```bash
# 只读预检；不创建 DB 或 marker
tokenswitch-client --config-dir "$CONFIG_DIR" config migrate-server-store

# 显式切换 SQLite 权威；重复执行可安全恢复或确认 committed
tokenswitch-client --config-dir "$CONFIG_DIR" config migrate-server-store --apply

# 从当前 committed 权威导出到一个尚不存在的新目录
tokenswitch-client --config-dir "$CONFIG_DIR" config migrate-server-store \
  --rollback-export /secure/new-legacy-directory
```

回滚导出会重新生成当前 Usage，而不是回放迁移时的旧 Usage blob，并复制物理
`accounts.key`。如果根密钥只由 `TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY` 提供，离线旧版
进程也必须获得完全相同的环境密钥。导出不会替换当前数据目录；管理员应先在隔离目录
验证旧版读取，再停服执行受控目录切换。

### 7.4 故障注入门禁

迁移测试覆盖：临时库失败、事务失败、replace 前进程退出、旧 shadow/marker 保持、
密文无明文泄漏、online backup `integrity_check`、legacy export、重复迁移、source digest
漂移、foreign-key 破坏，以及 backup、DB prepared、marker prepared、DB committed、marker
committed、legacy retire 的每个崩溃点 roll-forward。staged restore 还会在系统临时目录中从
密文 rollback payload 只读重建 Provider/Account/Share，并核对逐表数量、generation hash 与
subscription reference graph；不会修改 stage。损坏 DB/WAL 必须 fail closed；committed 后
重新出现或损坏的 legacy 文件不得成为读取来源。

Share 单位转换使用 SQLite schema 6：单位无关 facts、历史准备游标、永久转换 / settings 回执、调整映射和 Token shadow 区间不依赖报表 retention。异步 ownership 可引用未定价事实。策略、调整、回执在同一 IMMEDIATE 事务提交，详情见 [额度单位转换](../share/quota-unit-conversions.md)。schema 7 为 `value_quota_attempts` 增加可空 `unpriced_reason`（普通授权缺价的显式 $0 原因）及部分索引，见 [双口径额度 §3.1](../share/value-quotas.md#31-未定价用量普通授权-0)。

## OpenCode Zen 可丢弃目录缓存

`opencode-zen-catalog.json` 是固定公开免费车道的最后成功模型目录和受限容量声明缓存，不是凭据、Provider 配置或协议证据输入。原子落盘，读取上限 1 MiB；8 分钟 fresh、最多 24 小时 stale，过期/未来时间/非法快照不恢复。删除后重新在线拉取；不改变 SQLite 权威边界。见 [OpenCode Zen](../provider/opencode-zen.md)。

### 租户工作区搬家

只在当前租约的工作区目录保存独立的 `workspace-moves.json`。它记录停用编号、待启用的编号和 Share 编号回执及已取消的编号，不属于快照或导出内容。启动时先读标记，再接收调用和启动账号任务。读取失败时拒绝打开。租约清理时随目录删除。

旧机 hold 后拒绝新调用和账号后台工作，最多等待 60 秒。新机只接收空工作区，先按账号、供应商和 Share 的写入规则构造新数据，再用现有三类存储的事务落盘并重新加密。回执先于事务写入，重启时空工作区允许重试，非空工作区返回已有回执。Router 确认前新机保持停用。旧机空闲的长连接会断开，客户端重连时得到停用提示。确认前其他入口都锁定，取消时清掉这次导入的全部内容。已完成的回执不能用于清除工作区。

租户 ZIP 首项是未压缩的 `workspace.json`，含原租约编号、登录凭据、供应商配置和顺序、个人 Share 设置。请按密钥保管。导入只读取这一项，最多 8 MiB，不打开上传的数据库或密钥文件。安装身份、使用记录、聊天、快照和其他人的授权不随账号搬走。卖家自己的备份格式不变。
