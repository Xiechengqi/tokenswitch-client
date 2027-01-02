# Client 自适应资源管理与 Alpine 最低规格验收

> 状态 **权威文档**。资源管理默认生效，适用于所有 Linux 部署。1 vCPU、128 MiB、无交换空间是验证目标。长期最低规格、磁盘容量和可承接的 App 组合仍待验收。

## 适用范围

从独立 Client、少量帐号、一条串行文本流开始。只在隔离环境试用。不要将 Router、数据库服务、构建任务或容器管理面一起计入这台小机的预算。模型目录、首次价格同步、凭据校验、完整性扫描和内核占用都会改变实际余量。多路推理、大工具参数、长上下文、图片、视频、复杂转码与真实 OAuth 刷新没有整机全矩阵保证。

安装时无需选择运行档。构建机按项目流程准备 Web 产物、Rust musl target、Zig 和 cargo-zigbuild，目标机只使用预构建文件。以下命令针对 x86_64。

```sh
cargo +stable zigbuild --locked --release \
  --target x86_64-unknown-linux-musl --bin tokenswitch-client
sha256sum target/x86_64-unknown-linux-musl/release/tokenswitch-client
```

标准 release 使用完整链接时优化（Fat LTO）和一个代码生成单元，保留 Web 与 Provider。链接阶段需要额外的构建机内存。`--profile alpine` 仍可供旧构建脚本使用。旧环境变量 `TOKENSWITCH_RESOURCE_PROFILE` 不参与启动、路由或准入，升级时可移除。

## 容量如何计算

Client 在启动时取 CPU 可用并行度、cgroup CPU 配额和手动上限的较小值。内存以系统 `MemTotal`、各级 cgroup 可见的硬上限和 `memory.high`、手动上限中的最小值计算。v1 支持常用的 memory 与 cpu 挂载，v2 逐层检查当前组及祖先。没有可用的内存总量时按 256 MiB 估算启动容量。物理机、容器与虚拟机都采用相同规则。来宾内核可见内存可能小于标称容量。

以下是按**实际可见容量**估算的启动上限，假定没有额外配置。小请求的在途数量受可用工作内存、每个工作线程最多 16 个请求和手动上限约束。正文越大预留越多，未知长度按生效上限预留。在途上限不代表任意大小的请求都能同时完成。正文还取本地配置和 Router 声明的较小值。

| 可见内存 | 可用 CPU | 工作线程 | 在途推理 | 正文容量上限 | 单请求逻辑预算 | 进程逻辑预算 |
| --- | --- | --- | --- | --- | --- | --- |
| 128 MiB | 1 | 1 | 1 | 1 MiB | 12 MiB | 24 MiB |
| 256 MiB | 1 | 1 | 16 | 5 MiB | 24 MiB | 72 MiB |
| 512 MiB | 2 | 2 | 32 | 13 MiB | 50 MiB | 168 MiB |
| 1 GiB | 2 | 2 | 32 | 29 MiB | 101 MiB | 360 MiB |
| 2 GiB | 4 | 4 | 64 | 61 MiB | 204 MiB | 744 MiB |

`TOKENSWITCH_MEMORY_LIMIT_MB`、`TOKENSWITCH_MAX_WORKERS` 和 `TOKENSWITCH_MAX_INFLIGHT` 可进一步收紧容量、工作线程和在途请求数。空值会启用自动计算，非空值必须为正整数。`TOKENSWITCH_PROCESS_MEMORY_BUDGET_MB=0` 使用自动预算，正值可收紧父预算。详见[配置](configuration.md)。工作线程和队列的最大容量在启动时确定。运行中收紧 cgroup 配额或缩小可用 CPU 集合（cpuset）后，下一轮按需采样会收紧新请求准入，已接纳的请求可以继续完成。限制放宽后容量最多恢复到启动上限。`tokenswitch_resource_workers` 表示当前用于计算准入的并行度，实际工作线程数在启动时固定。

内存和通道充足时，Router 可以复用 HTTP/1 连接。SSH 在接纳新通道时根据共享预算和通道总数确定每个通道的积压字节上限。当空闲通道不足或内存紧张时，释放已结束的 HTTP/1 连接，保留未结束的流。

### Client Web 与控制台

