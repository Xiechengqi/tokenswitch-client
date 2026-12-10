#!/usr/bin/env node
// Generate repository-owned SVG diagrams used by README.md and docs/provider/README.md.
// Run: node scripts/generate-docs-visuals.mjs [--check]

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const check = process.argv.includes("--check");

const systemSvg = `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="560" viewBox="0 0 1200 560" role="img" aria-labelledby="title desc">
<title id="title">tokenswitch-client system topology</title>
<desc id="desc">Management plane and data plane of tokenswitch-client</desc>
<style>
  .bg{fill:#f8fafc}.lane{fill:#ffffff;stroke:#cbd5e1;stroke-width:2;rx:18}.box{fill:#eff6ff;stroke:#2563eb;stroke-width:2}.router{fill:#ecfdf5;stroke:#059669}.server{fill:#fff7ed;stroke:#ea580c}.provider{fill:#f5f3ff;stroke:#7c3aed}.warn{fill:#fef2f2;stroke:#dc2626}.txt{font-family:ui-sans-serif,system-ui,-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans CJK SC','Microsoft YaHei',sans-serif;fill:#0f172a}.small{font-size:18px}.body{font-size:21px}.title{font-size:28px;font-weight:700}.laneTitle{font-size:22px;font-weight:700}.arrow{stroke:#475569;stroke-width:3;fill:none;marker-end:url(#arrow)}.dash{stroke-dasharray:8 7}.note{font-size:17px;fill:#475569}
</style>
<defs><marker id="arrow" markerWidth="12" markerHeight="12" refX="10" refY="6" orient="auto"><path d="M2,2 L10,6 L2,10 Z" fill="#475569"/></marker></defs>
<rect class="bg" width="1200" height="560"/>
<text x="600" y="46" text-anchor="middle" class="txt title">tokenswitch-client：管理面与数据面分离</text>
<rect x="35" y="78" width="1130" height="178" rx="18" class="lane"/>
<text x="60" y="112" class="txt laneTitle">管理面 · 只服务操作者</text>
<rect x="70" y="140" width="190" height="74" rx="14" class="box"/>
<text x="165" y="170" text-anchor="middle" class="txt body">Browser / operator</text><text x="165" y="197" text-anchor="middle" class="txt small">Web 管理</text>
<path class="arrow" d="M260 177 H350"/>
<rect x="350" y="140" width="250" height="74" rx="14" class="server"/>
<text x="475" y="170" text-anchor="middle" class="txt body">tokenswitch-client:15721</text><text x="475" y="197" text-anchor="middle" class="txt small">HTTP API + static Web UI</text>
<path class="arrow" d="M600 177 H690"/>
<rect x="690" y="140" width="230" height="74" rx="14" class="box"/>
<text x="805" y="170" text-anchor="middle" class="txt body">控制面</text><text x="805" y="197" text-anchor="middle" class="txt small">provider · account · share · usage</text>
<rect x="950" y="140" width="180" height="74" rx="14" class="warn"/>
<text x="1040" y="170" text-anchor="middle" class="txt body">不开放推理</text><text x="1040" y="197" text-anchor="middle" class="txt small">no public inference</text>
<rect x="35" y="292" width="1130" height="228" rx="18" class="lane"/>
<text x="60" y="326" class="txt laneTitle">数据面 · Router 签名后才进入 Server</text>
<rect x="55" y="360" width="165" height="82" rx="14" class="box"/>
<text x="137" y="391" text-anchor="middle" class="txt body">Code Agent</text><text x="137" y="418" text-anchor="middle" class="txt small">Claude / Codex / Gemini</text>
<path class="arrow" d="M220 401 H280"/>
<rect x="280" y="360" width="180" height="82" rx="14" class="router"/>
<text x="370" y="391" text-anchor="middle" class="txt body">Router Share URL</text><text x="370" y="418" text-anchor="middle" class="txt small">验签 + IngressContext</text>
<path class="arrow" d="M460 401 H520"/>
<rect x="520" y="360" width="180" height="82" rx="14" class="router"/>
<text x="610" y="391" text-anchor="middle" class="txt body">SSH reverse tunnel</text><text x="610" y="418" text-anchor="middle" class="txt small">signed ingress</text>
<path class="arrow" d="M700 401 H760"/>
<rect x="760" y="360" width="185" height="82" rx="14" class="server"/>
<text x="852" y="391" text-anchor="middle" class="txt body">Share binding</text><text x="852" y="418" text-anchor="middle" class="txt small">固定 Provider + 账号</text>
<path class="arrow" d="M945 401 H1000"/>
<rect x="1000" y="360" width="145" height="82" rx="14" class="provider"/>
<text x="1072" y="391" text-anchor="middle" class="txt body">上游供应商</text><text x="1072" y="418" text-anchor="middle" class="txt small">OAuth / API key</text>
<path class="arrow dash" d="M852 442 V482 H610 V442"/>
<text x="730" y="503" text-anchor="middle" class="txt note">usage · 唯一终态 · 取消所有权 · 有界恢复；不按额度或错误切换账号</text>
</svg>
`;

