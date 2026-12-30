# Share 访问策略

> 状态：Server + Router 代码、迁移和本地测试已完成；真实 Router / OAuth / Share Market grant E2E 仍需独立输入与验收。
>
> 适用仓库：`tokenswitch-client`（Client）与 `tokenswitch-router`（Router）。
>
> 2026-12-24 补充站内按量市场来源、授权与 v15、v16 协商规则。

## 1. 最终访问模型

普通分享有两种基础访问方式，站长还可以临时限制其他人的调用。

| `freeAccess` | 访问语义 |
| --- | --- |
| `false`（默认） | 私有。普通调用限 Owner、活动的人工 `role=shareto` grant 及 Router Share Market 管理的有效 grant。按量市场仅接受绑定 Router 签名的订单。 |
| `true` | 公开免费。任何持有效 Router 用户 API Token 的已登录用户都可以调用；匿名请求仍被拒绝。若调用者另有活动 grant，个人 Token、并发、周期和到期策略仍优先生效。 |

保存命令 `save_provider_bundle_share` 与 `save_provider_share` 更新已有 Share 时，请求缺省 `freeAccess` 表示保持当前值，不会把公开 Share 静默改回私有；新建 Share 缺省为私有。

### 先只给自己用

开关随供应商编辑页底部的保存生效。打开后保留私有或公开免费设置、授权名单、额度和已用量，已开始的请求继续完成。关闭后立即按保存的设置恢复。分享地址、隧道和启用状态保持不变。

- 本机字段为 `SharePolicy.owner_only`，JSON 键为 `ownerOnly`。缺省为关，关闭时不写入分享或迁移备份。只有 `save_provider_bundle_share` 可编辑，不传则保留。重新绑定和更换站长保留开关，判断身份时以当前站长为准。
- 仅从关到开时检查市场。活动的 `manager=routerShareMarket` 或 `role=token_market` 授权、已知 `marketSale.daily.status` 或 `token.status` 为 `active`、`affectedBuyers > 0` 均会返回 409 `share_owner_only_in_market`。取不到市场信息时只看本机活动授权。已开启后可以修改其他设置，也可以随时关闭。
- `personalOnly` 在本机仍标记供应商管理的分享，旧值为真不会启用限制。同步时只复用描述已有的 `personalOnly`，打开时发 `true`，关闭时发原字段值。Router 据此限制按量市场供货和挂售。`ShareDescriptor` 不增加 `ownerOnly` 字段。

### 配额与恢复

两条保存命令都接受可选的 `resume: true`。保存前因总额度用完或到期停止的分享（包括已过期但尚未收到请求的分享），只有在锁内确认新上限和到期时间均允许调用时才恢复。手动暂停的分享仍需从首页恢复。不带标记时沿用原保存规则。用 `shareUsageEdit: { "action": "clear" }` 清零分享总用量不影响个人用量、请求记录和账单。

`userGrants` 是授权用户、来源和个人配额的唯一真值。人工授权只通过“授权用户与配额 / 添加授权用户”维护；不存在独立的“授权邮箱”输入框。

Router Share Market 创建的 `manager=routerShareMarket` grant 由 Router 独占管理。普通 Share 编辑只能原样保留这些 grant；前端只读，Server 和 Router 后端均拒绝 Owner 伪造、修改或删除。

站内 Token 市场保留 `token@<规范域名>` 作为用途独立的计量身份。该行只读，禁止手动添加、编辑、批量修改和从本地创建挂售。卖家从绑定 Router 的「Token 市场 → 挂售」操作。链接只定位，不会授权。

1. 使用已保存的私有 Share。卖家核对允许出售的 API、精确模型和到手价。首次只覆盖确认的组合。显式跟随只对已选来源、绑定和 API 的合规模型有效。
2. 所有组合共用额度、周期、并发、到期和接单时段。卖家可以全天接单、按星期或仅开放一次。时段外个人调用不变。修改额度可以保留已有范围，关闭后不会悄悄增加入口。
3. 新单要求 `tokenMarketListingV1`、来源版本 2 和 `executionVersion=3`。Client 验证签名、真实绑定、操作 ID、模型策略、过滤器、授权和期限。Responses 与 Chat 共用 Codex，Messages 使用 Claude，Gemini 使用 Gemini。Router 不做协议转换。新增驱动或 API 要求双方协商 `tokenMarketExecutionV1`，并在实际发送前核对模型和发送路径。新增组合正常计费时需要 Client 的实测用量回执。开放生成类入口不会开放托管工具、存储或多媒体操作。
4. Router Owner 可以按准确 Share ID 核验自定义来源，指定模型、API、说明和期限。站长认可不产生卖家授权。卖家下架后 Router 立即停单，离线授权由后台清理。旧回执不能解除停单。

