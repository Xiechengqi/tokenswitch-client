# Antigravity OAuth 退役

Antigravity OAuth 和 Agy OAuth 已退役。Gemini API 可使用 Google Gemini API Key 或明确配置的 Custom HTTP 绑定。[供应商覆盖](coverage.md)

## 升级与备份恢复

Client 启动或恢复备份时先清理 Share 对 Antigravity 的引用。混合 Share 保留原 ID 和其他供应商绑定。如果剩余接口均已关闭，Share 进入暂停状态，管理员可重新配置。仅含退役绑定的 Share 通过现有删除队列同步到 Router。存在进行中的请求、活跃 Market 租赁或待确认的终止回执时，Client 保留相关记录，待引用解除后继续清理。

Router 的描述同步要求至少一个启用的接口。暂存结算或等待重新配置的 Share 可能仍显示上一次发布的卡片。Client 会拒绝旧 Antigravity 请求以及无可用接口的 Share 新增 Market 授权。混合 Share 启用其他接口后会发布更新。

引用解除后，Client 移除对应供应商和账号凭据。历史用量及结算继续通过原 ID 查询。旧登录、换码和 Project 请求返回 HTTP 410 `tokenswitch_antigravity_oauth_retired`。

## 退役依据

同机对照使用同一个 Google 账号和 OAuth Client ID。Client 刷新后仍拥有全部申请的 scope，Google 模型目录继续返回 HTTP 403。完整资格查询对 `free-tier` 返回 `UNSUPPORTED_CLIENT`。Google 将个人 Antigravity 权益限定在官方运行时内，并限制裸模型反代及共享个人权益。[实测证据](protocol-evidence.md#2026-12-07--same-account-antigravity-eligibility-comparison) · [Antigravity 条款](https://antigravity.google/terms/)
