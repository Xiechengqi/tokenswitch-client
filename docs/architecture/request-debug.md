# 联动调试 Share 请求

Router 与 Client 分别验证 Owner 凭据，调试只匹配本人的指定 Share 调用。两端各自运行会话并共用一个 UUID。管理 API 与普通日志、审计上传和计费分开。首批覆盖 Router 统一与直连文本代理、Client 的 Devin OAuth 适配器以及 Chat Completions 离线重放。

## 操作

在 Router 仓库使用 Node.js 22 或更高版本。登录脚本默认读取 `/root/TEST/TokenSwitch测试环境.md`，也可以通过 `--env` 指定受信任的文件。文件使用以下格式，密码仅放在本机访问受限的文件中。不要提交实际凭据。Client 没有本机密码：脚本先登录 Router，再用 Router 签发的一次性票据换取 Client 窗口会话。退出时两边都尝试注销。Linux 下脚本在 `~/.cache/tokenswitch-debug/` 按 Router 地址和账号复用 Ed25519 设备私钥（目录 0700、文件 0600）。此目录不保存密码或访问令牌。

```text
* router web url: https://router.example.org
* router owner: owner@example.org
* router owner 密码: <owner password>
* client web url: https://client.router.example.org
```

```bash
node scripts/debug/tokenswitch-debug.mjs doctor --share ourrug--figode
node scripts/debug/tokenswitch-debug.mjs start --share ourrug--figode --agent codebuddy --level wire --duration 15m --max-requests 50
node scripts/debug/tokenswitch-debug.mjs sessions
node scripts/debug/tokenswitch-debug.mjs wait --session "$SID" --finish-reason stop --min-history-tool-calls 5 --published-tool-calls 0 --timeout 300
node scripts/debug/tokenswitch-debug.mjs stop --session "$SID"
node scripts/debug/tokenswitch-debug.mjs requests --session "$SID"
node scripts/debug/tokenswitch-debug.mjs inspect --request-id "$RID"
node scripts/debug/tokenswitch-debug.mjs timeline --request-id "$RID"
node scripts/debug/tokenswitch-debug.mjs artifacts --request-id "$RID"
node scripts/debug/tokenswitch-debug.mjs replay --request-id "$RID"
node scripts/debug/tokenswitch-debug.mjs export --request-id "$RID" --output /private/path/bundle.json
node scripts/debug/tokenswitch-debug.mjs delete --session "$SID"
```

1. 确认 `doctor` 返回 `ready: true`。任一端未提供兼容的调试接口时命令以非零状态退出。脚本从 Dashboard 校验 Share 绑定、隧道与供应商。仅启动授权范围内的测试。路由端按 User-Agent 字符串过滤 CodeBuddy，Client 端按已有的请求身份过滤，两者都要求调用邮箱匹配本端 Owner。省略 `--agent` 时采集该 Owner 在目标 Share 的所有匹配请求。
2. 将启动结果中两端共用的 `sessionId` 作为 SID，然后复现问题。工具不会自动发送付费模型请求。Client 先启用，Router 失败时会尝试回滚。可通过 `status` 及 `sessions` 确认。使用 `extend --session "$SID"` 延长活动会话，紧急情况使用 `stop-all`。
3. `wait` 通过 Client 的完成序号等待，`--after` 用于跳过已有记录。将目标行的 `requestId` 作为 RID。也可在 start 时传入同样三个结束条件，让两端分别在命中条件时停止。两端完成时间可能不同，请核对各自状态。停止后在途记录仍可写入。
4. 先检查 `captureComplete`、`loss`、两端输入与输出摘要、`nativeStop`、`nativeToolCalls`、`parsedToolCalls`、`publishedToolCalls` 和 `finishReason`。代理转码、压缩及明确的串行工具策略可能造成差异。普通文本 stop 不能单独证明用户任务已完成。
5. 在重启、删除或到期之前重放。客户端采用最后一次上游尝试，通过生产 Connect、Protobuf 和 Devin 解码逻辑及 Chat 转换器重算工具数量和结束语义，期间不建立供应商连接。仅比较协议语义，随机 ID、签名与时间戳可变化。
6. `artifacts --stage request-original --output FILE` 读取指定阶段。导出文件包含解密后的敏感信息，创建权限为 0600，拒绝覆盖。不要发到聊天、Git、公共日志或外部服务。清理源记录后另行删除导出文件。

