# 单核 Alpine 实验档

> 状态 **权威文档**。本文描述可选择的资源限制。1 vCPU、128 MiB、无交换空间是验证目标。长期最低规格、磁盘容量和可承接的 App 组合仍待验收。

## 适用范围

从独立 Client、少量帐号、一条串行文本流开始。只在隔离环境试用。不要将 Router、数据库服务、构建任务或容器管理面一起计入这台小机的预算。模型目录、首次价格同步、凭据校验、完整性扫描和内核占用都会改变实际余量。多路推理、大工具参数、长上下文、图片、视频、复杂转码与真实 OAuth 刷新没有整机全矩阵保证。

构建档和运行档相互独立。构建机按项目流程准备 Web 产物、Rust musl target、Zig 和 cargo-zigbuild，目标机只使用预构建文件。以下命令针对 x86_64。

```sh
TOKENSWITCH_BUILD_PROFILE=alpine cargo +stable zigbuild --locked --profile alpine \
  --target x86_64-unknown-linux-musl --bin tokenswitch-client
sha256sum target/x86_64-unknown-linux-musl/alpine/tokenswitch-client
```

`alpine` 继承 release，启用 ThinLTO 和一个代码生成单元，保留 Web 与 Provider。只设置 `TOKENSWITCH_RESOURCE_PROFILE=alpine-128` 才会在运行时限制资源。留空或 `default` 沿用普通档。环境变量在启动时解析，拼写错误会中止启动。管理 CLI 与服务应使用相同的运行档和配置目录。

## 容量与返回值

| 对象 | 运行限制 | 对调用方的影响 |
| --- | --- | --- |
| 推理 | 1 个网络工作线程，同一时刻 1 个受控推理。SSE 响应和升级成功的 WebSocket 持有许可 | 超出容量返回 503。已送达上游、结果未知的请求须先对账，避免重复发起 |
| 正文 | 普通、图片、媒体档最高均为 1 MiB，Router 声明更小时取小值。没有声明也生效。V2 正文读取限时 15 秒 | 超限 413，超时 408。限制包含 JSON 包装，压缩体和转码还受后续预算约束 |
| 请求及缓存 | 接入内存计量的单请求生命周期最多 12 MiB，进程共享保留字节最多 24 MiB，更低的既有上限有效。Responses 和通用 JSON 流解码、终止检测的事件上限降至 256 KiB | 这些数值约束已接入的持有者。分配器、TLS、SQLite、线程栈、文件页与部分 Provider 专用解码还有独立成本 |
| 运算调度 | 瞬时工作量按 20 份调度，推理用 12，查询和可延后任务各用 4，密码和大维护任务独占。调度估计与保留字节预算不可相加 | Linux 可用量、cgroup v2 工作集与压力决定能否新增工作。至少预留 16 MiB，压力升高和恢复期间增加余量 |
| 管理与认证 | 密码哈希成本保持不变，阻塞线程串行执行。只允许一人等待，最长 1.5 秒。签名的健康、日志拉取和运行状态 GET 单独限为两路，无正文 | 已登录用户可继续访问控制接口。存量 Argon2 内存参数超过 20 MiB 时会拒绝高成本认证，需在较大维护机处理，勿降低密码成本 |
| SSH | Client Web 与 Share 各有 2 个活动桥和 1 个等待位。排队最多 200 毫秒，首字节 10 秒，空闲 360 秒 | Router 的 HTTP/1.x 业务、控制和内部探测响应结束后关闭单个连接，避免空闲连接占满桥。保持 SSH 会话、完整流、101 升级、HTTP/2 和本地管理连接复用。通道过载仍可能无法返回 HTTP 状态 |
| 历史及看板 | 近期缓存上限 128 条或估算 512 KiB。一个 SQLite 历史查询，四个看板请求名额，在 8 毫秒内合并适合共读的聚合工作 | 全量数据仍由 SQLite 持久化。保留各自权限、筛选及游标。过载返回 503，慢读期间持续持有名额 |
| 价格表 | 直接按类型解析，在同一份价格表中共享内容完全相同的模型价格，边序列化边计算规范摘要。只缓存最近安装或加载的一份解析表，已有请求继续持有自己的修订。已覆盖的模型不额外加载待生效表，切换或回读其他修订时从 SQLite 按需校验。大于 64 KiB 的完整响应在取得维护许可后解析 | 检查安装身份、修订哈希和不可变性，提交后再确认。忙时等后续心跳重试，必须核查价格版本已确认和激活 |
| 用量确认 | Client 主动补发和手动重试共用一个执行位，每次最多 16 条，满批后至少间隔 200 毫秒。整批终态和精确 ACK 才走 SQLite 合并事务。按请求 ID、修订号和当前未确认状态重新检查，只更新投递字段和摘要 | 同步中或满批间隔内手动重试返回 503 和 `tokenswitch_log_sync_busy`。过时的 ACK 无法覆盖后续修订。整页失败回滚。部分确认、在途交易和旧文件存储继续单条处理。Router 主动拉取按独立游标分页 |
| 日志与后台 | 普通日志每行最多 4 KiB。环与落盘队列合计约 512 KiB 逻辑预算，压力下可丢普通日志。周期备份和可延期健康探测共享执行窗口 | 审计日志独立持久化。保留必要同步、撤销与确认，版本查询等待网络不占用密码计算许可 |

