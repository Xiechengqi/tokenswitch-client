# 按每日美元额度出售的授权

> 状态：权威实现文档。商品、资金和退款规则由 Router 管理，见 Router 仓库 `docs/share-market/daily-quota.md`；本文只写 Client 负责的部分。

买家预付 30 天，每个 UTC 日有一份美元等值额度。Client 用现有的托管 USD 授权承载它，计量、预占和结算沿用 [value-quotas.md](value-quotas.md)，没有新的 SQLite 迁移。

## 能力

Router 心跳声明 `dailyQuotaV1` 后，Client 在价目同步的 `supportedTariffPolicies` 中加入同名值。两端都声明之前，Router 不允许挂售。

## 授权

托管操作携带 `policy.dailyQuota=true`、`policy.valueQuota` 和 `tokenPeriod=day`：

- 并发上限为 10，其他市场授权仍为 4。Share 自身的 `parallelLimit` 照常生效。
- 只能使用平台定价的模型。Router 在价目应答的 `ownerPricedModels` 中列出只有卖家自定价的模型，请求它们返回 `price_unavailable`，原因为 `owner_priced`。否则卖家可以用高价让买家的额度提前用完。
- 试用授权是一次性额度，没有按日报表。

## 每日用量报表

后台每 60 秒检查一次。某个 UTC 日结束、当天没有在途请求后，Client 用安装密钥签名 `share_daily_statements` 并提交到 Router 的 `POST /v1/shares/daily-statements`：

- 每条包含合同、日期、已用 picoUSD、用量水位和缺价请求数，每次最多 64 条。
- 同一合同按日期顺序提交。前一天未被接受，后面的日期等待。
- 游标存在 SQLite `meta` 的 `daily_statement:*`。重启、断线和授权撤销后仍会补交，最多保留 14 天。
- Router 等待 72 小时，之后按最后一次用量快照结算。首份报表为准。

本地历史丢失的日期不提交，避免把未知用量报成 0。

## 容量参考

每小时一次，`send_daily_capacity` 为每个启用的 Share 找到绑定账号，取最近一次额度查询中的 `seven_day` 或 `30_day` 窗口，把窗口开始到查询时刻之间、经过本机且属于该账号的请求按平台价计价，签名 `share_daily_capacity` 并提交到 Router 的 `POST /v1/shares/daily-capacity`。已用不足 5%、窗口已结束或没有价目时不提交。没有平台价的模型不计入，所以结果只会偏低。Router 只把它显示给卖家。

## 代码与验收

- `src/repository/server_sqlite/value_quota/capacity.rs`、`src/state/share_value_quota/capacity.rs`：容量参考。
- `src/repository/server_sqlite/value_quota/daily.rs`：游标、应交报表和拒绝卖家自定价模型。
- `src/state/share_value_quota/daily.rs`：签名、分批和提交。
- `src/state/share_value_quota/daily_tests.rs`：单元测试。
- `scripts/smoke/daily_quota_scenario.py`：真实 Router、Client 和 SSH 隧道的整条流程，用 libfaketime 跨日，只能在验收机运行。