## 排查 CodeBuddy 在进度消息后结束

```sh
node scripts/debug/tokenswitch-debug.mjs wait --session "$SID" --progress-only --timeout 300
```

`--progress-only` 仅筛选 Client 已完整采集且 `diagnosis=possible_progress_only_stop` 的记录，可与 `--after` 和其他等待条件组合。它不会停止采集。旧版 Client 没有此诊断时，请用上面的通用结束条件查找。

Client 对识别为 CodeBuddy 的 Devin Chat 请求检查以下条件。上游有可用工具，历史至少有 5 次工具调用，原生结束码为 2，原生、解析和下发的工具数均为 0，Chat 以 `stop` 结束，可见正文至多 150 个 Unicode 标量值且含“继续读”等中英文动作提示。发现上游或解析阶段有调用却未下发时，优先提示 `check_tool_conversion`。

`visibleTextChars` 累加 Chat 正文片段的字符数，摘要不附正文。`codebuddyGuidance` 表示本次 Client 是否向 Devin 追加了执行指导，依据系统模板和工具策略判定，独立于请求头识别结果。用户指定的原文输出也可能命中，其他措辞可能漏报。请对照最后的用户要求、工具结果和结束帧人工确认。诊断不改写响应，也不触发重试或续写。

## 存储和权限

默认 `summary` 保存协议摘要，`context` 加上处理过的业务请求和输出字节，`wire` 还保留 HTTP 库交付的上游 Connect 数据分片，包含空块。分片为 Base64，时间戳 `at_us` 相对本端采集开始。请求 JSON 会清理已知凭据字段。上游请求只投影业务字段，排除 Devin ClientMetadata、签名和图片原文。任意用户文本、工具参数、项目内容和原始响应仍可能含敏感信息。

默认 15 分钟、50 条、512 MiB，单次最长 1 小时。单请求预算 32 MiB，单进程队列预算 64 MiB，全局会话配额最多 2 GiB，磁盘剩余不足 2 GiB 时停止保存。加密文件在数据目录的 `debug-capture` 中。密钥仅存于进程内，重启后旧数据无法恢复，下次初始化调试服务时清理。保留期默认从计划截止时刻起算 24 小时。调试完成及时删除。

## 管理 API

Router 使用 `/v1/admin/debug/` 和 Router Owner Bearer。Client 使用 `/web-api/debug/` 和 Owner 窗口会话（`x-tokenswitch-client-web-session`），只接受 Router 签名转发、邮箱与 Owner 一致的身份，拒绝租户及 API Key。首次 POST sessions 时传入调用者生成的小写标准 UUID 作为 sessionId，同一配置和 ID 可重复提交。

```json
{"sessionId":"2daf2c75-975a-43d1-aade-64ae3bea57b7","shareId":"share-example","level":"wire","durationSeconds":900,"maxRequests":50,"maxStorageMiB":512,"retentionSeconds":86400}
```

| 方法 | 相对路径 | 作用 |
| --- | --- | --- |
| GET | status、sessions、sessions/{sid} | 查询 |
| POST | sessions、sessions/{sid}/stop、sessions/{sid}/extend、stop-all | 控制 |
| DELETE | sessions/{sid} | 删除 |
| GET | sessions/{sid}/requests、sessions/{sid}/requests/wait?after=0&timeout=20 | 完成记录和长轮询 |
| GET | requests/{rid}、requests/{rid}/timeline、requests/{rid}/artifacts | 摘要、时间线、阶段索引 |
| GET | requests/{rid}/artifacts/{stage}、requests/{rid}/export | 受限数据 |
| POST | requests/{rid}/replay | Router 对比传输摘要，Client 重放 Devin Chat |