观测 `/metrics` 下的 `tokenswitch_edge_active`、`tokenswitch_edge_rejected_total`、`tokenswitch_edge_pressure_deferrals_total`、`tokenswitch_edge_headroom_bytes`、`tokenswitch_edge_memory_full_avg60` 和 `tokenswitch_edge_tunnel_rejections_total`。同步检查 `/proc/meminfo`、进程的 RssAnon、VmHWM、VmSwap、cgroup 事件及内核 OOM 记录。LXC 的虚拟 MemAvailable、同组交换量与独立内核整机读数各有口径。`/ready` 只证明本地就绪，还需经 Router 完成一次签名请求和逐笔确认。

### Gemini 原生流式计量

Router 分享路径收到 Gemini 结束帧就会关闭转发。公开 API Key 和自定义 Gemini 原生接口可能在结束帧之后单独报告用量。Client 继续实时发送之前的完整事件，暂存从首个结束帧开始的字节，到上游结束并完成用量结算后才返回暂存部分。直连调用仍即时收到原生事件。上游迟迟不结束时，分享调用看到结束帧的时间会推迟，原有流超时仍生效。

暂存与未成帧数据共用已有的计量缓冲区。末尾总长最多为两个事件上限加 8 字节，Alpine 档为 524,296 字节。超限或同一候选出现冲突内容会产生流错误。已交付正文后应核对流终态和账本，HTTP 200 本身不足以确认成功。Router 仍只向下游交付截至其识别的首个结束帧的字节，之后的候选或引用不会因此变得可见。验证时需包含末帧携带用量、用量另帧晚到、提前取消、重启和逐笔确认。

### 流式失败与核账

HTTP 头已发出后，若转发层同时报告明确的流失败和 4xx 或 5xx 终态，审计与用量收尾应沿用这个错误。范围包括转换、协议、内存容量、上游、传输和超时。下游收到错误帧即关闭也要保留失败。单独的旧尝试错误码不得覆盖本次成功，正常取消与明确的 Provider 专用错误仍走既有处理。

上游未报告输出量时，本地可记录空值，当前分享日志协议使用无符号整数，导出会写 0。核账要分别保存本地原值、传输值、用量状态、流终态、修订号及 ACK。特别是 `parse_error`，即使同步完成，也不能据此断言实际输出为零或将其记作正常成功交易。

### 从旧版本升级历史库

首次使用本档启动时，Client 会在可写 SQLite 库上一次性建立 `usage_provider_statistics_idx_v2`。该索引从既有记录自动计算，避免读取 Provider 统计时按历史逐条加载 JSON。索引保留原有状态码、时间范围和大整数耗时。安装时先留出索引、排序临时文件和 WAL 的空间，按实际数据量评估首次启动时间。停机升级前要保存匹配备份。原有索引和扩展校验值不变。回退只允许使用支持当前数据库基础版本的程序，索引会继续占用磁盘并随写入更新。

## 判断停顿与拒绝原因

