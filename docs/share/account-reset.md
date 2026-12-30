# 账号重置周期

状态：本期实施、整体review及离线功能验收已完成；完整发布门禁仍为 `not-ready`（见末节）。未部署，所有供应商真实验收均为 `live_pending`。

本文描述实际实现、证据及保守边界，不把规划建议或上游假设当成已验证协议。线格式权威为 Router `docs/architecture/protocol.md`。

| 交付状态 | 本轮结果 |
| --- | --- |
| implemented | 账号周期内核、双存储、已有证据的来源、Router/API和两端UI已实现并review；证据不足来源按计划保守延期，门槛见下文 |
| offline_verified | 本期功能回归和完整静态检查通过，53项证据映射已登记；不等于完整发布readiness通过 |
| live_pending | 真实供应商验收未执行，不作为本期离线交付的等待条件 |
| enabled | 本轮未部署、未修改生产启用状态，未自动迁移存量用户 |

## 冻结语义

- `accountReset` 必须使用已验证的同一订阅来源、共享主桶与 UTC 毫秒边界。凭据刷新不是周期重置，删除/重建同 accountId 的旧响应不得写回。
- 请求及 supplemental usage 按原请求开始时刻和原来源归属。延迟发现边界后回算，不能在发现时清零；终点可以未知。
- 精简使用账本与既有 usage 提交一起持久化，保留毫秒精度和人工基线所需修订，不随 32 天明细删除。账号尚未开始记录（无 coverage）时为 `history_incomplete`。开始记录晚于周期起点（全新部署、Share 周期中途接入、备份恢复）时照常可用：起点之前未记录的用量按 0 计，由 owner 设置已消耗额度修正，界面提示记录起点。
- 人工基线绑定来源和 cycleId，保存使用水位；同周期修正时间保留目标语义，新周期不继承旧基线。
- JSON 和 SQLite 两条 authority 均需验收；不得为此功能强制全局迁移。周期事件和指针同属 ShareStore 持久化单元。
- Router 必须显式协商 v8 能力；普通六种周期保留 v7 兼容。动态快照不增加管理员配置修订，不能用历史 max 恢复旧周期用量。
- 公共来源仅接受通过白名单校验的 executed regular，`observed` 合法；公告时间不冒充逐账号执行时间。banked、scheduled、watch 不触发。
- 兑换先持久化意图并复用 requestId。与该次 OpenAI OAuth 券匹配的成功回执可打开共享周窗。单独的 HTTP 成功或窗口计数进入待核对。

普通六种周期不变，存量用户不自动迁移。新用户仅在 preview 返回 ready、完整历史、明确来源且 Router 已协商时默认采用本模式，否则沿用 lifetime。同一来源边界共享，但各 Share/用户的用量、人工基线、并发和授权到期独立；市场用户仍执行冻结合同，新市场报价不开放账号周期。

## 内核、身份与计量

实现入口为 `quota_cycle.rs`、`quota_cycle_source.rs`、`shares.rs`、`quota_ledger.rs` 和 `state/account_reset.rs`。

来源按已证明的 principal/workspace/region 或 Provider-owned canonical credential scope 隔离，对外仅随机不透明 sourceRef。access token 刷新不换周期。Account incarnation/identity generation 与 Provider credential generation 阻止旧响应提交。独立 quota credential slot 沿用 Provider 总 credential generation，不宣称另有独立 slot 计数器；任一非 keep credential patch 都提高总 generation。

streamIncarnation 区分恢复后的同步流；cycleSequence/cycleId 标识新周期；cycleRevision 标识同周期修正；usageWatermark 标识使用修订。新观测仅更新 freshness，不修改管理员 configRevision。事件与指针、回执同属 ShareStore 持久化单元。旧事件不回退当前周期；跨过其他已确认边界的修正进入 needsReconcile；加载时验证事件引用、修正链、回执和公共游标。

第一版不声明任何可离线无限外推的 recurring adapter。已知下一边界只推进一次，标 knownNaturalBoundary/stale，随后 end 为空；无法推进的过期周期标 stale/`cycle_expired`（见“投影状态、可选周期与后台刷新”）；不会断网每周凭空重置或将自然月换算成三十天。

窗口翻滚检测分两级证据。上游显式给出的窗口起点是权威证据，任意前移都推进周期，不设容差。Codex 等来源不报告窗口起点，此时 `end − duration` 的推断起点在上游自报窗长下是算术证据：推断起点超过当前周期起点 300 秒（`INFERRED_WINDOW_START_TOLERANCE_MS`）即判定提前翻滚并推进周期，事件记 `upstream:<start>`。容差只吸收兑换回执与上游真实窗起点之间的处理噪声（生产实测约 13 秒），真实提前重置的偏差以小时/天计，不受影响。终点修正必须先经此判断，不得先把新终点当同周期修正吞并、擦除翻滚证据；确认仍在同一周期后，终点与该周期已存终点相差小于 5 秒时只更新观测新鲜度，保留原终点和 `cycleRevision`。累计偏移达到 5 秒或原终点未知时才更新终点并提高修订号。`next_boundary_ms` 仍记录最新上游边界，供已知边界判断使用。兑换回执的 provisional 边界同样用推断起点精制：推断起点不晚于回执时刻时把周期起点细化为推断起点，落在容差内时仅清除 provisional 标记、保留保守回执时刻。

精简账本保存不可变来源/开始毫秒、稳定 metering ID、累计 Token revisions 和持久化水位。详情与精简 revision 沿用同次 usage commit；准入前先 durable pending，崩溃遗留的不明使用不能等于零。按 source/epoch/bucket/share/user 建 scope 索引，SQL 另有来源/毫秒索引；当前查询仍遍历目标用户历史 records，尚非时间树 O(log n) 查询。没有新增 Token 预留系统，在途仍可能超额。

