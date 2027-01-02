# Third-party notices

This repository contains code and interface work that was originally adapted
from **CC Switch** (`farion1231/cc-switch`). Those portions are used under the
MIT License:

> MIT License
> Copyright (c) 2025 Jason Young

The complete MIT terms are reproduced below.

The currently reviewed Rust adaptation boundary includes
`src/proxy/cache_injector.rs`, `src/proxy/copilot_optimizer.rs`, and
`src/proxy/copilot_model_map.rs`. These files are maintained and tested in this
repository; attribution does not create a build, test, release, or runtime
dependency on the historical source repository.

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Provider and product icons bundled in the Web application include assets from
`@lobehub/icons-static-svg`, Copyright LobeHub, used under the MIT License.
CodeBuddy and WorkBuddy SVGs were sourced from the fixed magpie revision recorded
in `SOURCE_PROVENANCE.json`; CodeBuddy is attributed there to LobeHub 1.95.1.
The exact WorkBuddy package version is not established. WorkBuddy has an added
viewBox; neither asset requires a runtime fetch from the reference repository.
Brand names and logos remain trademarks of their respective owners.

The FreeHand mark in `assets/third-party/readme-icons/freehand.svg` (README
exporter) and its identical Web copy `web-src/src/icons/extracted/freehand.svg`
is an unmodified copy of
`src/freehand/web/favicon.svg` from microsoft/FreeHand (commit `f0e2395f46d0`),
Copyright (c) Microsoft Corporation, used under the MIT License. Its hash is in
`SOURCE_PROVENANCE.json` (`freehand-product-icon`).

The README exporter uses the Claude Code, Codex, Devin, Antigravity and Trae
color marks from `@lobehub/icons-static-svg` 1.91.0 (MIT, Copyright LobeHub).
The original files in `assets/third-party/readme-icons` retain the package's
filenames and bytes. WorkBuddy and CodeBuddy use the catalog assets credited above.

Rust and JavaScript dependencies retain their own licenses. `Cargo.lock`, the
root `package-lock.json`, and `web-src/package-lock.json` are the authoritative
dependency inventories for a particular build.

The OpenCode 1.19.5 system prompt compatibility text in
`src/proxy/opencode_zen/system-1.19.5.txt` is used under the MIT License,
Copyright (c) 2025 opencode. Its complete terms are reproduced in
`assets/third-party/opencode-system-prompt.LICENSE`. It is a frozen local asset;
the reference checkout is not an input to builds or runtime. The separately
downloaded official Bun 1.4.4 runtime retains its own MIT and bundled third-party
licenses; its fixed artifacts and checksums are recorded in
`assets/contract/opencode-zen-runtime.json`.

The fallback instructions in `assets/third-party/codex-prompt.md` are an
unmodified copy of the [OpenAI Codex prompt](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/models-manager/prompt.md)
at commit `f8cc658d4616a071489aa0d2d67a04b57cb20412`, Copyright 2025 OpenAI.
The [Apache License 2.0](../../assets/third-party/codex-prompt.LICENSE)
and [upstream NOTICE](../../assets/third-party/codex-prompt.NOTICE) accompany
the snapshot. The Client embeds this local text in synthetic Codex CLI model
catalogs. Its SHA-256 is recorded in `SOURCE_PROVENANCE.json`.
