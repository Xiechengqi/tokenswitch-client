# 供应商单页导读

> 状态：**生成**。不要手工编辑。运行 `node scripts/generate-provider-docs.mjs` 重新生成。

每个供应商一个阅读入口。页面回答四个问题：能反代什么、请求怎么走、实现为什么这样、参考了哪些项目。深入合同和证据仍在 `docs/provider/` 根层。

| 供应商 | 状态 | 一句话说明 |
| --- | --- | --- |
| [Anthropic Claude](anthropic.md) | Stable | Claude Messages 原生反代与 Claude Code OAuth。 |
| [OpenAI / Codex](openai.md) | Stable | Codex Responses、Chat、WebSocket 与 OAuth 反代。 |
| [Google Gemini](google.md) | Stable API Key；OAuth 隐藏/退役边界 | Gemini `/v1beta/*` 原生入口与模型目录。 |
| [xAI Grok](xai.md) | Stable contract；专项 live_pending | Grok OAuth、Grok Build 与 Composer 反代。 |
| [Muse Code 与 Muse Web](muse.md) | Experimental | 设备授权、固定账号推理与网页媒体任务。 |
| [Kimi](kimi.md) | OAuth stable contract；API Key experimental | Kimi OAuth 与 Coding API Key 双轨反代。 |
| [Qoder](qoder.md) | Experimental / fixture_verified | Qoder COSY 三凭据 rail 反代。 |
| [Devin](devin.md) | Experimental | Devin OAuth 与 SWE 模型反代。 |
| [CodeBuddy](codebuddy.md) | Experimental / fixture_verified | CodeBuddy 双站 OAuth 反代。 |
| [WorkBuddy](workbuddy.md) | Experimental / fixture_verified | WorkBuddy 双站 OAuth 与资源包反代。 |
| [OpenCode Zen](opencode-zen.md) | Experimental / free lane | OpenCode Zen 免 Key 免费车道。 |
| [Trae](trae.md) | Experimental / fixture_verified | Trae SOLO 与 raw_chat 三通道反代。 |
| [Kiro](kiro.md) | Experimental / fixture_verified | Kiro OAuth、EventStream、prompt cache 反代。 |
| [Amazon Q](amazon-q.md) | Experimental | Amazon Q Developer OAuth 反代。 |
| [Ollama Cloud](ollama.md) | Stable contract | Ollama 订阅设备授权、Cloud key、工具续轮和用量。 |
| [GitHub Copilot](copilot.md) | Experimental / fixture_verified | GitHub Copilot 席位与原生端点桥。 |
| [DeepSeek](deepseek.md) | API Key stable；Web account experimental | DeepSeek API Key 与 Web session/PoW。 |
| [AWS Bedrock](aws-bedrock.md) | Experimental / planned contract | Bedrock Converse 双凭据反代。 |
| [OpenRouter](openrouter.md) | Stable | OpenRouter Messages/Responses 双协议反代。 |
| [NVIDIA](nvidia.md) | Stable | NVIDIA OpenAI-compatible Chat 反代。 |
| [Zhipu GLM](zhipu.md) | Experimental / fixture_verified | Zhipu GLM Coding Plan。 |
| [Alibaba Bailian](bailian.md) | Experimental / fixture_verified | Alibaba Bailian Coding Plan。 |
| [MiniMax](minimax.md) | Experimental / fixture_verified | MiniMax Coding Plan。 |
| [Volcengine](volcengine.md) | Experimental / fixture_verified | Volcengine Coding Plan。 |
| [Xiaomi MiMo](xiaomi-mimo.md) | Experimental / fixture_verified | Xiaomi MiMo Coding Plan。 |
| [Custom Provider](custom.md) | Stable | 自定义 HTTP 上游与协议桥。 |
| [Cursor（已退役）](cursor.md) | Retired / legacy reader | Cursor 退役与 Grok Build 迁移。 |
| [Antigravity / Agy（已退役）](antigravity.md) | Retired | Antigravity/Agy 退役迁移。 |
| [Perplexity Web（隐藏）](perplexity.md) | Hidden / experimental / high risk | Perplexity Web Cookie session 反代。 |