人工目标 T 的生效值为 `max(0,T+U(currentWatermark)-U(watermarkAtEdit))`。修正边界后两次 U 都重算，晚补录仍计入。新周期不继承旧基线，切出/切回同周期不丢合法基线。导入不信任外部只读投影/baseline，只保留本地合法账本和本地已有 baseline。单用户/整 Share 批量提交检查 config CAS 和打开时冻结的 cycle/revision，任一失败整批不改，409 要求重新预览。

### 账本容量与保留策略

`losslessExactArchive` 保留历史水位。新写入的同一请求仅在修订号相邻，且来源、开始时间、用户、父请求、请求计数、累计 Token、pending 及待恢复状态均不变时，推进最高观察版本。版本跳跃或状态改变会生成新水位。重复、乱序及冲突观察仍按身份和版本校验。原有账目不做追溯合并。SQLite v14 可无损压缩已结束的周期，精确查询、人工基线、迟到更正、重启、导出与备份共用相同的读取校验。详见[存储和回退](../architecture/storage.md)。

Client 所有 Share 共用在线容量，默认 500 万条修订或 4096 MiB 原始 JSON，先到者生效。可通过[环境变量](../guide/configuration.md)调整。触限后拒绝新增、重新启用或改变账号周期的有限 Token 上限，暂停这些用户的新请求。在途结算、撤权、保留原上限的其他设置、取消上限、普通周期与美元等值配额不受此容量限制。归档使两项占用都降至上限以下后自动解除。磁盘可用空间低于 256 MiB 单独告警。

Client 和 Router 的编辑器默认在周期详情中展示在线修订数、请求总数、归档数、在线与压缩字节和近 24 小时内开始的请求对应的在线修订数。按该修订数和在线平均大小估算先到达上限的剩余天数，忽略未来归档，零样本时不预测。按使用率和预测时间中更严重的一项提示。旧 Client 缺少预测数据时只按占用比例判断。

| 级别 | 在线行数或字节占比 | 预计剩余天数 |
| --- | --- | --- |
| 提醒 | ≥70% | ≤14 |
| 警告 | ≥85% | ≤7 |
| 紧急 | ≥95% | ≤3 |
| 受限 | ≥100% | 只按实际占用限制 |

可在有足够临时空间的本机运行 `cargo test --locked --lib quota_capacity_five_million -- --ignored --nocapture`。该测试构造 250 万请求、500 万修订，检查 v13 迁移、完整校验、窗口查询、缓存、归档释放容量及迟到结算。数据为合成样本，实际耗时受硬件、构建模式、索引分布和磁盘影响。

2026-12-28 的本地复测使用 Linux 内存盘、未优化的 Rust 测试构建和顺序请求 ID。迁移 500 万条耗时 47.4 秒，逐条校验精简账耗时 149.2 秒。首次查询包含 1,000 个请求的窗口耗时 35.4 毫秒。归档首批 256 条后，累计水位保持 500 万，在线条数回落并解除限制。随后一笔迟到更正成功提交。此用例没有模拟生产磁盘、并发写入、整库冷归档或完整服务启动。

缺来源、只有秒级/分钟rollup的历史不按当前绑定倒填，不伪造毫秒。建立 coverage 后即按记录起点计量。有限配额初始化/历史不足、持久化失败或容量受限返回503；真实耗尽沿用原超额码。已有完整 stale 周期继续按已确认边界计量，普通周期不受新容量阈值影响。

## 断连结算与账本恢复

流式请求在首次收到终态时移交用量、请求租约和结算责任。HTTP 响应体随后被取消时，已观察到的上游用量和完成状态保留。交付中断单独记录在 `deliveryFailure`，Router 的服务终态仍能反映下游断连。写入任务持有工作区和 Usage 提交锁，直到持久化和内存发布结束。备份、恢复和正常关机等待已登记的结算任务。

SQLite 写入在同一事务内校验请求原修订并保存请求、精确账本、计价证据及待应用的累计差额。Share 快照和差额确认一起提交。重启后仍有差额时按原请求重放，额度修订只加减差值，调用次数只在首次计入时增加。遇到相同计量结果的迟到重放，保留现有 Router 确认。金额结算仍由各次上游调用的原始计量证据决定。旧 JSON 存储没有 SQLite 差额收据，无法证明完成时需要人工核对。

- 管理页只读详情用 `diagnostics.cycleSyncStatus`、`cycleReason` 展示周期观测，用 `recovery` 展示账本状态、异常数量、首次出现时间、检查次数和下次检查时间。旧端继续使用 `accountResetCapability`、`ledgerError` 和逐用户的策略校验结果。
- 已知归属的故障按 Share、用户及请求开始时所属窗口限制相关配额。Share 累计待应用时保护该 Share。市场试用金额和单位换算各自核对。无法确认存储完整性时保留全局保护。无关请求成功不会清除故障。
- 可验证的故障首次约 5 秒后核对，随后间隔 30 秒、120 秒、600 秒。连续 7 次未通过后显示待人工核对。管理员点击“重新检查账本”以空策略调用 `preview_share_account_reset`，立即核对当前 Share 并重新计算周期投影。自动刷新只读详情。两种检查都不消费重置券，不重新发送推理请求。
- 仅当原请求的归属、计量明细、修订、精确账本、关联金额记录和待应用差额一致，才解除相应写入保护。归属矛盾、存储损坏或证据缺失时保留保护。排查时检查 `/ready` 和对应 Share 详情，单独的健康检查成功无法证明额度可用。

### 流式请求写入失败

