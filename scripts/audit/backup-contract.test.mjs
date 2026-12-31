import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL("../../" + path, import.meta.url), "utf8");

test("backup list contract and storage guides describe status and separate retention limits", () => {
  const contract = JSON.parse(read("assets/contract/web-runtime-contract.json"));
  const list = contract.commands.find(({ name }) => name === "list_db_backups");
  const storage = read("docs/architecture/storage.md");
  for (const field of ["includeStatus", "displayName", "kind", "sizeBytes", "createdAt",
    "lastAutomaticAtMs", "nextAutomaticAtMs", "lastFailure", "otherInstallation",
    "lastDownloadAtMs", "lastRestoreFailure"]) {
    assert.ok(list.notes.includes(field) && storage.includes(field), field);
  }
  for (const guide of [storage, read("docs/guide/alpine-128.md")]) {
    assert.match(guide, /自动备份[^。]*3 份|3 份自动备份/);
    assert.match(guide, /恢复前[^。]*另留[^。]*3 份/);
    assert.match(guide, /手动备份和改过名的备份不会自动删除/);
  }
});