每个已认证的控制台窗口共享一条业务事件流。终端和升级进度按各自的权限单独建流。设置页面使用当前工作区的配置路径，先读实际设置，确认后加载相应区块。读取失败可重试，未确认的默认值不可写回。编辑期间遇到另一份服务器设置时保留草稿并暂停保存。

Web 活动通道启动上限为 `min(32, control + 4)`。最低分配包含两个短请求、两条业务事件流、一个终端或升级流、一次签名探测。剩余名额依次分配给短请求、短请求、事件、终端或升级，循环至上限。限制适用于所有 Linux 安装。内存压力下先缩小新请求容量，已有流可以完成。通道积压同时受逐通道和 Web 总字节预算约束，增加通道数不会放宽原 Web 积压预算。密码、推理、数据库和 Share 的工作预算各自保持独立。

| 有效内存 | Web 活动桥 | 短请求和控制 | 事件 | 终端或升级 | 探测 |
|---|---:|---:|---:|---:|---:|
| 128 MiB | 6 | 2 | 2 | 1 | 1 |
| 256 MiB | 7 | 3 | 2 | 1 | 1 |
| 512 MiB | 9 | 4 | 3 | 1 | 1 |
| 1 GiB | 13 | 6 | 4 | 2 | 1 |
| 2 GiB | 21 | 10 | 6 | 4 | 1 |

建议先升级 Router，再升级 Client。新版 Router 从已签名健康检查学习 Web 容量，按物理安装实例调度并保护探测。旧版 Router 或未上报容量的 Client 仍有突发过载风险。遇到 `429 client_web_busy`，检查额外控制台、终端和升级流，按 `Retry-After` 恢复只读操作。已提交的写入和结果未知的操作需要先确认状态。对照 `tokenswitch_tunnel_channels`、`tokenswitch_tunnel_rejections_total` 的 `lane` 标签、`tokenswitch_client_web_queued_bytes` 和 `tokenswitch_tunnel_close_seconds` 区分通道等待、积压、慢关闭和传输错误。

## 最小容量下的行为

下表对应可见内存不超过 128 MiB 且没有人工收紧的情况。实际可用内存和压力决定当时能否接纳工作。

| 对象 | 运行限制 | 对调用方的影响 |
| --- | --- | --- |
| 推理 | 1 个网络工作线程，同一时刻 1 个受控推理。SSE 响应和升级成功的 WebSocket 持有许可 | 超出容量返回 503。已送达上游、结果未知的请求须先对账，避免重复发起 |
| 正文 | 普通、图片、媒体档最高均为 1 MiB，Router 声明更小时取小值。没有声明也生效。V2 正文读取限时 15 秒 | 超限 413，超时 408。限制包含 JSON 包装，压缩体和转码还受后续预算约束 |
| 请求及缓存 | 接入内存计量的单请求生命周期最多 12 MiB，进程共享保留字节最多 24 MiB，更低的既有上限有效。Responses 和通用 JSON 流解码、终止检测的事件上限降至 256 KiB | 这些数值约束已接入的持有者。分配器、TLS、SQLite、线程栈、文件页与部分 Provider 专用解码还有独立成本 |
| 运算调度 | 瞬时工作量按 20 份调度，推理用 12，查询和可延后任务各用 4，密码和大维护任务独占。调度估计与保留字节预算不可相加 | Linux 可用量、cgroup 工作集与压力决定能否新增工作。同池已承诺的工作合计后另留 16 MiB |
| 管理与认证 | 密码哈希成本保持不变，阻塞线程串行执行。以此容量启动时只允许一人等待，最长 1.5 秒。签名的健康、日志拉取和运行状态 GET 单独限为两路，无正文 | 已登录用户可继续访问控制接口。存量 Argon2 内存参数向上取整后再加 1 MiB，超过工作池容量时会拒绝高成本认证，需在较大维护机处理，勿降低密码成本 |
| SSH | Client Web 有 6 个活动桥和 1 个等待位，Share 独立保留 2 个活动桥和 1 个等待位。排队最多 200 毫秒，首字节 10 秒，之后空闲 660 秒，长于 Router 等待非流式回答首字节的 600 秒 | Router 的 HTTP/1.x 业务、控制和内部探测响应结束后关闭单个连接，避免空闲连接占满桥。保持 SSH 会话、完整流、101 升级、HTTP/2 和本地管理连接复用。通道过载仍可能无法返回 HTTP 状态 |
| 历史及看板 | 近期缓存上限 128 条或估算 512 KiB，压力下减半。一个 SQLite 小查询可与一次报表扫描并行。八个看板响应名额，首个请求等 20 毫秒，等待扫描名额期间继续合并报表 | 全量数据仍由 SQLite 持久化。保留各自权限、筛选及游标。过载返回 503，慢读期间持续持有名额 |
| 价格表 | 直接按类型解析，在同一份价格表中共享内容完全相同的模型价格，边序列化边计算规范摘要。只缓存最近安装或加载的一份解析表，已有请求继续持有自己的修订。已覆盖的模型不额外加载待生效表，切换或回读其他修订时从 SQLite 按需校验。大于 64 KiB 的完整响应在取得维护许可后解析 | 检查安装身份、修订哈希和不可变性，提交后再确认。忙时等后续心跳重试，必须核查价格版本已确认和激活 |
| 用量确认 | Client 主动补发和手动重试共用一个执行位，每次最多 16 条，满批后至少间隔 200 毫秒，压力下间隔 250 毫秒。所有记录已终结且 ACK 逐项匹配时，单条和多条确认都走 SQLite 条件更新。按请求 ID、修订号和当前未确认状态重新检查，只更新投递字段和摘要 | 同步中或满批间隔内手动重试返回 503 和 `tokenswitch_log_sync_busy`。过时的 ACK 无法覆盖后续修订。整页失败回滚。部分确认、在途交易和旧文件存储继续单条处理。Router 主动拉取按独立游标分页 |
| 日志与后台 | 普通日志每行最多 4 KiB。环与落盘队列合计约 512 KiB 逻辑预算，压力下可丢普通日志。周期备份和可延期健康探测共享执行窗口 | 审计日志独立持久化。保留必要同步、撤销与确认，版本查询等待网络不占用密码计算许可 |