当 SQLite 的 `BEGIN IMMEDIATE` 遇到 `BUSY` 或 `LOCKED`，Usage 写入在常规 5 秒等待后最多重试两次。两次分别退避 25 和 50 毫秒，每次额外等待锁的上限为 300 毫秒。成功取得写锁后恢复常规超时。已经开始执行的事务沿用落盘结果核对流程，不重放结算。

若数据库中仍是原请求的空准入记录，首次 HTTP 文本开流写入失败时，Client 在进程内保留该请求的实际路由。只有对应请求、供应商和上游尝试的流式回调能取回它。日志同步回执继续以已落盘的版本为准。问题记录仅增加策略摘要，重启后仍可用已提交的终态核对，无法从摘要还原路由。

成功终态提交后立即唤醒复核，包括此前已停止自动重试的长请求。只有同一用户、同一计量归属、更高修订、可验证的非估算用量，以及开流摘要和策略摘要都匹配时，才可解除该开流故障。精确账本、计数回执和美元等值结算仍须通过正常核验。终态失败、金额待确认、重试切换身份、摘要缺失或计量冲突均保留保护。

Router 编辑弹窗把“周期已确认”、账本异常和容量分开展示。授权用户受阻数量按当前生效的授权、限额和计量窗口去重。展开“核对详情”可查看首次发现时间、复核次数、上次及下次检查时间，以及单笔故障的脱敏请求编号。检查次数与最近一次失败原因随进程重启重新记录。

### 旧版 OpenAI OAuth 开流故障的离线核对

仅适用于所有者的单次 Codex Responses 文本流。旧版开流记录写入失败后，已完成的协议回执仍挂在 `pending-route`，导致服务等级冲突和未确认的零金额。管理员须先核实故障类型。此工具不处理市场授权、缺失用量、图片、搜索、其他计价冲突或跨周期更正。

1. 先在 Router 点击“重新检查账本”。若仍提示美元等值用量未核实，记下“核对详情”中的 `request_` 编号。在 Client 主机确认服务实际使用的数据目录和匹配的数据库版本。
2. 停止 Client，备份整个数据目录并核验备份。保留 SQLite 主库、WAL、迁移标记及相关密钥。优先在独立副本上预演。旧库升级和回退按[存储说明](../architecture/storage.md)处理。
3. 使用同一数据目录执行预览。命令需要独占目录锁，实际执行完整结算验证并回滚。

```bash
tokenswitch-client --config-dir "$CONFIG_DIR" config repair-share-usage --request-ref "$REQUEST_REF"
```

4. 仅当结果为 `preview` 且已核实请求编号、Token、修订号和金额时，将返回的 `fingerprint` 用于同一请求。每美元等值为 10¹² picos。

```bash
tokenswitch-client --config-dir "$CONFIG_DIR" config repair-share-usage --request-ref "$REQUEST_REF" --apply "$FINGERPRINT"
```

5. `applied` 表示已提交。`alreadyApplied` 返回原回执，不重复结算。重新启动 Client 后核对隧道、异常数量、金额投影和真实请求结果。若检查失败，保留原始证据和异常记录，禁止手动删除故障标记或直接改余额。

预览在同一 Share 请求开始前十分钟内最近的 128 条在线记录中查找同会话候选路由，必须能独立复现故障请求的原始开流摘要。工具核对授权身份、计量起点、来源和周期、协议回执各类 Token、冻结单价、金额及未确认记录，再用正常结算路径生成新修订。即使请求时间落在当前周期内，准入时的周期编号也必须一致。金额按请求当时冻结的费率计算，后续价目表更新不改变该笔单价。

应用时重新验证指纹，在同一事务内保存脱敏审计、清除该笔异常并重新排队 Router 同步。Token 和请求计数保持原值。Web 不提供金额更正接口。

### OpenAI OAuth 历史累计差额

Client 主机管理员在“授权用户与配额”展开“核对历史累计用量”，先点击“预览差额”。`preview_share_counter_repair` 只读核对旧版流式中断请求、Router 同修订确认、精确账本和关联计价证据。只接受完整保留期内、可由这些请求精确解释的 Share 和账号周期用户累计缺口。超过 32 天明细范围、人工基线、市场授权、待确认记录、估算或无法解释的差额均不自动修正。

确认前核对用户数、请求数、变更前后总量及 Share 总限额。达到总限额会停用 Share。点击“确认校正”后，`apply_share_counter_repair` 再次核对预演指纹和配置修订，写入前再检查 Usage 与 Share 是否变化。若数据变化，重新预演。重复提交同一指纹返回原回执。校正仅更新 Share 累计 Token 和用户 lifetime Token，保留调用次数、周期账本、金额、原请求和 Router 确认。回执记录时间及不透明操作人标识。租户无此权限。

## OpenAI OAuth 重置券和历史对账

**新兑换。** Server 在同一笔 ShareStore 提交里登记回执、`redeem:<requestId>`、当前周期和已绑定的各 Share 投影。具名券在手动和自动入口之间去重。上游选券时，调用者传入本次兑换的 `operationId`，Web 为新操作生成该值。手动重放先按本地持久化记录返回结果，OAuth 凭据过期和上游暂时离线时仍可查看。断连或未决操作跨重启保留。同一账号新建后有独立的持久化编号。旧账号升级时沿用既有来源，OAuth 令牌轮换保留账本，删除再建或换绑身份会隔离旧账。

**切账。** 优先使用上游明确的生效时刻 T，其次采用 Server 首次收到有效成功回执的 UTC 毫秒。T 前开始的请求计入旧窗，恰在 T 开始的请求计入新窗。新窗只继承个人限额。原账号窗的人工基线仍可核对。普通累计、按日等策略继续按原口径执行。Server 同时清除旧截止，待同来源新窗证据补回终点。新窗可已有消费。若刷新失败，后台按原退避规则重试额度查询。已有 Token 授权可依完整账本继续计量，美元等值授权及在途结算沿用各自的窗口校验。

