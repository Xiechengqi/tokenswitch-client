#!/usr/bin/env node
// Generate the concise vendor guides under docs/provider/vendors/.
// Source of truth: assets/contract/provider-docs-metadata.json plus the checked-in Provider Registry.
// Run: node scripts/generate-provider-docs.mjs [--check]

import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const check = process.argv.includes("--check");
const readJson = (name) => JSON.parse(readFileSync(path.join(root, name), "utf8"));
const registry = readJson("assets/contract/provider-registry.json");
const archivedTypes = new Set(
  readJson("assets/contract/server-provider-requirements.json").providerTypes
    .filter((entry) => entry.coverageClass === "archived")
    .map((entry) => entry.id),
);
const presentation = readJson("assets/contract/provider-presentation.json");
const metadata = readJson("assets/contract/provider-docs-metadata.json");

assert.equal(metadata.schemaVersion, 1, "provider-docs-metadata schemaVersion must be 1");
assert(Array.isArray(metadata.vendors), "metadata.vendors must be an array");

const profiles = new Map(registry.profiles.map((profile) => [profile.profileId, profile]));
const drivers = new Map(registry.drivers.map((driver) => [driver.driverId, driver]));
const familiesByCategory = new Map();
for (const family of registry.families) {
  const category = presentation.families[family.familyId]?.category;
  if (!category) continue;
  if (!familiesByCategory.has(category)) familiesByCategory.set(category, []);
  familiesByCategory.get(category).push(family);
}

const ignoredCategories = new Set(["legacy_mixed", "unknown"]);
const requiredCategories = Object.keys(presentation.categories).filter((category) => !ignoredCategories.has(category));
const vendors = metadata.vendors;
const bySlug = new Map();
const byCategory = new Map();
for (const vendor of vendors) {
  assert(vendor.slug, "vendor slug is required");
  assert(vendor.title, `${vendor.slug}: title is required`);
  assert(vendor.category, `${vendor.slug}: category is required`);
  assert(!bySlug.has(vendor.slug), `${vendor.slug}: duplicate slug`);
  assert(!byCategory.has(vendor.category), `${vendor.slug}: duplicate category ${vendor.category}`);
  bySlug.set(vendor.slug, vendor);
  byCategory.set(vendor.category, vendor);
  for (const field of ["summary", "features", "implementation", "principles", "acceptance"]) {
    assert(Array.isArray(vendor[field]) ? vendor[field].length > 0 : Boolean(vendor[field]), `${vendor.slug}: ${field} is required`);
  }
  for (const contract of vendor.contracts ?? []) {
    const target = path.join(root, "docs/provider/vendors", contract);
    assert(existsSync(target), `${vendor.slug}: contract link does not exist: ${contract}`);
  }
}
for (const category of requiredCategories) {
  assert(byCategory.has(category), `missing vendor metadata for category ${category}`);
}