对 503 先按时间对齐上游请求、响应错误码、控制与隧道计数器。若 `tokenswitch_edge_pressure_deferrals_total{work="inference"}` 增加，检查内存余量和 PSI。若 `tokenswitch_edge_tunnel_rejections_total` 增加，区分活动通道已满、排队超时和积压字节超限。缺少上游结果时先查本地交易和 Router 的确认状态，切勿盲目重放推理。

可用量至少覆盖 16 MiB 加当前工作的预估内存。以密码运算为例，正常门槛为 36 MiB。内存 PSI full 的 avg60 高于 1% 时再留 8 MiB。低于这些门槛后，该类工作恢复时还需额外 4 MiB。若最近一次实质不足已过去 60 秒且 avg60 不超过 1%，下次尝试使用正常门槛。单纯欠缺额外的 4 MiB 不会刷新计时。内存恢复够快时，可提前达到额外余量并立即恢复。

在独立来宾机记录系统盘实际设备、预读、整机内存和 PSI。下面的 `vda` 只适用于系统盘确为该设备的环境。容器可能看到宿主机的设备，勿在共享环境调整块设备参数。

```sh
cat /sys/block/vda/queue/read_ahead_kb
grep -E 'MemTotal|MemAvailable|SwapTotal' /proc/meminfo
cat /proc/pressure/memory
```

虚拟盘预读过大时，即使匿名页不多，文件页反复换入也会影响延迟。用同一份独立镜像和交易序列对照默认值、16 和 128 KiB，记录实际盘速与启动时长。按相邻 60 秒的 `full total` 微秒差除以实际间隔微秒数计算停顿比例。内核 `avg60` 是平滑值，资源调度会读取它，验收另算滑动窗口。Client 和安装器均不自动修改全局预读。内存盘支持的虚拟盘结果需要在目标云盘重新验证。

## 安装、停机维护与回退

在独立 Alpine/OpenRC 系统上准备 BusyBox、CA、准确时钟、可用 DNS、`flock` 和持久磁盘。保留 `install.sh`、`deploy/alpine/install.sh` 与 `deploy/alpine/tokenswitch-client` 的相对路径。使用 root，客户端资产放在独立文件，摘要从可信发布渠道单独核对。密码从标准输入读取。下面用环境变量表示测试 Router、所有者邮箱、路径与预期小写 SHA-256。

```sh
sh ./install.sh --alpine-128 install "$ASSET" "$EXPECTED_SHA256" "$ROUTER_HTTPS" "$OWNER_EMAIL"
rc-service tokenswitch-client status
wget -qO- http://127.0.0.1:15721/ready
```

服务使用 `tokenswitch` 低权限帐号、`/var/lib/tokenswitch-client` 私有目录、回环监听和 OpenRC 守护。安装工具拒绝未知服务文件及停机锁。重复安装同一资产不会重置凭据。`--offline` 仅供隔离的 `http://127.0.0.1:9` 夹具使用。该低权限用户不能替换 root 所有的二进制，升级走停服维护。

1. 先暂停新单，等流、交易、待确认修订和维护任务收敛，保存并验证数据与旧资产的匹配备份。盘上预算覆盖现有数据库和三份备份、WAL、审计、暂存、回退及至少七天实际增长。安装脚本的资产空间预检只覆盖该次复制及小额余量。
2. 执行 `rc-service tokenswitch-client stop`，确认没有其他进程持有数据目录。运行 `sh ./install.sh --alpine-128 upgrade "$NEXT_ASSET" "$NEXT_SHA256"`。工具验证摘要、空闲内存、服务状态、启动契约，保留 `/usr/local/bin/tokenswitch-client.rollback.<旧摘要>`，替换后验证就绪。
   - 安装器在初始化前检查已配置目录中的 `server-store.sqlite3`。已有非空数据库时，本机就绪等待上限为 360 秒，新装空库为 60 秒。按系统启动后的单调时间计，前置校验和复制另计。这是维护超时，独立于正常就绪验收。慢盘完整性检查和首次建索引仍可能使节点长时间不能接单。
   - 若等待超时，安装器仅停止本次启动的服务并移出默认运行级别。对已经运行的同一版本重复安装时，就绪失败会返回错误，保留原进程。先检查 `startup-state.json`、OpenRC 状态、磁盘和备份。未完成健康与对账检查前不要恢复新单。