回执同时给出秒和毫秒时，两者在各自精度内一致才采用毫秒。时间互相矛盾、窗口数量与成功标记矛盾，或同一窗口同时声明不同长度时，操作进入待核对状态。

**只读详情。** 打开或重试 Share 用户弹窗读取 `get_share_account_reset_details`。覆盖起点晚于窗口时，详情并列显示两个 UTC 毫秒时间。未决请求、账本异常、待核对兑换以及新窗截止待确认可单独查看。切换策略时，使用单人或批量草稿预览和周期修订校验。中途创建、导入、恢复的 Share 均采用实际覆盖起点，缺少原始请求的部分保留为未知。

**处理历史回执。** 窗口证据先于人工对账到达时，推断起点推进已把周期推进到上游窗起点（见“内核、身份与计量”）；此时对账的角色从“建立边界”转为“确认或审计边界”：争议区收缩为兑换时刻到已推进边界之间的薄片，候选总量被已确认翻滚边界截断，恰好度量各候选下的重归属薄片；选择不早于已推进边界的时刻是确认性登记。终点不变的站外重置没有窗口证据，仍由本流程人工定界。在供应商编辑页的重置券区域展开“历史兑换对账”，选择原操作。预演显示候选起点、逐 Share 和用户的原策略用量、差异请求、Token、人工基线以及涉及的已结算/在途金额。管理员选择 UTC 毫秒并填写依据，重新预演后提交。争议区请求修订、金额、配置或周期发生变化时重新预演。成功补账可凭原操作重复查询。同一期之后已有已确认边界时，补账保留较新的当前指针。结果仍未知或从备份恢复后需要独立核对的操作继续禁止重复消费。

金额预演在同一 SQLite 快照内读取争议时段的已结算金额和在途金额，按原始账号来源、请求开始时间、Share、用户及当时的市场授权归属。用户改回 Token 或原租约结束后，原账上的金额仍计入该用户的差额。提交时再次校验该时段内的计量范围与账目，期间新出现的金额记录或结算会使旧预演失效。

**逐来源发布与回退。**

1. 先发布支持只读详情与六周期显示的 Router，旧 v8 Server 按已协商的草稿预览工作。发布兼容 Server 时设置 `TOKENSWITCH_CODEX_RESET_CREDIT_SOURCES=shadow` 观察新规则识别但仍待核对的回执。旧逻辑已明确指出共享周桶的回执继续按原规则入账。
2. 比对操作、候选 T、请求明细与金额后，将该环境变量改为逐个启用的不透明 `sourceRef` 列表，以逗号分隔。变量缺省或 `all` 对所有来源启用。按进程环境生效。对比两端的 cycleId、序号、修订、可选周期和各用户用量，包含离线重连场景。
3. 需要暂停新识别规则时，在能读取新增持久化字段的同版 binary 上改回 `shadow`，保留已登记的回执、用量修订和在途结算。现场 11 月 29 日那笔旧兑换仍需分别查看两个候选 T 和 338,946 Token 差异，再由管理员定界。

## 供应商能力与延期门槛

25个 ProviderType 和20个 typed Coding Plan Profile 均有分类 fixture。supported 不等于实际绑定已 ready，更不等于真实已验收。

| 来源 | 当前能力与主桶/拒绝规则 |
| --- | --- |
| Codex OAuth | 主动WHAM、HTTP/WS被动、公共公告、durable兑换编排；仅明确604800秒共享窗，短窗/review/additional不混用；合法绝对优先，缺失才相对秒回退 |
| Claude OAuth | 主动usage及同身份被动头；仅共享seven_day，不随five_hour/Opus/Sonnet/Fable重置 |
| Kiro / Amazon Q | 条件接入，principal/region及两个rail隔离；主AGENTIC_REQUEST订阅base，trial/bonus不触发；只有next reset不倒推月起点 |
| Cursor OAuth | 已于2026-12-03退役，由Grok Build取代；分类仍为conditional（included plan billingCycle），不再新增绑定 |
| Copilot | 条件接入live internal-user有限premium allowance；沿用paid/free UTC日期解析；unlimited/缺reset/snapshot拒绝，不猜30天 |
| Kimi OAuth / API Key | 条件接入，两个rail分源；usage/seven_day归同一shared weekly，模型桶不触发 |
| GLM/Zhipu CN/Global | 条件接入；明确TOKENS_LIMIT/CREDIT_LIMIT和weekly unit/number；缺单位/多主桶拒绝，区域分源 |
| MiniMax CN/Global | 条件接入唯一general active weekly；相对单位毫秒；inactive/session-only不造周窗 |
| Volcengine | 条件接入AFPWeekly.ResetTime毫秒与Coding QuotaUsage weekly.ResetTimestamp秒；单位正反例，禁止最长/最晚启发式 |
| Grok OAuth | conditional未开放；billing/task/media字段不足以证明共享主桶，不借Console SSO rail结论 |
| Qoder | conditional未开放；expiresAt/nextResetAt/9999不独自证明个人/组织主桶，尚未新增status双源采集 |
| Antigravity / AGY | 已退役，历史记录保留 `profile_unsupported` 分类 |
| Gemini CLI | 已退役；分类保留conditional（multiple_quota_scopes），不再新增绑定 |
| CodeBuddy / Trae | conditional未开放；包到期/换序/频率恢复不触发，待证明稳定可续主桶 |
| Ollama Cloud / Cursor API Key（已退役） / DeepSeek Account | unsupported；activity/快照/余额不证明周期，不构造虚假Account |
| 普通Claude/Claude Auth/Codex/Gemini/OpenRouter/Bedrock/Nvidia/DeepSeek API | unsupported；按量/API key不套OAuth周期；typed Coding Plan按Family另判 |
| Bailian / Xiaomi MiMo typed Plan | unsupported；现有unavailable adapter，不用模型可用性/余额猜周期 |