先从 `/metrics` 查看 `tokenswitch_resource_effective_memory_bytes`、`tokenswitch_resource_workers`、`tokenswitch_resource_inflight_limit`、`tokenswitch_resource_body_limit_bytes` 和 `tokenswitch_resource_working_budget_bytes`。继续观测 `tokenswitch_edge_active`、`tokenswitch_edge_rejected_total`、`tokenswitch_edge_pressure_deferrals_total`、`tokenswitch_edge_headroom_bytes`、`tokenswitch_edge_memory_full_avg60` 和 `tokenswitch_edge_tunnel_rejections_total`。同步检查 `/proc/meminfo`、进程的 RssAnon、VmHWM、VmSwap、cgroup 事件及内核 OOM 记录。LXC 的虚拟 MemAvailable、同组交换量与独立内核整机读数各有口径。`/ready` 只证明本地就绪，还需经 Router 完成一次签名请求和逐笔确认。

### Gemini 原生流式计量

Router 分享路径收到 Gemini 结束帧就会关闭转发。公开 API Key 和自定义 Gemini 原生接口可能在结束帧之后单独报告用量。Client 继续实时发送之前的完整事件，暂存从首个结束帧开始的字节，到上游结束并完成用量结算后才返回暂存部分。直连调用仍即时收到原生事件。上游迟迟不结束时，分享调用看到结束帧的时间会推迟，原有流超时仍生效。

暂存与未成帧数据共用已有的计量缓冲区。末尾总长最多为两个事件上限加 8 字节，事件上限 256 KiB 时为 524,296 字节。超限或同一候选出现冲突内容会产生流错误。已交付正文后应核对流终态和账本，HTTP 200 本身不足以确认成功。Router 仍只向下游交付截至其识别的首个结束帧的字节，之后的候选或引用不会因此变得可见。验证时需包含末帧携带用量、用量另帧晚到、提前取消、重启和逐笔确认。

### 流式失败与核账

HTTP 头已发出后，若转发层同时报告明确的流失败和 4xx 或 5xx 终态，审计与用量收尾应沿用这个错误。范围包括转换、协议、内存容量、上游、传输和超时。下游收到错误帧即关闭也要保留失败。单独的旧尝试错误码不得覆盖本次成功，正常取消与明确的 Provider 专用错误仍走既有处理。

