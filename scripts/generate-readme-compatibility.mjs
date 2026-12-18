// Publish the public catalog and both README blocks from the same audited reviews.
// No credentials, live observations, network access or frontend build required.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { catalog, publishCompatibility } from "./generate-agent-client-compatibility.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = (name) => JSON.parse(readFileSync(path.join(root, name), "utf8"));
const presentation = read("assets/generated/provider-presentation.json");
const labels = new Map(read("assets/contract/provider-registry.json").families.map((f) => [f.familyId, f.label]));
// Local product marks: the LobeHub set plus FreeHand's own MIT favicon.
const PRODUCT_ICON_SOURCES = new Set(["readme-product-icons", "freehand-product-icon"]);
const products = Object.assign({}, ...read("SOURCE_PROVENANCE.json").adaptedSources
  .filter((s) => PRODUCT_ICON_SOURCES.has(s.id)).map((s) => s.icons));
const sha = (value) => createHash("sha256").update(value).digest("hex");
const assetDir = "docs/assets/compatibility";
const start = "<!-- BEGIN GENERATED AGENT COMPATIBILITY -->";
const end = "<!-- END GENERATED AGENT COMPATIBILITY -->";
const docs = "https://github.com/Xiechengqi/tokenswitch-client/blob/main/docs/provider";
const siteNames = { cn: "中国站", intl: "国际站" };
// Some Registry families already encode the region in their identity, even
// when their product labels are identical (for example, both Bailian plans).
const regions = { cn: "中国站", global: "国际站", sgp: "新加坡站" };

function familyScope(id, name) {
  const region = regions[id.split("_").at(-1)];
  if (region) return region;
  const label = labels.get(id);
  return label.startsWith(name.en + " ") ? label.slice(name.en.length + 1) : label;
}

// The public catalog is ordered by specificity, date, version, then conservative
// verdict. Pick the current record BEFORE filtering out failures and partials.
function supportedClients(reviews, site) {
  const current = new Map();
  for (const review of reviews) {
    if (review.site && review.site !== site) continue;
    const key = [review.app, review.client, review.protocol].join("/");
    if (!current.has(key)) current.set(key, review);
  }
  const supported = new Set();
  const blocked = new Set();
  for (const row of current.values()) {
    // A README has no deployed Client build. Never promise version-gated support.
    if (row.status !== "supported" || row.minClientVersion) blocked.add(row.client);
    else if (row.verificationLevel !== "fixture_verified") supported.add(row.client);
  }
  for (const client of blocked) supported.delete(client);
  return supported;
}

export function matrix(data) {
  const active = new Set(data.surfaces.map((s) => s.familyId));
  const rows = [];
  for (const [category, name] of Object.entries(presentation.categories)) {
    const families = [...active].filter((id) => presentation.families[id].category === category);
    for (const id of families) {
      const reviews = data.entries.filter((e) => e.familyId === id);
      if (!reviews.length) continue;
      const sites = reviews.some((e) => e.site) ? Object.keys(siteNames) : [undefined];
      for (const site of sites) {
        const clients = supportedClients(reviews, site);
        if (!clients.size) continue;
        // Never extend one credential type's review to its siblings.
        const scope = [families.length > 1 && familyScope(id, name), siteNames[site]].filter(Boolean);
        const label = name.zh + (scope.length ? `（${scope.join("，")}）` : "");
        const icon = category === "trae" ? "trae" : presentation.families[id].icon;
        rows.push({ label, clients, icon });
      }
    }
  }
  const columns = data.families.filter((c) => rows.some((r) => r.clients.has(c.key)));
  assert.equal(new Set(rows.map((r) => r.label)).size, rows.length, "ambiguous provider label");
  assert.equal(new Set(columns.map((c) => c.displayName)).size, columns.length, "duplicate Agent");
  return { rows, columns };
}