延期项有误触发负例和拒绝原因；重新开放需要同rail的脱敏主桶/稳定主体/时间单位证据。Qoder研究仍受本会话无法正式加载TokenRouter project-doc的约束，未读取其业务源码。没有把未完成的统一内核改名为live_pending。

Codex WS当前只接受WHAM风格明确周窗，不声称覆盖全部真实WS schema。兑换 `reset_windows[{scope:"shared",limit_window_seconds:604800,reset:true}]` 仅是保守预留明确回执形状，尚无真实协议接受性证据；现有仅windows_reset数量的回执为unknown，fixture不能证明厂商支持新字段。

## 公共公告、调度与兑换

客户端只访问固定HTTPS codex-resets.com status/history，无身份头、禁止跳转；返回URL/文本从不发网或解释执行。status仅探测变化，事件来自严格history。接受executed regular的observed或白名单x_post作者thsottiaux；banked/scheduled/watch/未知source/type不触发。effectiveAt使用announced_at、basis=publicAnnouncement，是本地公告跟随规则，不是逐账号证明；仅影响启用本模式的Codex共享来源。

默认status60秒/history300秒，每页100/每轮10页、1MiB、10秒；独立ETag、Date/Age证据、query-bound缓存、持久cursor/high watermark与两天overlap。429尊重Retry-After；错误指数退避约10% jitter，上限一小时。status变化不打断history退避；304/旧200不刷新账号新鲜度；不加随机参数绕缓存。坏页/落盘失败不发布游标，可重放；到轮次上限保留continuation。

调度按实际启用来源去重，包含非active显式Codex绑定和Kimi，复用singleflight；当前每轮串行，全局并发1，最多60秒重扫，已知边界可提前唤醒。解绑/停用后下轮不调度，已发请求由提交fence拒绝旧结果；未声称可中途取消全部底层HTTP。

手动/自动兑换共用durable operation，发网前保存同一operation/request ID，401重试不换ID。明确主长窗回执与事件同提交；仅2xx/数量、超时、断连、落盘失败/崩溃为unknown，不换ID重复消费。confirmed后刷新失败只重试只读查询。unknown需人工审计，未提供自动重试消费或reconcile解锁接口。终点不变的站外重置（含0%→0%）没有可观测证据，仍不可保证发现，UI/本文均不作该承诺；终点已变且上游自报窗长的站外重置由推断起点检测推进，见“内核、身份与计量”。

## Router、API和两端UI

Router reader v2..v16（账号周期最低 v8），拼车市场最低 v5，站内 Token 市场新单需 v16。Server普通未协商payload保持v7，显式accountResetV1后才发v8字段。能力缓存绑定Router URL/installation、300秒过期；能力丢失不静默降级。

动态投影不纳入静态fingerprint/configRevision/generation。此版复用完整descriptor持久同步和ACK：Notify主动唤醒+30秒重放；不是独立dynamic envelope，也没有精确usageWatermark ACK。按stream→source/epoch→cycleSequence→cycleRevision/usageWatermark合并，合法校正可以下降，旧周期不靠max复活。新stream全量descriptor作为恢复握手，Share级retired stream落盘，删除/新增用户也不能复活旧流。

历史新增nullable started_at_ms/source/epoch/bucket；旧秒级行unknown，不乘1000冒充精确。账号quota只用Server权威，不重复相加Router本地历史。

### 投影状态、可选周期与后台刷新

投影能力 `accountResetCapability` 按以下顺序取值（`ShareStore::project_account_reset`）：

| 条件 | syncStatus | reason |
| --- | --- | --- |
| 当前周期终点已过（`endsAtMs <= now`）且尚未推进，账号尚未开始记录 | `stale` | `history_incomplete`（真正的阻断原因仍可见） |
| 当前周期终点已过且尚未推进，已开始记录 | `stale` | `cycle_expired` |
| 账号尚未开始记录，或账本损坏/周期内有未恢复的崩溃 | `initializing` | `history_incomplete` |
| 历史完整，但观测早于周期开始、超过5分钟或终点未知 | `stale` | 空 |
| 其余 | `ready` | 空 |

过期周期只改变展示状态，不放宽执行：准入仍要求完整历史生成的 `usageQuota`，历史不完整时有限额度照旧返回503。

预览接口 `preview_share_account_reset` 与周期投影采用同一口径。过期周期显示 `stale`，历史不完整时保留 `QUOTA_HISTORY_INCOMPLETE`，历史完整但已过期时显示 `cycle_expired`。容量通过 `ledgerHealth` 独立报告，预览及提交只在受影响的用户策略变更上返回 `QUOTA_LEDGER_CAPACITY_LIMIT`。

`supportedUserTokenPeriods` 在 Router 已协商 v8 时追加 `accountReset`，条件为任一：Share 已有启用中的 accountReset 用户（周期 stale 时仍可编辑这些用户，不被 Router 以周期不受支持拒绝）；或任一投影为 `ready`，或为历史完整的 `stale`（reason 为空）。`initializing` 与 `cycle_expired` 不新增该选项；新切换到 accountReset 的用户仍须通过 `validate_account_reset_configuration` 的来源、周期 CAS 与完整历史校验。