上游未报告输出量时，本地可记录空值，当前分享日志协议使用无符号整数，导出会写 0。核账要分别保存本地原值、传输值、用量状态、流终态、修订号及 ACK。特别是 `parse_error`，即使同步完成，也不能据此断言实际输出为零或将其记作正常成功交易。

### 从旧版本升级历史库

停机升级前先保存匹配备份。已提交的 v14 库可供同版本结构的旧程序回滚使用。首次启动缺少恢复水位时，Client 一次性读取历史投影和未归档账项，后续启动复用同代次的水位和待处理请求 ID。已有 v14 库缺少可选统计索引或时间例外索引时沿用兼容查询，启动时无需补建。新建库或从更早版本迁移时，还要预留建索引、排序和 WAL 的空间。

就绪 3 分钟后，后台只读检查线上库，按页核对历史、按表检查结构和外键，最后在同一读事务内核对账本。无需预留整库副本空间。读事务可能推迟 WAL 回卷，单段 WAL 增长达到 64 MiB 或资源紧张时暂停，按 5 至 60 分钟的递增间隔重试。检查通过后 7 天内跳过。若 `/health` 出现 `databaseIntegrityWarning` 或网页「备份与恢复」提示损坏，先保留现场并用已验证的备份恢复，再重启 Client。下次启动会同步检查，未修复的损坏将阻止加载。