const runtimeSvg = `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="600" viewBox="0 0 1200 600" role="img" aria-labelledby="title desc">
<title id="title">Provider runtime pipeline</title>
<desc id="desc">How a signed share request becomes an upstream provider request</desc>
<style>
 .bg{fill:#f8fafc}.box{fill:#fff;stroke:#2563eb;stroke-width:2}.domain{fill:#eff6ff}.proxy{fill:#fff7ed;stroke:#ea580c}.evidence{fill:#ecfdf5;stroke:#059669}.stop{fill:#fef2f2;stroke:#dc2626}.txt{font-family:ui-sans-serif,system-ui,-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans CJK SC','Microsoft YaHei',sans-serif;fill:#0f172a}.title{font-size:28px;font-weight:700}.body{font-size:20px}.small{font-size:16px}.note{font-size:17px;fill:#475569}.arrow{stroke:#475569;stroke-width:3;fill:none;marker-end:url(#arrow)}
</style>
<defs><marker id="arrow" markerWidth="12" markerHeight="12" refX="10" refY="6" orient="auto"><path d="M2,2 L10,6 L2,10 Z" fill="#475569"/></marker></defs>
<rect width="1200" height="600" class="bg"/>
<text x="600" y="45" text-anchor="middle" class="txt title">Provider 反代运行时：从签名请求到上游终态</text>
<rect x="45" y="90" width="160" height="82" rx="14" class="box"/><text x="125" y="122" text-anchor="middle" class="txt body"> signed ingress</text><text x="125" y="149" text-anchor="middle" class="txt small">Router 注入身份</text>
<path class="arrow" d="M205 131 H245"/>
<rect x="245" y="90" width="160" height="82" rx="14" class="box"/><text x="325" y="122" text-anchor="middle" class="txt body">Share binding</text><text x="325" y="149" text-anchor="middle" class="txt small">app + provider + user</text>
<path class="arrow" d="M405 131 H445"/>
<rect x="445" y="90" width="170" height="82" rx="14" class="box domain"/><text x="530" y="122" text-anchor="middle" class="txt body">Registry Profile</text><text x="530" y="149" text-anchor="middle" class="txt small">Family / Driver / Surface</text>
<path class="arrow" d="M615 131 H655"/>
<rect x="655" y="90" width="170" height="82" rx="14" class="box domain"/><text x="740" y="122" text-anchor="middle" class="txt body">Runtime plan</text><text x="740" y="149" text-anchor="middle" class="txt small">endpoint · credential · model</text>
<path class="arrow" d="M825 131 H865"/>
<rect x="865" y="90" width="140" height="82" rx="14" class="box proxy"/><text x="935" y="122" text-anchor="middle" class="txt body">Driver</text><text x="935" y="149" text-anchor="middle" class="txt small">上游协议</text>
<path class="arrow" d="M1005 131 H1045"/>
<rect x="1045" y="90" width="120" height="82" rx="14" class="box proxy"/><text x="1105" y="122" text-anchor="middle" class="txt body">Adapter</text><text x="1105" y="149" text-anchor="middle" class="txt small">请求/响应转换</text>
<rect x="90" y="245" width="230" height="96" rx="14" class="stop"/><text x="205" y="280" text-anchor="middle" class="txt body">固定身份栅栏</text><text x="205" y="307" text-anchor="middle" class="txt small">Provider revision · 账号代次</text><text x="205" y="330" text-anchor="middle" class="txt small">token generation</text>
<rect x="365" y="245" width="230" height="96" rx="14" class="stop"/><text x="480" y="280" text-anchor="middle" class="txt body">无故障转移</text><text x="480" y="307" text-anchor="middle" class="txt small">不按 quota / cooldown / 错误</text><text x="480" y="330" text-anchor="middle" class="txt small">切换账号或供应商</text>
<rect x="640" y="245" width="230" height="96" rx="14" class="evidence"/><text x="755" y="280" text-anchor="middle" class="txt body">严格终态</text><text x="755" y="307" text-anchor="middle" class="txt small">terminal + EOF + 唯一结果</text><text x="755" y="330" text-anchor="middle" class="txt small">post-commit 不重放</text>
<rect x="915" y="245" width="230" height="96" rx="14" class="evidence"/><text x="1030" y="280" text-anchor="middle" class="txt body">usage 与审计</text><text x="1030" y="307" text-anchor="middle" class="txt small">请求生命周期 · 重试 · 模型</text><text x="1030" y="330" text-anchor="middle" class="txt small">SQLite 权威记录</text>
<path class="arrow" d="M1105 172 V210 H1105"/>
<rect x="970" y="405" width="175" height="82" rx="14" class="box proxy"/><text x="1057" y="437" text-anchor="middle" class="txt body">上游供应商</text><text x="1057" y="464" text-anchor="middle" class="txt small">OAuth / API key / session</text>
<path class="arrow" d="M970 446 H900"/>
<rect x="725" y="405" width="175" height="82" rx="14" class="box proxy"/><text x="812" y="437" text-anchor="middle" class="txt body">协议门禁</text><text x="812" y="464" text-anchor="middle" class="txt small">schema · SSE · tool · usage</text>
<path class="arrow" d="M725 446 H655"/>
<rect x="480" y="405" width="175" height="82" rx="14" class="box domain"/><text x="567" y="437" text-anchor="middle" class="txt body">有限恢复</text><text x="567" y="464" text-anchor="middle" class="txt small">同账号 401 refresh 一次</text>
<path class="arrow" d="M480 446 H410"/>
<rect x="235" y="405" width="175" height="82" rx="14" class="box"/><text x="322" y="437" text-anchor="middle" class="txt body">下游响应</text><text x="322" y="464" text-anchor="middle" class="txt small">JSON / SSE / WebSocket</text>
<text x="600" y="552" text-anchor="middle" class="txt note">外部参考项目只提供冻结协议证据；运行时只执行本仓 Registry、Driver 与 Adapter。</text>
</svg>
`;

const outputs = new Map([
  ["docs/assets/tokenswitch-system.svg", systemSvg],
  ["docs/assets/provider-runtime.svg", runtimeSvg],
]);
const stale = [];
for (const [rel, content] of outputs) {
  const target = path.join(root, rel);
  if (check) {
    if (!existsSync(target) || readFileSync(target, "utf8") !== content) stale.push(rel);
  } else {
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, content);
  }
}
if (check && stale.length) {
  for (const rel of stale) console.error(`${rel} is stale`);
  process.exit(1);
}
console.log(`docs visuals ${check ? "up to date" : "generated"}: ${outputs.size} files`);