function iconFile(key) {
  assert(/^[a-z0-9-]+$/.test(key), "invalid icon key");
  // Render the same green check on browsers without a color emoji font.
  if (key === "supported") {
    return ["supported.svg", Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><rect x="1" y="1" width="18" height="18" rx="4" fill="#16843d"/><path d="m5.3 10 3.2 3.3 6.3-6.6" fill="none" stroke="#fff" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/></svg>')];
  }
  if (key === "pi") {
    // Match the plain pi mark used by Router.
    return ["pi.svg", Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="none" stroke="#75849a" stroke-width="3" stroke-linecap="round" d="M3 6h18M8 6v6q0 5-3 7M16 6v10q0 4 4 3"/></svg>')];
  }
  const product = products[key];
  const icon = product ?? presentation.icons[key];
  assert(icon, `missing icon for ${key}`);
  const bytes = product ? readFileSync(path.join(root, "assets/third-party/readme-icons", product.name))
    : icon.mode === "image" ? Buffer.from(icon.content.split(",")[1], "base64") : Buffer.from(icon.content);
  assert.equal(sha(bytes), icon.sha256, `icon hash mismatch for ${key}`);
  if (icon.content?.startsWith("data:image/png;")) return [key + ".png", bytes];
  const svg = bytes.toString("utf8");
  assert(/<svg\b/.test(svg) && !/<(?:script|foreignObject|image)\b|\bon\w+\s*=|(?:href|src)\s*=\s*["'](?!#)/i.test(svg),
    `unsafe SVG for ${key}`);
  // An external SVG cannot inherit the README's foreground color.
  return [key + ".svg", Buffer.from(svg.replaceAll("currentColor", "#75849a"))];
}

function cell(label) {
  return label.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll("|", "&#124;").replace(/[\r\n]/g, " ");
}

export function readmeAssets(data) {
  const { rows, columns } = matrix(data);
  const files = new Map();
  const icons = {};
  function image(key, size, alt = "") {
    const [name, bytes] = iconFile(key);
    files.set(`${assetDir}/${name}`, bytes);
    icons[name] = sha(bytes);
    return `<img src="${assetDir}/${name}" width="${size}" height="${size}" alt="${alt}">`;
  }
  const line = (cells) => "| " + cells.join(" | ") + " |";
  const lines = [start, "", "## 供应商与 Agent 客户端兼容性", ""];
  if (rows.length) {
    const check = image("supported", 18, "✅");
    lines.push(line(["供应商", ...columns.map((c) =>
      image(c.key === "gemini-cli" ? "gemini" : c.key, 22) + "<br>" + cell(c.displayName))]));
    lines.push(line([":---", ...columns.map(() => ":---:")]));
    for (const row of rows) {
      lines.push(line([image(row.icon, 20) + "&nbsp;**" + cell(row.label) + "**",
        ...columns.map((c) => row.clients.has(c.key) ? check : "")]));
    }
    lines.push("", "勾选表示已通过兼容性审核，依据包括请求重放、受控测试或真实环境测试。空白表示尚未确认完整支持。", "");
  } else {
    lines.push("暂无通过兼容性审核的组合。", "");
  }
  lines.push(`[查看版本、模型和验证范围](${docs}/coverage.md#agent-client-compatibility) · [全部供应商](${docs}/vendors/README.md)`, "", end);
  const block = lines.join("\n");
  const manifest = { catalogVersion: data.catalogVersion, presentationVersion: presentation.catalogVersion, blockSha256: sha(block), icons };
  files.set(`${assetDir}/manifest.json`, JSON.stringify(manifest, null, 2) + "\n");
  return { files, block };
}

export function replaceBlock(text, block) {
  const from = text.indexOf(start);
  const to = text.indexOf(end);
  assert(from >= 0 && to > from && from === text.lastIndexOf(start) && to === text.lastIndexOf(end),
    "README.md needs exactly one ordered pair of compatibility markers");
  const newline = text.includes("\r\n") ? "\r\n" : "\n";
  return text.slice(0, from) + block.replaceAll("\n", newline) + text.slice(to + end.length);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { files, block } = readmeAssets(catalog);
  publishCompatibility((dir, router) => {
    if (router) {
      const local = JSON.parse(readFileSync(path.join(dir, "frontend/lib/generated/provider-presentation.json"), "utf8"));
      assert.equal(local.catalogVersion, presentation.catalogVersion, "sync provider presentation before exporting");
    }
    const text = readFileSync(path.join(dir, "README.md"), "utf8");
    return [...files, ["README.md", replaceBlock(text, block)]];
  });
}