“是否在用 accountReset”分两种口径：准入、校验、后台刷新和可选周期只看启用中的 grant（`Share::uses_account_reset`）；契约序列化看全部 grant（`Share::serializes_account_reset_period`），因为已撤销的 grant 仍按原周期上线，旧 Router 会拒绝，Server 因此仍以 `ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED` 提前失败。

后台账号额度循环（最长 60 秒一轮）对在用账号周期的 Share 及用券后等待新截止的来源检查额度。慢速轮次也为尚无投影的启用中 Codex Share 初始化本地来源。已有普通策略的投影可从持久化观测更新。上游探测沿用冷却和退避。

Server invoke `preview_share_account_reset`、HTTP账号周期preview与控制 `/_ctl/preview_account_reset`、Router管理preview贯通。单人和批量编辑均逐人预览，市场合同只读。

保存账号周期配置或修改用量时，整体和逐用户的 `expectedAccountCycle` 必须与当前周期同流、同来源和 epoch、同桶、同 cycleId。起止时刻各允许相差至多 60 秒，结束时间必须同时已知或同时未知。仅 `cycleRevision` 变化可以保存。Client 按当前窗口重算用量并写入当前投影。换账号、重置或自然滚动后，须重新预览并确认用量。

换算票据绑定窗口 ID 和计量起点。新账号周期票据还签入实际窗口起点，起止沿用上述容差。未签入起点的旧票据仍要求修订号与终点完全一致。提交按当前窗口重新核对用量证据、价格和调整记录，保留原票据有效期。

| 错误码 | 行为 |
| --- | --- |
| ACCOUNT_RESET_UNSUPPORTED / INVALID_TOKEN_PERIOD_ANCHOR | 配置422，不自动改七日 |
| ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED | 配置409/运行503 |
| QUOTA_CYCLE_CONFLICT | 409 带当前只读周期和 previewRequired。Router 仅在同步保存且所有预期窗口均匹配时重发一次，其他情况交由用户核对 |
| ACCOUNT_RESET_NOT_READY / QUOTA_HISTORY_INCOMPLETE | 运行503，preview显示原因 |
| QUOTA_LEDGER_UNAVAILABLE / QUOTA_LEDGER_CAPACITY_LIMIT | 运行503，不放宽额度 |

## 存储、锁和恢复手册

JSON usage schema2兼容读schema1；journal仍版本1，归属随原record提交，snapshot含精简ledger。旧版严格读取器无法识别已写入等价观察版本的 `throughRevision`，使用 JSON 快照的环境同样需要在升级前备份。SQLite v1→v2追加独立migration/checksum，不改旧迁移；SQL已提交/旧marker幂等补齐，禁止重新导入旧JSON；高版本拒绝。replace详情不删精简账，shadow/activate/rollback export验证水位、metadata SHA256和规范化列。

quota跨域gate为 `workspace → share_quota_mutations → usage_persistence.gate → shares persistence gate`，存储锁仍按config→providers→accounts→usage→shares。外层reference/provider/lifecycle遵守各域顺序，不反向申请。backup/reload统一前缀 `backup_operations → reference_mutations → provider_commits → workspace → quota → config/accounts/usage/shares/ui persistence gates`，冻结writer/checkpoint后取一致截面，不能只复制未checkpoint主库。外部HTTP/等待/Router通知不持存储锁。

恢复覆盖前durable写独立account-reset-restore-fence.json，不进backup targets且manifest禁止覆盖。restore/startup/reload应用固定新stream、抬高coverage、intent/dispatched转unknown，设置redeemRecoveryRequired。恢复中断标quota degraded、清协商并尝试reload，不能沿用旧内存低用量放行。

运维边界：

1. 旧备份无法证明之后的真实消耗：coverage 抬到恢复时刻，此前未记录的用量按 0 计，owner 需按实际情况设置已消耗额度。
2. restore后暂停所有新用券；当前没有解除redeemRecoveryRequired的接口。不得删fence/operation/改JSON绕过，应另行审计并实现安全reconcile工具。
3. schema2/accountReset写入后不能直接换旧binary。首选能读新schema、关闭新入口的兼容版；回迁旧schema需另设计停服离线迁移，不删表/ledger或擅改sevenDays。
4. 未新增独立公共采集/周期推进运行开关。紧急操作可暂停相关Share，不能关记账；灰度入口开关/归档/reconcile工具为后续运维增量。

## 53项离线验收映射

以下是确定性fixture/存储/静态UI证据，不是生产验收。测试名可在对应源码搜索；“保守拒绝”属于本期预期结果。