v13 开始所有 Linux 节点都自动压缩较老的用量。在可见内存 128 MiB、磁盘空间充足时，默认未压缩目标为 7 天、6,144 条、16 MiB，任一先达到即可触发。未确认交易等受保护记录可以使实际值更高。32 天详情窗口和永久计量不变。原有库可能仅增加可复用页，仍须预留 WAL、索引和备份的空间。v12 程序不能直接打开 v13 库。详见[自动整理用量历史](../architecture/storage.md#自动整理用量历史)。

### 监控统计的内存边界

Prometheus 的延迟、字节数等摘要在记录时聚合。每个标签组合保留三个 20 秒时间段。每段最多存 256 个原始值，超出后转为有界 DDSketch。窗口内所有样本都未超过分段限制时直接计算分位数，有高密度分段时按 0.5% 的相对精度参数合并估算，最多 2,304 个桶。极端跨度超出桶范围时低端精度可能下降。累计次数与总和不随窗口过期。保持原有指标名称、标签、七个分位点和计数格式。业务用量和账本独立于监控统计。

## 判断停顿与拒绝原因

对 503 先按时间对齐上游请求、响应错误码、控制与隧道计数器。若 `tokenswitch_edge_pressure_deferrals_total{work="inference"}` 增加，检查内存余量和 PSI。若 `tokenswitch_edge_tunnel_rejections_total` 增加，区分活动通道已满、排队超时和积压字节超限。缺少上游结果时先查本地交易和 Router 的确认状态，切勿盲目重放推理。

采样按需执行，通常复用最近 250 毫秒的数据。可用量取主机与各级受限组的最小余量。估算 cgroup 可用量时，只计入扣除脏页与回写页后的非活跃文件缓存。三项计数必须齐全且来自同一层级，否则只计算限额内未使用的空间。检查覆盖同一工作池已承诺的内存，再留出系统余量。PSI 内存 full 的 avg60 从 1% 上升至 5% 时，额外余量从 0 线性增加到 8 MiB，之后维持 8 MiB。短缺后恢复再增加 4 MiB。最近一次实质短缺后，密码任务经过 200 毫秒、其他任务经过 60 秒且 avg60 低于 5% 时，取消这 4 MiB 恢复余量。未达到额外余量不会延长冷却。

密码验证读取已存 Argon2 参数，以原参数与库默认值的较大者预留内存。默认成本对应 20 MiB 工作量，通常需要至少 36 MiB 可用内存。等待队列的长度上限在启动时确定。有空闲工作线程和足够预算时，多名登录者可同时检查可用资源并启动哈希，不占用等待名额。无法立即执行时先释放预留，再按序排队。队列中只有首位可以在重试期间持有工作线程名额和内存预算，避免缩容后相互阻塞。已在等待的请求优先获得资源。排队和重新采样共用 1.5 秒时限。已启动的计算即使调用方断开也持有许可直到计算结束。持续压力下允许拒绝新请求，禁止降低哈希成本。

在独立来宾机记录系统盘实际设备、预读、整机内存和 PSI。下面的 `vda` 只适用于系统盘确为该设备的环境。容器可能看到宿主机的设备，勿在共享环境调整块设备参数。

```sh
cat /sys/block/vda/queue/read_ahead_kb
grep -E 'MemTotal|MemAvailable|SwapTotal' /proc/meminfo
cat /proc/pressure/memory
```

虚拟盘预读过大时，即使匿名页不多，文件页反复换入也会影响延迟。用同一份独立镜像和交易序列对照默认值、16 和 128 KiB，记录实际盘速与启动时长。按相邻 60 秒的 `full total` 微秒差除以实际间隔微秒数计算停顿比例。内核 `avg60` 是平滑值，资源调度会读取它，验收另算滑动窗口。Client 和安装器均不自动修改全局预读。内存盘支持的虚拟盘结果需要在目标云盘重新验证。

## 安装、停机维护与回退

在独立 Alpine/OpenRC 系统上准备 BusyBox、CA、准确时钟、可用 DNS、`flock` 和持久磁盘。保留 `install.sh`、`deploy/alpine/install.sh` 与 `deploy/alpine/tokenswitch-client` 的相对路径。使用 root，Client 资产放在独立文件，摘要从可信发布渠道单独核对。新安装一律使用 `--no-password`，不读取标准输入。启动后打开 Client URL，在 Router 主站验证邮箱。下面用环境变量表示测试 Router、归属邮箱、路径与预期小写 SHA-256。

```sh
sh ./install.sh --alpine install "$ASSET" "$EXPECTED_SHA256" "$ROUTER_HTTPS" "$OWNER_EMAIL" --no-password
rc-service tokenswitch-client status
wget -qO- http://127.0.0.1:15721/ready
```

服务使用 `tokenswitch` 低权限帐号、`/var/lib/tokenswitch-client` 私有目录、回环监听和 OpenRC 守护。安装工具拒绝未知服务文件及停机锁。升级时仅自动迁移与已知旧版校验值完全匹配的 OpenRC 服务文件。旧入口 `--alpine-128` 继续兼容。重复安装同一资产不会重置凭据。`--offline` 仅供隔离的 `http://127.0.0.1:9` 夹具使用。该低权限用户不能替换 root 所有的二进制，升级走停服维护。

安装后请验证管理员能从 Router 登录并进入控制台。旧版在继承 `umask 077` 时可能创建仅 root 可访问的 cgroup 目录。即使 `/ready` 正常，服务用户也可能读不到内存限制，出现登录返回 503、`tokenswitch_resource_effective_memory_bytes` 仅为 1 MiB 的情况。新版服务脚本让 OpenRC 在创建目录时使用 `066`，使服务用户能按路径读取限额。Client 进程仍使用 `077`，数据目录仍为 `0700`。不要放宽数据目录或凭据权限。

已安装旧版时，按下列停服升级步骤应用匹配的服务脚本。相同二进制和摘要也可用于仅升级脚本。重复执行安装不会替换不同的服务文件或重启运行中的进程。若使用自定义服务文件，请先核对本机差异。确认 `tokenswitch` 用户能读取所属 cgroup 的内存限额，再验证登录和交易。

1. 先暂停新单，等流、交易、待确认修订和维护任务收敛，保存并验证数据与旧资产的匹配备份。默认保留 3 份自动备份，恢复前和其他程序创建的备份合计另留 3 份。手动备份和改过名的备份不会自动删除，按实际数量另算。盘上预算还要覆盖现有数据库、WAL、审计、新备份暂存、恢复前安全备份、回退及至少七天实际增长。安装脚本的资产空间预检只覆盖该次复制及小额余量。
2. 执行 `rc-service tokenswitch-client stop`，确认没有其他进程持有数据目录。运行 `sh ./install.sh --alpine upgrade "$NEXT_ASSET" "$NEXT_SHA256"`。工具验证摘要、空闲内存、服务状态、启动契约，保留 `/usr/local/bin/tokenswitch-client.rollback.<旧摘要>`，替换后验证就绪。
   - 安装器在初始化前检查已配置目录中的 `server-store.sqlite3`。已有非空数据库时，本机就绪等待上限为 360 秒，新装空库为 60 秒。按系统启动后的单调时间计，前置校验和复制另计。这是维护超时，独立于正常就绪验收。慢盘上首次建立恢复水位、实际迁移或损坏告警后的同步全检可能需要更长时间。
   - 若等待超时，安装器仅停止本次启动的服务并移出默认运行级别。对已经运行的同一版本重复安装时，就绪失败会返回错误，保留原进程。先检查 `startup-state.json`、OpenRC 状态、磁盘和备份。未完成健康与对账检查前不要恢复新单。
3. 对账失败或服务未就绪时保持停服，保留诊断信息。检查 schema、身份、最新凭据、精确额度和未确认记录后再选择已验证的兼容资产。回滚使用同一停服升级命令和旧摘要。禁止强行降级不兼容数据库，禁止在小机直接放开并发。
4. Router 远程停机后由本机所有者显式运行 `tokenswitch-client --config-dir /var/lib/tokenswitch-client resume --no-start`，确认原实例已停，再由 `rc-update add tokenswitch-client default` 和 `rc-service tokenswitch-client start` 接管。不要手工删除停机锁或备份恢复标记。

## 隔离复验

在构建机执行 `cargo +stable zigbuild --locked --release --target x86_64-unknown-linux-musl --example alpine-probe`。将生成的示例程序命名为 `probe`，将基线和候选分别命名为 `base`、`candidate`。把这三个可执行文件、`scripts/bench/alpine/seed.py` 和 `run.sh` 放到新的私有试验目录，禁止复制真实配置。以下命令要求允许创建网络命名空间的 Linux 环境。

```sh
umask 077
unshare -n sh -ec 'ip link set lo up; python3 seed.py'
sh run.sh candidate boundary sample
sh run.sh candidate login auth
sh run.sh candidate steady rate 900 1000
SAMPLE_MS=1000 sh run.sh candidate standby idle 86400
```

`run.sh` 记录制品摘要和 Client 公布的启动上限。`auth` 专测单并发、20 MiB 工作池的超载保护。每次创建新目录，启动独立回环网络中的计数上游和 Client。用 `FIXTURE` 可选择已准备的合成历史目录。脚本结束后会重启并复核首屏 ID 集合与总数。结果目录还含测试凭据与原始日志，只输出经审查的 CSV 和 JSONL。用仓库中的 `python3 -B scripts/bench/alpine/summary.py <结果根目录>` 汇总，`python3 -B scripts/bench/alpine/test_summary.py` 检查异常样本。另运行 `python3 -B scripts/bench/alpine/test_installer.py` 检查已有大库的慢启动、受控超时与复装时的进程保护。预期 413 和容量 503 单列。计数上游只能证明直连测试的行为。

在 `rate` 场景中，探针按计划发满指定笔数。每次发起 HTTP 请求时读取单调时钟，汇总按从零开始的半开区间统计。比如每秒一笔时，2.1 秒和 2.8 秒发出的两笔只覆盖第 2 个时隙。查看 `rate.slots`、`interval_ms` 和 `sent` 核对计划与实发数，`missed_slots` 表示窗口内没有发起请求的时隙数，`extra_in_slots` 表示同一时隙内的额外请求数，`after_window` 表示计划窗口结束后才发起的笔数。后两类都不能补回空时隙。旧测量缺少发起时间时仍可核账，但不能据此证明速率达标。夹具根目录可以指向一个合成数据目录，复制后的数据树内禁止符号链接，避免写回原始夹具。

资源采样与结束事件共用单调时钟。汇总会检查开始至首条采样、相邻采样、末条采样至探针结束这三类间隔。每个超过两倍采样周期且超过 100 毫秒的间隔记一次缺口。查看 `gap_max_ms`、`missing_telemetry` 和 `monitor_gaps`。旧数据缺少结束时间时，仍能报告已观察到的异常，完整缺口数为 `null`，不能证明全程无缺口。

### 经 Router 复验控制台

`scripts/bench/alpine/client_web.py` 需要 Linux、Python 3.10 或以上及两个已构建的二进制。浏览器路径还需要 Python Playwright、Chrome 和内置 Dashboard 的 Router。脚本只允许在仅有回环网络的独立环境里以普通用户运行。以下示例在 Client 仓库下执行，先把两端制品放到测试用户可读、可执行的路径。由测试主机管理员创建私有挂载和网络命名空间，退出后自动释放。脚本每次创建临时 HOME、合成用户和独立数据库，打印制品摘要，退出时停止进程并删除测试数据。

```sh
unshare --mount --net bash -eu <<'SH'
mount --make-rprivate /
ip link set lo up
hosts=$(mktemp)
trap 'rm -f "$hosts"' EXIT
echo '127.0.0.1 localhost nodeabc.localhost' > "$hosts"
chmod 644 "$hosts"
mount --bind "$hosts" /etc/hosts
run_web_check() {
  runuser -u nobody -- env -i PATH=/usr/local/bin:/usr/bin:/bin LC_ALL=C.UTF-8 \
    python3 -B scripts/bench/alpine/client_web.py /opt/test/tokenswitch-router /opt/test/tokenswitch-client "$@"
}
run_web_check --memory 128 --rounds 100 --interval 3.05 --terminal
run_web_check --memory 128 --chrome /usr/bin/google-chrome --cold 30 --clicks 100 --inject-busy
SH
```

第一条测试经实际 SSH 隧道执行密码登录和 0、1、2 条事件流下的六路并发，最后一组可同时持有终端并调整窗口大小。第二条从 Router 登录后点击控制台，禁用缓存并重新加载嵌入文档，检查真实响应、事件数和设置内容。可选参数 `--inject-busy` 在正常样本结束后单独注入 429，验证设置无法写回、版本查询不会触发错误回退，重试后可以恢复。分别替换为 256、512、1024、2048 MiB 重复。脚本的 `--memory` 仅设置 Client 资源上限。正式硬件验收还要在独立 Client cgroup 或测试机上限制 CPU、物理内存和 swap，采集 OOM、压力、CPU 和吞吐。回环结果不代表跨区、真实交易或长稳验收。

## 最低规格发布条件

在 `scripts/release-readiness.sh` 中用 `REQUIRE_ALPINE_128=1` 请求最低规格验收，指定 `ALPINE_128_EVIDENCE` 为报告路径，`ALPINE_128_BINARY` 为候选程序路径。提供任一路径也会触发检查。缺少文件、程序摘要不符或使用旧运行档证据都会阻止通过。报告须声明 `resource_policy` 为 `adaptive`，字段见 `scripts/bench/alpine/release.py` 和对应测试。每个环境需要原始证据文件相对路径 `raw_file` 与 `raw_sha256`。报告检查仅验证字段、数值与附件摘要，独立审核还须确认时间来源、运行版本、环境身份、附件对应关系与负载真实性。未申请最低规格验收时仍执行既有发布检查。

每个环境用 `price_activated` 记录价格表激活是否已经核实。速率项选取连续、每秒一笔且至少 900 秒的计划窗口，按实际发起时间核对 `rate_missed_slots` 为零，`rate_successes` 等于计划秒数 `rate_seconds`。在同一速率窗口核对资源采样，填入缺口数 `rate_monitor_gaps`，只有零缺口才能通过。按请求 ID 核对每笔成功与用量、ACK。保留全部尝试和负载记录，漏发或晚发的样本也要保留。

- 至少两个独立环境，记录二进制摘要、系统、CPU、内存、磁盘与覆盖的 App。实测 Router、SSH、TLS、真实测试 Provider 刷新、数据库恢复和价格激活。真实客户和生产资金不参与。
- 先完成同机历史梯度、短文本每秒一笔 15 分钟，再分别完成 24 小时空载与混合、7 天含故障恢复、连续 30 天及第 33 天跨窗复核。至少一台不计划重启，另一台验证升级、恢复与重启。正常档每天至少 200 笔，另列更高压力边界。
- 任一 OOM、未解释退出、监控缺口、隐性重启、用量或 ACK 不一致均阻止发布。最低整机可用 16 MiB，60 秒内存 full 不超过 1%，日均不超过 0.5%，不依赖交换。匿名页日增长最多 256 KiB，7 天和 30 天净增分别不超过 2 和 4 MiB。空载 CPU 不超过单核 2%，每秒一笔档平均最多 40%，五分钟最高 70%。控制 p95 最多 500 毫秒，首字额外延迟 p95 最多 250 毫秒。
- 6,000 条历史本地就绪单次最多 5 秒，健康链路 30 秒内可交易。校验用量、修订、流终止、待同步状态、恢复标记及重启后的身份。短测结果不得直接推导长期最低配置。
