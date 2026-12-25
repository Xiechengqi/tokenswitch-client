<h1 align="center">tokenswitch-client</h1>

<p align="center"><strong>A desktop-free code-agent token server with web management, provider reverse proxying, and Share/Router connectivity.</strong></p>

<p align="center"><a href="../README.md">中文</a> · <strong>English</strong></p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-async-000000?style=flat-square&logo=rust">
  <img alt="Apps" src="https://img.shields.io/badge/Claude%20%2F%20Codex%20%2F%20Gemini-proxy-2563eb?style=flat-square">
  <img alt="Runtime" src="https://img.shields.io/badge/runtime-binary%20%2B%20web-16a34a?style=flat-square">
  <img alt="Storage" src="https://img.shields.io/badge/storage-SQLite%20%2B%20JSON-0f766e?style=flat-square">
  <a href="https://deepwiki.com/Xiechengqi/tokenswitch-client"><img alt="Ask DeepWiki" src="https://deepwiki.com/badge.svg"></a>
</p>

<p align="center">
  <a href="https://tokenswitch.org">Website</a> ·
  <a href="https://docs.tokenswitch.org">System documentation</a> ·
  <a href="https://github.com/Xiechengqi/tokenswitch-router">tokenswitch-router</a>
</p>

![System topology](assets/tokenswitch-system.svg)

## What this is

`tokenswitch-client` is an independent server product. It owns provider accounts and credentials, forwards Claude Code, Codex CLI, and Gemini-format requests through Router Share URLs to upstream providers, and provides a web control plane, usage metering, backups, and Router tunnels.

It is not a runtime mode of the desktop repository. Builds, tests, and runtime behavior never read external provider projects. The Tauri desktop shell, Claude Desktop profile writes, MCP, skills, session manager, and desktop installer assets are outside the product boundary.

## Quick start

```bash
cargo run -- --host 0.0.0.0 --port 15721
# Open http://127.0.0.1:15721 and complete setup
```

Production deployment, configuration, and Router integration:

- [Getting started](guide/getting-started.md)
- [Configuration reference](guide/configuration.md)
- [Deployment](guide/deployment.md)
- [Router integration](guide/router-integration.md)
- [Token Market listings and selling hours](https://docs.tokenswitch.org/token-market/selling/) · [Share access and execution checks](share/access-policy.md)

## Core capabilities

| Capability | Description |
| --- | --- |
| Control plane | Setup, Router account sign-in and API tokens; web UI for providers, accounts, shares, usage, router, backup, and diagnostics |
| Multi-protocol proxying | Claude Messages, Codex Responses/Chat/WebSocket, Gemini `/v1beta/*`, and OpenAI-compatible model endpoints |
| Server-native OAuth | Account lifecycles for Claude, Codex, Copilot, Kiro, Grok, Kimi, Qoder, Buddy, Trae, Devin, and others |
| Fixed bindings | Each Share binds exactly one provider and account; no account pool or cross-account failover |
| Router integration | Installation registration, client/share tunnels, descriptor sync, pending edits, usage sync, and log sync |
| Token Market | List a Share from the bound Router. Select APIs, models, quotas and hours. Client verifies consent and signed orders. The market role is read-only in the grants table. |
| Usage metering | Request lifecycle, surface, share/user, actual model, retry, latency, and token observations |
| Secure persistence | SQLite authority, atomic JSON writes, XChaCha20-Poly1305 credential encryption, and pre-restore backup snapshots |
| Observability | Authenticated SSE, `/metrics`, `/version`, request audit, and release readiness scripts |

## Code agent entrances

All paths are relative to the same Router Share URL. Port `:15721` does not expose a public inference API.

| Entrance | Path | Description |
| --- | --- | --- |
| Claude Code | `POST /v1/messages` | Anthropic Messages; can bridge to other upstreams |
| Codex CLI | `POST /v1/responses`, `POST /v1/chat/completions`, Responses WebSocket, images | Responses/Chat conversion and Codex OAuth |
| Gemini-format API | `POST /v1beta/*` | Gemini Native and model catalog |
| OpenAI-compatible | `GET /v1/models`, `GET /models` | Model listing and probes |

The complete matrix is in [Provider coverage](provider/coverage.md) and the [regression matrix](provider/regression-matrix.md).

## Provider documentation

Each provider has one concise page covering reverse-proxy capabilities, request flow, implementation architecture, protocol principles, external references, and explicitly rejected behavior.

- [Provider guide index](provider/vendors/README.md)
- [Provider documentation guide](provider/README.md)
- Core examples: [Anthropic](provider/vendors/anthropic.md) · [OpenAI / Codex](provider/vendors/openai.md) · [Google Gemini](provider/vendors/google.md)
- OAuth examples: [Grok](provider/vendors/xai.md) · [Kimi](provider/vendors/kimi.md) · [Qoder](provider/vendors/qoder.md) · [Copilot](provider/vendors/copilot.md)

External projects are used only as frozen protocol evidence. The reference and non-adoption boundary is documented in each provider page. Attribution lives in [SOURCE_PROVENANCE.json](../SOURCE_PROVENANCE.json) and the [third-party notices](legal/third-party-notices.md).

## Architecture at a glance

![Provider reverse-proxy runtime](assets/provider-runtime.svg)

Key invariants:

1. A signed Router Share URL is the only inference entrance.
2. The Provider Registry determines provider identity, profile, driver, surface, and runtime policy.
3. Each request pins the provider revision, account generation, and credential generation at start.
4. Strict terminal states, cancellation ownership, and usage records define recovery boundaries.
5. Real-account acceptance cannot be replaced by fixtures or external project evidence.

The full architecture is in [Architecture overview](architecture/overview.md).

## Development verification

```bash
cargo fmt --check
cargo check
cargo test
node scripts/audit/audit-provider-coverage.mjs --check
node scripts/audit/audit-ui-provider-matrix.mjs --check
scripts/smoke/smoke-local.sh
RUN_TESTS=0 RUN_REAL=0 scripts/release-readiness.sh
```

Project conventions are in [AGENTS.md](../AGENTS.md). The complete documentation index is [docs/README.md](README.md).