| 编号 | 测试/证据入口 |
| --- | --- |
| C01 | codex_selects_explicit_weekly_independently_of_position_and_uses_relative_seconds；review/短窗负例 |
| C02 | token_period的calendar_windows_use_utc_boundaries、fixed_windows_are_anchored_and_half_open；Cursor原窗口 |
| C03 | quota_delayed_reset_baseline_correction_and_mode_roundtrip_preserve_real_usage |
| C04 | millisecond_boundary_and_late_completion_are_exact；exact_revisions_survive_detail_replacement_and_rollback |
| C05 | 同C04及HTTP/Cursor/WS开始时刻贯穿，晚结算不直接加当前周期 |
| C06 | quota_revision_permutations_and_supplemental_identity_are_exact；revisions_deduplicate_and_baseline_watermark_remains_rebuildable |
| C07 | boundary_correction_keeps_cycle_and_increments_revision；freshness不换cycle |
| C08 | delayed_event_is_idempotent_and_old_event_does_not_roll_back；quota_repeated_quarantined_correction_does_not_grow_history |
| C09 | unknown_end_is_open_and_does_not_repeat_resets_offline |
| C10 | 当前无recurring adapter，不开放连续外推；C09锁定保守行为，普通calendarMonth/ThirtyDays独立回归 |
| C11 | 精简账详情裁剪、修订合并、回滚、容量阈值、无损归档和备份重开测试，见 `quota/archive_tests.rs` |
| C12 | missing_history_or_different_identity_never_becomes_free_quota；秒级Router历史不进权威账 |
| C13 | C03及baseline watermark/revision测试；修正后两次U重算 |
| C14 | quota_old_cycle_and_mixed_batch_fail_atomically_and_reset_preserves_pause_and_total；409映射 |
| C15 | C03切出切回；Server normalize/export roundtrip，导入仅本地baseline |
| C16 | identity_fence_rejects_deleted_and_recreated_account_results；region/principal与既有workspace rebind回归 |
| C17 | quota_principals_are_separated_by_region_and_missing_identity_is_not_guessed；coding_plan_quota_waiter_revalidates_provider_generation_after_flight |
| C18 | C03多用户隔离；原Share并发/用户过期回归 |
| C19 | C14的pause/总预算，原认证/桶级cooldown fence回归，无新增解除路径 |
| C20 | revision排列、原Share in-flight并发回归；没有新增精确Token预留 |
| S01 | quota_shared_aliases_and_absolute_relative_bounds_are_strict |
| S02 | quota_unsupported_package_model_and_billing_fields_never_trigger；原Claude共享/模型桶回归 |
| S03 | 同上，Grok宽泛billing字段拒绝；主桶延期 |
| S04 | quota_kiro_q_base_and_cursor_included_windows_do_not_follow_packages_or_snapshots；region隔离 |
| S05 | 上述Cursor及quota_copilot_uses_only_finite_live_premium_allowance_and_real_reset，原paid/free日期fixture |
| S06 | quota_shared_aliases...；quota_coding_main_buckets_reject_guesses_and_keep_explicit_units |
| S07 | quota_coding_main_buckets...：MiniMax inactive/毫秒、Volc双schema单位正反例 |
| S08 | unsupported_package_model_and_billing负例：Qoder/CodeBuddy/Trae拒绝 |
| S09 | 同上及25 Provider分类；不开放跨组，summary采集延期 |
| S10 | 同上及20 typed Profile分类；不构造虚假Account |
| S11 | public page ingest+apply_reset+C03重算，事件不依赖利用率下降 |
| S12 | strict_executed_schema_does_not_interpret_text_urls_or_forecasts；banked不入事件 |
| S13 | public_quota_catchup_resumes_after_restart_and_bad_page_keeps_cursor；mock提交失败重放 |
| S14 | public_quota_history_etag_pagination_and_status_are_independent；status退避与HTTP429/304/旧200/redirect/body限制 |
| S15 | quota_redeem_unknown_confirmed_and_duplicate_receipts_are_durable；预留明确主桶回执正反例 |
| S16 | 同上、原401同requestId回归、restore fence阻止重消费 |
| S17 | referenced扫描/去重与原singleflight回归；非active显式绑定/Kimi被纳入，停用后下轮取消 |
| S18 | 同边界新观测只更新freshness；UI/本文说明不可观测重置 |
| R01 | usage journal replay/compaction、精简revision/跨详情与JSON重启 |
| R02 | quota_schema_marker_crash_recovers_each_authority_without_reimport |
| R03 | schema v1→v2幂等、高版本/旧checksum篡改拒绝 |
| R04 | exact_revisions_survive_detail_replacement_and_rollback；activate/load/export |
| R05 | failed_compaction_keeps_live_state_and_journal_authoritative；pending crash/metadata/中间revision篡改/mock持久失败 |
| R06 | 同单元提交失败不发布、原usage persistence reconcile、准入按最新水位重算 |
| R07 | quota_backup_and_reload_share_one_gate_order；quota_restore_fence_survives_old_backup_replay_and_is_idempotent |
| R08 | Router share_contract_v8_keeps_v6_v7_compatible_and_rejects_future_versions；v8字段/显式能力门禁 |
| R09 | Router quota_projection_orders_cycles_watermarks_and_accepts_downward_correction |
| R10 | 同上；quota_source_handoff_requires_config_revision_and_null_view_stays_pending |
| R11 | 动态fingerprint不dirty、descriptor去重/重复全量/恢复握手；复用ACK而非精确quota ACK |
| R12 | 0088 nullable精度迁移；账号不从本地历史推导，普通quota回归 |
| R13 | 双端roundtrip/冻结cycle/域批量原子CAS；quota_control_conflict_keeps_409_and_only_recoverable_fields |
| R14 | 双端动态quota不dirty、市场只读和六种普通周期回归 |
| R15 | fixed origin无auth、10秒/1MiB/100条/10页、非法cursor/循环/未来事件/URL不执行 |

证据分层为纯域/来源fixture、JSON/SQLite恢复、fake HTTP采集、Router内存SQLite同步、静态UI测试。Router 双入口有独立的本地浏览器用例，真实厂商操作另行验收；完整双进程长时间断网混沌演练未作为已完成证据，关键旧流/丢包重放/回退用确定性测试覆盖。

## 整体review与验证

