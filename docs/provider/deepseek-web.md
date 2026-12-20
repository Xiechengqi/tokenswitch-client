# DeepSeek Official 归档决定

2026-12-20 起，Client 归档 DeepSeek Official（`family.deepseek_account`）。通过 `chat.deepseek.com` 网页账号反代容易触发账号限制或封禁。基于这一风险，后续不再接入、推荐或扩展这条线路，也不安排真实账号验证。此前的 `live_pending` 记录仅供追溯，不再作为待办。

[DeepSeek API](vendors/deepseek.md) 使用独立的 `deepseek_api` API Key。它和其他供应商提供的 DeepSeek 模型继续可用。归档范围按供应商身份判断，与模型名称无关。

## Client 行为

- Claude、Codex 的网页账号配置均标记为 `hidden` 和 `existing_only`。供应商列表、筛选、新增、复制、编辑和账号中心不再提供该入口。旧版新增或更新供应商请求也会被拒绝。
- 不再导入或在线验证网页凭据。凭据写入和验证接口返回 HTTP 410。Client 的定时健康检查、Share 自动探测和批量测试跳过此类型。
- 归档保留已有账号、配置、绑定与历史用量，不删除个人数据，不自动改绑。早期只有 Claude 的配置按原样读取，不补建 Codex 绑定，也不会阻塞其他供应商的加载或排序。
- **已启用的 Share 收到显式请求时仍可能访问 DeepSeek 网页服务。** 为避免触发封控，请停止向这些 Share 发送请求。归档本身不会撤销已发放的访问权限。
- 历史类型、协议实现及离线测试用于兼容旧数据。生成供应商目录、做覆盖审计和安排后续开发时，保持归档状态，不将历史能力重新列为接入目标。

[原协议和验证记录](../history/deepseek-web.md) · [产品范围](../../assets/contract/server-provider-requirements.json) · [供应商注册表](../../assets/contract/provider-registry.json)