## 2. 访问字段与 Contract 版本

Contract v2 确立了当前访问模型。Router reader 接受 v2..v16（Share Market 最低 v5）；Server 未协商时发送 v7，按 Router 声明的能力提升到 v8（账号周期）、v9（市场试用）、v10..v12（USD 等值额度与单位转换）、v13..v14（扩展能力权限）、v15（`tokenMarketV1` 及 `shareGrantCapabilitiesV1`）和 v16（`tokenMarketV2` 执行许可）。各版本只追加字段，访问字段始终只有：

- `freeAccess`：公开免费开关；
- `userGrants`：Owner、人工 ShareTo、Router Share Market 及站内按量市场 grant；
- Share 总 `tokenLimit` / `parallelLimit`，以及 grant 内的个人 policy。

`ShareDescriptor` 和 `ShareSettingsPatch` 使用严格字段校验。以下 v1 字段不再属于 active wire、REST、invoke 或 UI contract：

```text
acl
forSale / for_sale
officialPricePercent / official_price_percent
forSaleOfficialPricePercentByApp / for_sale_official_price_percent_by_app
sharedWithEmails / shared_with_emails
marketAccessMode / market_access_mode
accessByApp / access_by_app
appSettings / app_settings
```

Server 的 Share 导入和 invoke 边界对 camelCase、snake_case 两套退休字段都 fail-closed；Router 不接受带未知字段的 descriptor。它们不会被静默忽略，也不会继续作为兼容投影输出。

## 3. 一次性持久化迁移

### Server `shares.json`

加载旧 `shares.json` 时，Server 只在迁移边界识别 v1 字段：

1. 当 canonical `userGrants` 缺失或为空时，从旧 ACL/per-app 数据收集 ShareTo 邮箱；已有 canonical grants 时绝不让陈旧 ACL 覆盖它。
2. 仅当 `freeAccess` 缺失时，旧 `forSale=Free` 才迁为公开免费；旧 `Yes` 始终收窄为私有。
3. 删除全部退休字段，原子写回并重新解析验证；验证失败则启动失败，不带着半迁移状态运行。
4. 删除旧 `legacy-token-market-archive` payload，只保留不含 email/价格/凭据的 `data-retirement-audit.json`，记录 source SHA-256、受影响字段数和删除文件数。

这条迁移是一次性的持久化入口，不是 active API 兼容层。

### Server Router-control DB

本地 Router-control DB 的 schema v1 会先在事务中复制并校验旧 `public_hosts(kind=market)`；schema v3 随即在校验通过后物理删除临时 archive/manifest。最终 `public_hosts.kind` 只允许 `client` 和 `share`。

### Router 业务 DB

- migration 20 创建 `shares.free_access` 与 `share_access_policy_version`，迁移安全的旧 Free 状态，并安装 Free 与 Share Market entitlement 的双向互斥约束。
- Router 的 frozen baseline 已发布，`shares` 表中仍有旧兼容列。当前新写入把这些列固定清为 `[]`、`{}`、`selected`、`No`；所有 active 读取、授权和 wire 序列化只使用 `free_access` 与 `user_grants_json`。
- 旧列不是兼容 API，也不能授予访问。若以后物理删除，需要单独新增一次完整 `shares` 表重建 migration；不得修改 frozen baseline。

## 4. Share Market 互斥

“公开免费”与 Share Market listing/subscription 是两套不同分发机制，必须严格互斥：

- 有活动 listing 或非终态 subscription 时不能开启 `freeAccess`；
- `freeAccess=true` 时不能创建、重新激活或改绑 listing/subscription；
- 已排队但尚未由 Client 应用的“开启公开免费”编辑同样会阻止 listing，关闭异步控制面的竞态窗口；
- Router 业务事务先返回明确 conflict，migration 20 的 SQLite trigger 负责最终并发保护；
- 升级时，已有市场 entitlement 的旧 Free Share 迁为私有；只有没有 entitlement 的旧 Free 才迁为公开免费。