2026-12 生产事故与修复记录：us 区域一 OpenAI OAuth Share 的上游账号在已知边界前约 4.8 天发生站外提前重置，新观测终点（Dec 21 23:30 UTC）被终点修正分支当作同周期修正吞并，cycleSequence 未推进；倒计时（由终点驱动）正常重置，掩盖了计量窗口从未推进的事实，买家约 195.5M 重置前 Token 继续计入。根因为 `observe()` 上游推进分支只接受显式 `startsAtMs`，而 Codex 观测从不携带显式起点，该分支对 Codex 实为死代码。修复见“内核、身份与计量”的推断起点检测；上线后无需数据迁移，下一帧观测即自愈推进（推断起点超出旧周期起点 2.2 天，远大于容差），重置前用量按既有“延迟发现边界后回算”语义自然出窗。Router 侧新增低噪声防御告警：同 cycleSequence 下窗口终点前移超过一小时记 warning（log-only，不影响执行），合法修正为秒/分钟级，None→Some 的初次边界发现不触发。回归证据：`early_offsite_reset_advances_the_cycle_on_inferred_window_start`（事故回放）、`inferred_start_inside_tolerance_never_advances_but_beyond_it_always_does`（容差边界）、`natural_boundary_reset_does_not_double_advance_on_inferred_start`、`explicit_window_start_advances_without_tolerance`、`redeemed_week_drops_old_deadline_corrects_receipt_time_and_survives_late_observations`（兑换噪声与 provisional 精制）。

已修复：freshness动态修订、重复隔离修正膨胀、旧流跨用户复活、未接受descriptor提前发布stream、401后被动观测缺失、恢复中断旧内存、backup/reload锁反序、导入信外部baseline、批量冻结cycle被后台覆盖、Router丢周期409、旧版本/表数测试断言。运行时503保留各自稳定错误码，不再泛化为无可用供应商；公共采集使用统一直连客户端，不继承系统代理。Clippy发现的8项静态检查问题已修复并通过复跑。完整静态检查另发现Phase 0审计清单的3条源码SHA256过期，已通过原生成器更新并审查diff；未变更断言或兼容策略，相关6项单测复跑通过。

2026-10-26离线验证记录：

| 范围 / 命令 | 实际结果 |
| --- | --- |
| Server `cargo test --quiet`（RUST_MIN_STACK=67108864） | 3,685库测试、124 API测试、2项集成测试通过，0失败；另1项ignored未计为通过。已覆盖最终直连客户端改动 |
| Router `cargo test` | 1,503通过、0失败；后续仅文档变更，未重复耗时全量运行 |
| 两仓 `cargo check` / 格式检查 | 通过；Router已有dead_code警告不属于本期变更 |
| Server `cargo clippy --all-targets -- -D warnings` | 通过，无新增静态告警 |
| Server完整 `scripts/static-checks.sh` | 退出0；1,896项审计单测、13项smoke脚本单测、全部后续契约/边界/前端/文档检查通过 |
| Server Web typecheck / Vitest | 通过；41文件230测试通过 |
| Router Web typecheck / share-settings / share-email-usage | 通过；13+3测试通过 |
| Server Web `WEB_DIST_DIR=临时目录 npm --prefix web-src run build` | 通过；存在Vite大chunk提示，无构建错误；未覆盖已跟踪产物 |
| Provider coverage / UI matrix / runtime contract | 通过；25 ProviderType、82 Profiles，244 commands |
| docs index / 产品和Web边界 / SQLite契约 / i18n | 通过；文档49文件142链接，i18n无missing |
| 临时目录 `scripts/smoke/smoke-local.sh` | 退出0；本地health/version、初始化、登录、dummy Provider和普通Share通过，无真实上游 |
| 两仓 `git diff --check` | 通过 |
| 离线 `scripts/release-readiness.sh` | 退出1、not-ready，原因见下节；不以测试单独通过覆盖发布结论 |

完整静态日志保存在下述临时证据目录的`static-checks.log`。脚本内的real-harness测试为隔离fixture/mock服务回归，不是供应商真实验收。

已知保守边界为上述供应商门槛、无无限recurrence、unknown回执、恢复reconcile工具、精确quota ACK、归档索引长期增长及大规模性能优化。本期不部署、不读真实账号、不消费真实券；提交推送按用户另行授权执行。不得将条件/不支持供应商或尚未运行的检查标为真实通过。

## 发布门禁与交付边界

离线release-readiness已经执行，退出码1、decision=not-ready，不能写成发布通过。`RUN_TESTS=0`只表示该脚本没有重复执行测试；本期功能测试结果另行记录。真实输入缺失和未部署也分别保留，不归并为功能实现失败或虚构真实通过。

账号周期所需的审计版本断言为Server普通v7/显式v8扩展、Router v8 reader。当时另有3处旧Token Market审计规则与Router基线不一致；Token Market已退役，这些规则不再适用。完整发布门禁通过前不声称release-ready。

本地证据目录为`/tmp/tokenswitch-account-reset-verify.bQ9Mx0`，包含隔离smoke输出、offline-readiness.json、static-checks.log和Server前端构建。目录不含真实供应商输入；smoke日志含仅用于该临时目录的dummy登录令牌，不作为公开附件或提交材料。Server发布流程会从web-src重新构建资源，本轮没有覆盖已跟踪web-dist；Router未执行完整Next构建、浏览器或部署验收。

## Claude OAuth 手动重置与计量

Claude 重置操作有独立的持久化回执。上游确认消费与 Share 计量开启新周期分别记录为 `outcome` 和 `cycleAdvanced`。既有自然周窗口的处理保持不变。

默认 `TOKENSWITCH_CLAUDE_WEEKLY_RESET_CYCLE=0`。如部署方已经核实共享周窗口的回执，可显式设为 `1`。仅当预检权益包含 `seven_day`、上游明确返回 `result=reset` 且 `cleared` 包含该窗口、身份和来源仍匹配且当前周期未越过自然边界时，才会以收到确认的时刻为界更新关联的按账号计量 Share。原自然周到期时间保持不变。保存回执、应用计量事件和重新投影使用同一事务。重读回执不再次切账。

仅清除 5 小时、Fable、Opus 或 Sonnet 窗口、余额下降、周期到期、账号换绑、拒绝和结果未知都不会据此触发手动切账。此开关不授予自动消费权限。
