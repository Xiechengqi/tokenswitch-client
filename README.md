<h1 align="center">tokenswitch-client</h1>

<p align="center"><strong>无桌面依赖的 code-agent token server：Web 管理、Provider 反代、Share/Router 联通。</strong></p>

<p align="center"><strong>中文</strong> · <a href="docs/README.en.md">English</a></p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-async-000000?style=flat-square&logo=rust">
  <img alt="Apps" src="https://img.shields.io/badge/Claude%20%2F%20Codex%20%2F%20Gemini-proxy-2563eb?style=flat-square">
  <img alt="Runtime" src="https://img.shields.io/badge/runtime-binary%20%2B%20web-16a34a?style=flat-square">
  <img alt="Storage" src="https://img.shields.io/badge/storage-SQLite%20%2B%20JSON-0f766e?style=flat-square">
</p>

<p align="center">
  <a href="https://tokenswitch.org">官网</a> ·
  <a href="https://docs.tokenswitch.org">系统文档</a> ·
  <a href="https://github.com/Xiechengqi/tokenswitch-router">tokenswitch-router</a>
</p>

![系统拓扑](docs/assets/tokenswitch-system.svg)

## 这是什么

`tokenswitch-client` 是独立 server 产品。它持有 Provider 账号与凭据，把 Claude Code、Codex CLI 和 Gemini 格式请求经 Router Share URL 转发到上游供应商，并提供 Web 管理面、usage 计量、备份和 Router tunnel。

它不是桌面仓库的运行模式。构建、测试和运行都不读取外部 Provider 项目。Tauri 桌面、Claude Desktop profile 写入、MCP、skills、session manager 和桌面安装资产不在产品边界内。

## 快速开始

```bash
cargo run -- --host 0.0.0.0 --port 15721
# 打开 http://127.0.0.1:15721 完成 setup
```

生产部署、配置和 Router 联调：

- [快速开始](docs/guide/getting-started.md)
- [配置参考](docs/guide/configuration.md)
- [部署](docs/guide/deployment.md)
- [Router 联调](docs/guide/router-integration.md)

## 核心能力

| 能力 | 说明 |
| --- | --- |
| 管理面 | setup、密码/API token/Router SSO 登录；Web UI 管理 provider、account、share、usage、router、backup、diagnostics |
| 多协议反代 | Claude Messages、Codex Responses/Chat/WebSocket、Gemini `/v1beta/*`、OpenAI-compatible models |
| Server-native OAuth | Claude、Codex、Copilot、Kiro、Grok、Kimi、Qoder、Buddy、Trae、Devin 等账号生命周期 |
| 固定绑定 | Share 精确绑定 Provider 与账号；不做账号池或跨账号 failover |
| Router 集成 | installation register、client/share tunnel、descriptor sync、pending edit、usage/log sync |
| 用量计量 | 记录 request lifecycle、surface、share/user、实际模型、重试、延迟与 token 观测 |
| 安全持久化 | SQLite 权威库、JSON 原子写入、XChaCha20-Poly1305 凭据加密、备份恢复前快照 |
| 可观测 | 认证 SSE、`/metrics`、`/version`、request audit 与 release readiness 脚本 |

## Code Agent 入口

在 Client Web 添加供应商后点击「保存并连接」。服务端自动分配 API 地址，Router 确认同步后即可在「连接」查看接入配置。已有供应商未创建 Share 时，首次点击「连接」会创建。默认仅本人可调用。租用 Client 时以当前租户为所有者。可在「接入与授权」管理公开展示、免费开放和授权用户。请先升级 Router，再升级 Client。

所有路径都相对于同一个 Router Share URL。`:15721` 不对外提供推理 API。

| 入口 | 路径 | 说明 |
| --- | --- | --- |
| Claude Code | `POST /v1/messages` | Anthropic Messages；可桥接其他上游 |
| Codex CLI | `POST /v1/responses`、`POST /v1/chat/completions`、Responses WebSocket、images | Responses/Chat 互转与 Codex OAuth |
| Gemini 格式 API | `POST /v1beta/*` | Gemini Native 与模型目录 |
| OpenAI-compatible | `GET /v1/models`、`GET /models` | 模型列表与探测 |