Share Market 自身的免费/付费 listing、seat、subscription、grant/revoke 和账务继续保留。它们不等于 `freeAccess`，也不恢复普通 Share 的旧“是否出售”字段。

## 5. 调用链

1. Router Share 公网入口始终要求有效的 `share:invoke` 用户 API Token；缺失或无效返回 `401`。
2. Router 校验目标 App 已绑定且启用。
3. 私有 Share 校验 Owner 或活动 canonical grant；公开免费 Share 允许任意已认证 Router 用户。
4. Router 把已验证、规范化的用户邮箱写入签名 ingress context。
5. Server 在 `ShareStore::check_for_invocation` 检查身份和授权。缺少身份仍返回 `UserIdentityRequired`，私有分享未授权仍返回 `Unauthorized`。
6. 同一处在个人额度检查前判断 `ownerOnly`。邮箱去除首尾空格并忽略大小写。站长和活动的两类市场授权继续走原有检查，包括开关打开后才成交的授权。其他已授权用户和公开免费访问者收到 403 `OwnerOnly`。请求记录归入 `blocked / owner_only`，不计服务失败。关闭后复查将此原因标记为已处理。
7. Server 应用个人授权的到期、Token、周期和并发限制，分享总限制始终有效。

任何旧 ACL 数据库列、调用方自报邮箱、Gateway owner email 或匿名请求都不能绕过这条链路。

## 6. UI 规则

- Share 新建、Provider 快速开启和 Provider Bundle 新建一律默认私有；
- 供应商编辑页在“私有 / 公开免费”下方显示“先只给自己用”。开启时摘要显示“只给自己用”。
- 不再提供单独的出售开关、授权邮箱输入框、卖家定价项或 Token Market 选择器；
- 人工 ShareTo 使用“添加授权用户”。市场使用单独的只读角色，链接直达 Router 挂售页。
- 只有当前绑定 Router 的规范化保留地址受限，其他域名同名用户仍可按普通用户授权。
- 首页卡片根据活动授权显示访问摘要。开启开关时显示“目前只给自己用”，并注明暂停的人工授权人数或公开访问状态。市场出售行照常显示。
- Router Share Market grant 显示来源标记且只读。
- 用户周期用量的官方额度重置场景、`userUsageEdits` 保存协议和重基线公式见 [用户周期用量重基线](user-usage-rebase.md)。

## 7. 回滚与验收

Contract v2 是访问模型的收口边界，不承诺回滚到仍依赖 v1 sale/ACL 字段的旧二进制。若必须回滚，必须恢复与旧二进制配套的完整备份并单独演练，不能依靠 Router frozen compatibility 列恢复旧授权语义。

本地门禁覆盖：

- v1 Free/Yes 的一次性迁移与退休字段物理清理；
- descriptor 未知字段、REST/invoke 退休字段拒绝；
- Free/listing/subscription 双向 DB 阻断；
- canonical grants 覆盖陈旧旧列，旧列永不授予访问；
- 私有未知用户拒绝、公开免费已登录用户允许、匿名拒绝；
- 个人配额覆盖与 Share 总配额；
- Router-managed grant 的保留、只读和 revoke 生命周期。

缺少真实 Router、OAuth、Share Market grant 和 Client Market 输入时，只能记录本地、离线与 fixture 通过，不能标记真实 E2E 通过。

### 站内 Token 市场联调

当 Router 在卖家供给中声明 `scheduleVersion=1` 时，回环场景还会检查时段预览、所有者隔离、跨日时段、截止后拒绝新单、已开始流的交付、下架重挂保留和授权编辑回执。恢复模式覆盖 Client 离线调整、Router 重启和下架后迟到的确认。

使用 `python3 -B scripts/smoke/share-market-golden-path.py --token-market --evidence /tmp/token-market-evidence.json`，在独立进程、回环 Responses 供应商和临时钱包中验证授权、撤销、专用 Key、买家隔离、按量扣款、主动中断、断连免单、失败降级及三方对账。测试不使用真实供应商和支付渠道。运行 `RUN_TOKEN_MARKET_GOLDEN_PATH=1 scripts/release-readiness.sh` 可将这项检查并入发布门禁，独立记录结果。