3. 对账失败或服务未就绪时保持停服，保留诊断信息。检查 schema、身份、最新凭据、精确额度和未确认记录后再选择已验证的兼容资产。回滚使用同一停服升级命令和旧摘要。禁止强行降级不兼容数据库，禁止在小机直接放开并发。
4. Router 远程停机后由本机所有者显式运行 `tokenswitch-client --config-dir /var/lib/tokenswitch-client resume --no-start`，确认原实例已停，再由 `rc-update add tokenswitch-client default` 和 `rc-service tokenswitch-client start` 接管。不要手工删除停机锁或备份恢复标记。

## 隔离复验

在构建机执行 `cargo +stable zigbuild --locked --release --target x86_64-unknown-linux-musl --example alpine-probe`。将生成的示例程序命名为 `probe`，将基线和候选分别命名为 `base`、`candidate`。把这三个可执行文件、`scripts/bench/alpine/seed.py` 和 `run.sh` 放到新的私有试验目录，禁止复制真实配置。以下命令要求允许创建网络命名空间的 Linux 环境。

```sh
umask 077
unshare -n sh -ec 'ip link set lo up; python3 seed.py'
sh run.sh base reference default sample
sh run.sh candidate boundary alpine-128 sample
sh run.sh candidate login alpine-128 auth
sh run.sh candidate steady alpine-128 rate 900 1000
SAMPLE_MS=1000 sh run.sh candidate standby alpine-128 idle 86400
```

`run.sh` 每次创建新目录，启动独立回环网络中的计数上游和 Client。用 `FIXTURE` 可选择已准备的合成历史目录。脚本结束后会重启并复核首屏 ID 集合与总数。结果目录还含测试凭据与原始日志，只输出经审查的 CSV 和 JSONL。用仓库中的 `python3 -B scripts/bench/alpine/summary.py <结果根目录>` 汇总，`python3 -B scripts/bench/alpine/test_summary.py` 检查异常样本。另运行 `python3 -B scripts/bench/alpine/test_installer.py` 检查已有大库的慢启动、受控超时与复装时的进程保护。预期 413 和容量 503 单列。计数上游只能证明直连测试的行为。

## 最低规格发布条件

`TOKENSWITCH_RESOURCE_PROFILE=alpine-128` 下运行 `scripts/release-readiness.sh` 时，缺少 `ALPINE_128_EVIDENCE` 会阻断该档发布。该变量指向受审的 JSON 报告，字段见 `scripts/bench/alpine/release.py` 和对应测试。每个环境需要原始证据文件相对路径 `raw_file` 与 `raw_sha256`。报告检查仅验证字段、数值与附件摘要，独立审核还须确认时间来源、运行版本、环境身份、附件对应关系与负载真实性。普通版本仍执行既有门禁。

- 至少两个独立环境，记录二进制摘要、系统、CPU、内存、磁盘与覆盖的 App。实测 Router、SSH、TLS、真实测试 Provider 刷新、数据库恢复和价格激活。真实客户和生产资金不参与。
- 先完成同机历史梯度、短文本每秒一笔 15 分钟，再分别完成 24 小时空载与混合、7 天含故障恢复、连续 30 天及第 33 天跨窗复核。至少一台不计划重启，另一台验证升级、恢复与重启。正常档每天至少 200 笔，另列更高压力边界。
- 任一 OOM、未解释退出、监控缺口、隐性重启、用量或 ACK 不一致均阻止发布。最低整机可用 16 MiB，60 秒内存 full 不超过 1%，日均不超过 0.5%，不依赖交换。匿名页日增长最多 256 KiB，7 天和 30 天净增分别不超过 2 和 4 MiB。空载 CPU 不超过单核 2%，每秒一笔档平均最多 40%，五分钟最高 70%。控制 p95 最多 500 毫秒，首字额外延迟 p95 最多 250 毫秒。
- 6,000 条历史本地就绪单次最多 5 秒，健康链路 30 秒内可交易。校验用量、修订、流终止、待同步状态、恢复标记及重启后的身份。短测结果不得直接推导长期最低配置。
