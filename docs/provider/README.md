# Provider 文档导读

> 状态：**权威**。本页解释 Provider 文档怎么读；各供应商的事实表由 `scripts/generate-provider-docs.mjs` 生成。

Provider 文档分三层。先读单页了解能力和原理，再读实现合同核对边界，最后读证据和矩阵验收。

![Provider 反代运行时](../assets/provider-runtime.svg)

## 阅读路径

| 层 | 读者问题 | 入口 | 状态 |
| --- | --- | --- | --- |
| 供应商单页 | 能反代什么？请求怎么走？参考了什么项目？ | [供应商单页导读](vendors/README.md) | 生成 |
| 实现合同 | 某个 OAuth、session、coding plan 的精确行为是什么？ | 下文「深入实现合同」 | 权威 |
| 证据与验收 | fixture 与 live receipt 到哪一步？ | [coverage](coverage.md) · [protocol evidence](protocol-evidence.md) · [regression matrix](regression-matrix.md) | 生成/权威/数据 |

## 共同反代模型

所有供应商共用同一条边界：

1. Router 验签并注入 IngressContext。
2. Server 按 Share、App 和 Provider 绑定选择唯一 runtime。
3. Registry Profile 决定 driver、上游协议、认证、模型策略和能力。
4. Adapter/Driver 转换请求和响应。
5. 严格终态、取消所有权和 usage 记录决定请求如何结束。

不变量：不做账号池，不按 quota 或错误切换账号，不把目录可见性当作真实 entitlement，不用外部参考项目作为构建或运行时输入。

## 供应商单页

每个供应商一个阅读入口：

- 主线：[Anthropic](vendors/anthropic.md) · [OpenAI / Codex](vendors/openai.md) · [Google Gemini](vendors/google.md) · [Custom](vendors/custom.md)
- OAuth / 订阅：[xAI Grok](vendors/xai.md) · [Kimi](vendors/kimi.md) · [Qoder](vendors/qoder.md) · [Devin](vendors/devin.md) · [GitHub Copilot](vendors/copilot.md) · [Kiro](vendors/kiro.md) · [Amazon Q](vendors/amazon-q.md)
- Buddy / IDE：[CodeBuddy](vendors/codebuddy.md) · [WorkBuddy](vendors/workbuddy.md) · [Trae](vendors/trae.md) · [OpenCode Zen](vendors/opencode-zen.md)
- API Key / Coding Plan：[Ollama](vendors/ollama.md) · [DeepSeek API](vendors/deepseek.md) · [AWS Bedrock](vendors/aws-bedrock.md) · [OpenRouter](vendors/openrouter.md) · [NVIDIA](vendors/nvidia.md) · [Zhipu](vendors/zhipu.md) · [Bailian](vendors/bailian.md) · [MiniMax](vendors/minimax.md) · [Volcengine](vendors/volcengine.md) · [Xiaomi MiMo](vendors/xiaomi-mimo.md)
- 隐藏或退役：[Perplexity Web](vendors/perplexity.md) · [Cursor](vendors/cursor.md) · [Antigravity / Agy](vendors/antigravity.md)

## 深入实现合同

这些文档保留精确实现合同。它们文字量大，面向改代码和审协议的人，不是入门路径。

| 主题 | 文档 |
| --- | --- |
| Claude OAuth | [claude-oauth.md](claude-oauth.md) |
| Codex OAuth | [codex-oauth.md](codex-oauth.md) |
| Grok OAuth / Build | [grok-oauth.md](grok-oauth.md) |
| Copilot | [copilot.md](copilot.md) |
| Kiro prompt cache / images | [kiro-prompt-cache.md](kiro-prompt-cache.md) · [kiro-images.md](kiro-images.md) |
| Kimi | [kimi-code.md](kimi-code.md) |
| Qoder | [qoder-cosy.md](qoder-cosy.md) |
| CodeBuddy / WorkBuddy | [codebuddy-oauth.md](codebuddy-oauth.md) · [workbuddy-oauth.md](workbuddy-oauth.md) |
| Trae | [trae-solo.md](trae-solo.md) |
| DeepSeek Official（已归档） | [归档决定](deepseek-web.md) |
| API Key Coding Plans / Ollama | [api-key-coding-plans.md](api-key-coding-plans.md) |
| Web Session | [web-session.md](web-session.md) |
| OpenCode Zen | [opencode-zen.md](opencode-zen.md) |
| 退役边界 | [gemini-cli.md](gemini-cli.md) · [cursor.md](cursor.md) · [antigravity-oauth.md](antigravity-oauth.md) |

## 证据纪律

外部项目只能在一次协议研究中作为只读证据。吸收证据后必须更新 [protocol-evidence.md](protocol-evidence.md) 和 [coverage.md](coverage.md)。生成的供应商页把「参考了什么」和「明确没有采纳什么」放在同一张表，避免把参考项目误读成运行时依赖。