可分别追加 `--token-market-api chat`、`--token-market-api messages`、`--token-market-api gemini`、`--token-market-api chat-bridge` 和 `--token-market-api responses-bridge` 检查普通与流式交付、精确计费和幂等。`chat-bridge` 检查 Client 的 Chat 至 Responses 适配、同一绑定按 API 隔离卖家同意、账号池去重和发布预览对 Key 的影响。`responses-bridge` 检查反向适配时的执行许可、回执和计量。`messages-bridge` 检查 Claude Messages 转 Chat 上游，其中用量在结束标记之后到达，需用下面的跨供应商脚本运行。

为上述命令另加 `--token-market-recovery` 时，会在临时 Router 交付后、结算前中止并恢复，核对单次执行、复核可见性和离线撤销。准入及恢复测试均需 Python `cryptography` 与系统 `libargon2`。使用临时 Owner 账号经设备签名和密码确认执行冻结、驳回、退款与重试，核对原订单及 Key 账期的退款。用 `--token-market-soak-seconds 3600` 运行 1 小时稳态和 1 分钟双倍负载。使用 `--token-market-legacy-client` 并指定旧 Client 时，只验证普通 Share 可用且市场拒绝派单。各场景单独运行，保留脱敏汇总，避免外发临时目录、测试账号与凭证。新版执行要求 v16 及 `tokenMarketV2`、`tokenMarketSourceV1`、`tokenMarketListingV1`，旧版本间的兼容验收不能作为绕过执行检查的依据。

跨供应商验收使用 Linux 网络和挂载命名空间，需要 `unshare`、`ip`、`mount`、OpenSSL 和相应系统权限。先在独立源码副本中执行 `cargo build --features reqwest/rustls-tls-native-roots --bin tokenswitch-client` 构建可识别临时 CA 的测试 Client。此特性可能改变副本内的依赖锁文件，验收产物仅用于本地测试。回到 Client 仓库执行以下命令。

```bash
scripts/smoke/token-market-multi-supplier.sh \
  --router-bin "$TOKENSWITCH_ROUTER_ROOT/target/debug/tokenswitch-router" \
  --client-bin "$ISOLATED_CLIENT_ROOT/target/debug/tokenswitch-client" \
  --evidence /tmp/tokenswitch-multi-supplier-evidence.json
```

脚本仅启用回环网络，在独立挂载中把固定 HTTPS 域名解析到本地模拟服务。测试覆盖低价恢复、异价切换、Key 额度和授权变化、买家暂停、订单冻结释放、实付与分账，不写入常驻环境。无法创建隔离环境时测试直接失败。

### Share Market golden-path contract harness

`scripts/smoke/share-market-golden-path.py` 是确定性合同验收 harness。它使用 sibling checkout 中的真实 Router binary 与本仓库真实 Client binary，启动两个独立进程，经真实 SSH reverse tunnel 完成：listing/seat、市场访问审批、quote/rent、Router-managed grant 下发与 ACK、买家 `share:invoke` 调用、request-log 回收、force revoke、prepaid monthly 退款/履约守恒、Provider earning lot、七天成熟时间 fixture 后的自动 conversion、metered usage posting batch、预算耗尽后的欠费暂停/fail-closed、充值恢复与再次撤销，以及钱包 journal 平衡校验。

运行方式：

```bash
python3 scripts/smoke/share-market-golden-path.py \
  --evidence /tmp/share-market-golden-path-evidence.json
```

也可以选择让它进入 release readiness gate：`RUN_SHARE_MARKET_GOLDEN_PATH=1 scripts/release-readiness.sh`。该开关默认关闭；开启后 harness 失败会使 release gate 失败。证据仍是合同级 loopback 验收，不能替代真实支付、OAuth、Provider 或生产部署验收。

证据边界必须按输出 JSON 的 `classification` 解读：Provider 是 loopback OpenAI-compatible fixture；买家充值是直接写入一次性数据库的 fixture；owner activation 和七天收益成熟时间是 fixture；真实支付、真实 OAuth、真实 Provider、生产域名/TLS 与真实部署不因此标记通过。Router 的 HTTPS egress 被指向关闭的 loopback 端口，避免 fake Resend key 触发真实外部请求。metered 预算耗尽通过“保持账本投影一致的未服务预算释放 + 买家余额 fixture 提取”压缩时间，不伪造履约、usage posting 或 Provider income。当前 harness 覆盖 grant upsert/revoke/billing suspend/resume、prepaid monthly termination settlement 与 metered posting batch；真实支付、真实 OAuth、真实 Provider、生产域名/TLS 和 Client Market golden path 仍是后续验收范围。