function uniq(values) {
  return [...new Set(values.filter(Boolean))];
}
function yesNo(value) {
  return value ? "✓" : "—";
}
function humanList(values) {
  return values.length ? values.join("、") : "—";
}
function appLabel(app) {
  return { claude: "Claude", codex: "Codex", gemini: "Gemini" }[app] ?? app;
}
function familyFacts(vendor) {
  if (Array.isArray(vendor.factRows) && vendor.factRows.length > 0) return vendor.factRows;
  const families = familiesByCategory.get(vendor.category) ?? [];
  return families.map((family) => {
    const surfaces = family.surfaces.map((surface) => {
      const profile = profiles.get(surface.profileId) ?? {};
      const driver = drivers.get(profile.driverBinding?.driverId) ?? {};
      return { surface, profile, driver };
    });
    const apps = uniq(surfaces.map(({ surface }) => appLabel(surface.app)));
    const maturities = uniq(surfaces.map(({ profile }) => profile.maturity));
    const visibilities = uniq(surfaces.map(({ profile }) => profile.visibility));
    const protocols = uniq(surfaces.map(({ driver }) => driver.upstreamProtocol));
    const auth = uniq(surfaces.flatMap(({ driver }) => driver.acceptedAuthSchemes ?? []));
    const credentialModes = uniq(surfaces.map(({ profile }) => profile.credentialPolicy?.mode));
    const capabilities = surfaces.map(({ driver }) => {
      const caps = driver.capabilities ?? {};
      return `${yesNo(caps.stream)}/${yesNo(caps.tools)}/${yesNo(caps.images)}`;
    });
    return {
      family: archivedTypes.has(profiles.get(family.credentialProfileId)?.compatibilityProviderType)
        ? `${family.label}（已归档）`
        : family.label,
      familyId: family.familyId,
      apps: humanList(apps),
      maturity: humanList(maturities),
      visibility: humanList(visibilities),
      protocol: humanList(protocols),
      auth: humanList(auth),
      credentials: humanList(credentialModes),
      capabilities: humanList(uniq(capabilities)),
    };
  });
}
function bullets(items) {
  return items.map((item) => `- ${item}`).join("\n");
}
function referencesTable(vendor) {
  const refs = vendor.references ?? [];
  if (refs.length === 0) {
    return "当前文档没有记录外部实现作为该供应商的协议证据。行为以本仓 Registry、官方接口形状和离线 fixture 为准。";
  }
  const rows = refs.map((ref) => `| ${ref.name} | ${ref.usedFor} | ${ref.notAdopted} |`).join("\n");
  return `| 参考项目或来源 | 借鉴/对照的内容 | 明确未采纳 |\n| --- | --- | --- |\n${rows}`;
}
function contractsList(vendor) {
  const contracts = vendor.contracts ?? [];
  if (contracts.length === 0) return "- 无独立深入合同；以本页、Registry 与覆盖矩阵为入口。";
  return contracts.map((contract) => {
    const label = contract.replace(/^\.\.\//, "").replace(/\.md$/, "");
    return `- [${label}](${contract})`;
  }).join("\n");
}
function mermaid(vendor, facts) {
  const upstream = (vendor.upstreamLabel ?? vendor.title).replace(/[[\]()`]/g, "");
  const derivedApps = uniq(facts.flatMap((fact) => fact.apps.split("、"))).filter((app) => app !== "—").join(" / ");
  const apps = vendor.appsLabel ?? (derivedApps ? `${derivedApps} client` : "Code agent client");
  return `\`\`\`mermaid
flowchart LR
  A[${apps}] --> B[Router Share URL]
  B --> C[签名 Ingress]
  C --> D[Share binding]
  D --> E[Provider Registry Profile]
  E --> F[Driver 与协议适配]
  F --> G[${upstream}]
  G --> H[唯一终态与 usage 记录]
\`\`\``;
}
function vendorDoc(vendor) {
  const facts = familyFacts(vendor);
  const factRows = facts.map((fact) => `| ${fact.family} | ${fact.apps} | ${fact.maturity} | ${fact.protocol} | ${fact.auth} | ${fact.credentials} | ${fact.capabilities} |`).join("\n");
  const status = vendor.status ?? "见 Registry";
  const note = vendor.note ? `\n> ${vendor.note}\n` : "";
  return `# ${vendor.title}

> 状态：**生成**。不要手工编辑。叙述性源数据在 \`assets/contract/provider-docs-metadata.json\`，Registry 事实来自 \`assets/contract/provider-registry.json\`；运行 \`node scripts/generate-provider-docs.mjs\` 重新生成。
>
> 本页是 ${vendor.title} 的单一阅读入口。深入实现合同、协议证据和验收矩阵保持独立，链接见文末。
${note}
## 速览

| 项 | 值 |
| --- | --- |
| 状态 | ${status} |
| 覆盖 Family | ${facts.map((fact) => fact.family).join("；") || "—"} |
| 反代边界 | 显式绑定 Provider/账号；不做账号池、跨账号 failover 或按额度切换 |

${vendor.summary}

## Family 与驱动事实

| Family | App | 成熟度 | 上游协议 | 认证 | 凭据持有 | 流/工具/图片 |
| --- | --- | --- | --- | --- | --- | --- |
${factRows}

流/工具/图片使用 Registry driver capability。它表示驱动具备能力，不代表每个模型或账号都有真实 entitlement。

## 反代功能

${bullets(vendor.features)}

## 请求路径

${mermaid(vendor, facts)}

## 实现架构

${bullets(vendor.implementation)}

## 协议原理

${bullets(vendor.principles)}

## 外部参考与采纳边界

外部项目只作一次协议研究的只读证据。它们不是构建、测试、发布或运行时输入。

${referencesTable(vendor)}

## 验收状态与边界

${bullets(vendor.acceptance)}

## 深入合同与证据

${contractsList(vendor)}
- [Provider coverage](../coverage.md)
- [Protocol evidence](../protocol-evidence.md)
- [Regression matrix](../regression-matrix.md)
`;
}

const outputs = new Map();
const indexRows = vendors
  .slice()
  .sort((a, b) => (a.order ?? 999) - (b.order ?? 999) || a.title.localeCompare(b.title))
  .map((vendor) => `| [${vendor.title}](${vendor.slug}.md) | ${vendor.status ?? "见 Registry"} | ${vendor.short ?? vendor.summary} |`)
  .join("\n");
outputs.set("docs/provider/vendors/README.md", `# 供应商单页导读

> 状态：**生成**。不要手工编辑。运行 \`node scripts/generate-provider-docs.mjs\` 重新生成。

每个供应商一个阅读入口。页面回答四个问题：能反代什么、请求怎么走、实现为什么这样、参考了哪些项目。深入合同和证据仍在 \`docs/provider/\` 根层。

| 供应商 | 状态 | 一句话说明 |
| --- | --- | --- |
${indexRows}
`);

for (const vendor of vendors) {
  outputs.set(`docs/provider/vendors/${vendor.slug}.md`, vendorDoc(vendor));
}

let stale = [];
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
console.log(`provider vendor docs ${check ? "up to date" : "generated"}: ${outputs.size} files`);