完整矩阵见 [Provider coverage](docs/provider/coverage.md) 和 [回归矩阵](docs/provider/regression-matrix.md)。

## Agent 兼容性实测

[![TokenSwitch Validator 供应商与 Agent 客户端兼容性实测矩阵](https://validator.tokenswitch.org/embed/matrix.svg?theme=auto)](https://validator.tokenswitch.org/)

[查看最新测试结果](https://validator.tokenswitch.org/) · 图中结果对应实测环境、模型和客户端版本。下表汇总项目已审核的兼容性记录。

<!-- BEGIN GENERATED AGENT COMPATIBILITY -->

## 供应商与 Agent 客户端兼容性

| 供应商 | <img src="docs/assets/compatibility/claude-code.svg" width="22" height="22" alt=""><br>Claude Code | <img src="docs/assets/compatibility/codex.svg" width="22" height="22" alt=""><br>Codex | <img src="docs/assets/compatibility/workbuddy.svg" width="22" height="22" alt=""><br>WorkBuddy | <img src="docs/assets/compatibility/codebuddy.svg" width="22" height="22" alt=""><br>CodeBuddy Code |
| :--- | :---: | :---: | :---: | :---: |
| <img src="docs/assets/compatibility/devin.svg" width="20" height="20" alt="">&nbsp;**Devin** | <img src="docs/assets/compatibility/supported.svg" width="18" height="18" alt="✅"> |  | <img src="docs/assets/compatibility/supported.svg" width="18" height="18" alt="✅"> | <img src="docs/assets/compatibility/supported.svg" width="18" height="18" alt="✅"> |
| <img src="docs/assets/compatibility/workbuddy.svg" width="20" height="20" alt="">&nbsp;**WorkBuddy（中国站）** | <img src="docs/assets/compatibility/supported.svg" width="18" height="18" alt="✅"> | <img src="docs/assets/compatibility/supported.svg" width="18" height="18" alt="✅"> |  |  |

勾选表示已通过兼容性审核，依据包括请求重放、受控测试或真实环境测试。空白表示尚未确认完整支持。

[查看版本、模型和验证范围](https://github.com/Xiechengqi/tokenswitch-client/blob/main/docs/provider/coverage.md#agent-client-compatibility) · [全部供应商](https://github.com/Xiechengqi/tokenswitch-client/blob/main/docs/provider/vendors/README.md)

<!-- END GENERATED AGENT COMPATIBILITY -->

## 供应商文档

每个供应商一个单页，统一说明反代功能、请求路径、实现架构、协议原理、参考项目和未采纳行为。

- [供应商单页导读](docs/provider/vendors/README.md)
- [Provider 文档导读](docs/provider/README.md)
- 主线示例：[Anthropic](docs/provider/vendors/anthropic.md) · [OpenAI / Codex](docs/provider/vendors/openai.md) · [Google Gemini](docs/provider/vendors/google.md)
- OAuth 示例：[Grok](docs/provider/vendors/xai.md) · [Kimi](docs/provider/vendors/kimi.md) · [Qoder](docs/provider/vendors/qoder.md) · [Copilot](docs/provider/vendors/copilot.md)

外部项目只作冻结协议证据。参考与未采纳边界在各供应商页的「外部参考与采纳边界」表中；归属见 [SOURCE_PROVENANCE.json](SOURCE_PROVENANCE.json) 和 [第三方声明](docs/legal/third-party-notices.md)。

## 架构一眼看

![Provider 反代运行时](docs/assets/provider-runtime.svg)

关键不变量：

1. Router 签名是推理流量唯一入口。
2. Registry 决定 Provider 身份、Profile、Driver、Surface 和运行时策略。
3. 请求开始时固定 Provider revision、账号代次和 credential generation。
4. 严格终态、取消所有权和 usage 记录决定恢复边界。
5. 真实账号验收不能由 fixture 或外部项目替代。

完整架构见 [架构总览](docs/architecture/overview.md)。

## 开发验证

```bash
cargo fmt --check
cargo check
cargo test
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
scripts/smoke/smoke-local.sh
RUN_TESTS=0 RUN_REAL=0 scripts/release-readiness.sh
```

完整约定见 [AGENTS.md](AGENTS.md)。文档索引见 [docs/README.md](docs/README.md)。
