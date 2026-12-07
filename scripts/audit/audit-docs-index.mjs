#!/usr/bin/env node
// Docs hygiene audit:
//   1. the repository root holds no markdown besides README.md and agent instruction files;
//   2. every in-repo markdown link inside docs/, README.md and AGENTS.md resolves to a file that
//      exists. docs/history/ is frozen and may cite code that has since been deleted;
//   3. every doc under docs/ is registered in the docs/README.md index;
//   4. every docs/history/*.md carries the archived banner.
// Run: node scripts/audit/audit-docs-index.mjs

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const docsDir = path.join(repoRoot, "docs");
const indexPath = path.join(docsDir, "README.md");

const ROOT_MARKDOWN = new Set(["README.md", "AGENTS.md", "CLAUDE.md"]);
// remaining-work-index.md is a local-only (gitignored) work list; provider-fixtures is data.
const UNINDEXED = new Set(["docs/README.md", "docs/remaining-work-index.md"]);
const UNSCANNED_DIRS = new Set(["docs/provider-fixtures"]);
const ARCHIVE_BANNER = "归档文档 · 只读 · 不代表当前实现";

const failures = [];

// --- 1. root stays clean ------------------------------------------------------
const rootDocs = [];
for (const entry of fs.readdirSync(repoRoot, { withFileTypes: true })) {
  if (!entry.isFile() || !entry.name.toLowerCase().endsWith(".md")) continue;
  if (ROOT_MARKDOWN.has(entry.name)) rootDocs.push(entry.name);
  else failures.push(`${entry.name}: documents live under docs/, not the repository root`);
}

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    const rel = path.relative(repoRoot, full).split(path.sep).join("/");
    if (entry.isDirectory()) {
      if (UNSCANNED_DIRS.has(rel)) continue;
      walk(full, out);
    } else if (entry.name.endsWith(".md")) {
      out.push(rel);
    }
  }
  return out;
}

const docFiles = fs.existsSync(docsDir) ? walk(docsDir).sort() : [];

// --- 2. link resolution -------------------------------------------------------
const LINK_RE = /\[[^\]]*\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)/g;
let linkCount = 0;

const linkChecked = [...docFiles.filter((rel) => !rel.startsWith("docs/history/")), ...rootDocs.filter((name) => name !== "CLAUDE.md")];
for (const rel of linkChecked) {
  const text = fs.readFileSync(path.join(repoRoot, rel), "utf8");
  for (const match of text.matchAll(LINK_RE)) {
    const raw = match[1];
    if (/^([a-z]+:|#|\/)/i.test(raw)) continue;
    const target = decodeURI(raw.split("#")[0]);
    if (!target) continue;
    const resolved = path.resolve(path.dirname(path.join(repoRoot, rel)), target);
    if (path.relative(repoRoot, resolved).startsWith("..")) continue;
    linkCount += 1;
    if (!fs.existsSync(resolved)) {
      failures.push(`${rel}: broken link -> ${raw}`);
    }
  }
}

// --- 3. index completeness ----------------------------------------------------
if (!fs.existsSync(indexPath)) {
  failures.push("docs/README.md is missing; it is the required docs index");
} else {
  const index = fs.readFileSync(indexPath, "utf8");
  for (const rel of docFiles) {
    if (UNINDEXED.has(rel)) continue;
    const fromIndex = rel.replace(/^docs\//, "");
    if (!index.includes(`(${fromIndex})`)) {
      failures.push(`${rel}: not registered in docs/README.md (expected a link to \`${fromIndex}\`)`);
    }
  }
}

// --- 4. archive banners -------------------------------------------------------
for (const rel of docFiles.filter((f) => f.startsWith("docs/history/"))) {
  const text = fs.readFileSync(path.join(repoRoot, rel), "utf8");
  if (!text.includes(ARCHIVE_BANNER)) {
    failures.push(`${rel}: missing the archived banner required for docs/history/`);
  }
}

if (failures.length > 0) {
  for (const line of failures) console.error(`[docs] ${line}`);
  console.error(`docs index audit failed with ${failures.length} problem(s)`);
  process.exit(1);
}

console.log(`docs index audit ok (files=${docFiles.length + rootDocs.length} links=${linkCount})`);
