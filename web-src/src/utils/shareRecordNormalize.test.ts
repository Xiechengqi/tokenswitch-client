import { describe, expect, it } from "vitest";
import { normalizeShareRecord } from "./shareRecordNormalize";

describe("normalizeShareRecord", () => {
  it("uses createdAtMs before legacy creation time", () => {
    const createdAtMs = Date.UTC(2026, 1, 3, 4, 5, 6);
    const share = normalizeShareRecord({ id: "s", createdAtMs, createdAt: "2020-01-01T00:00:00Z" });
    expect(share?.createdAt).toBe("2026-02-03T04:05:06.000Z");
  });

  it("leaves missing or invalid times empty on repeated reads", () => {
    for (const createdAtMs of [undefined, 0, -1, "invalid", 1e20]) {
      const raw = { id: "s", createdAtMs };
      const first = normalizeShareRecord(raw);
      expect(first).toMatchObject({ createdAt: null, expiresAt: null });
      expect(first?.createdAt).not.toBe(new Date().toISOString());
      expect(normalizeShareRecord(raw)).toEqual(first);
    }
  });

  it("keeps only enabled bound apps and respects an empty selection", () => {
    const raw = { id: "s", bindings: { claude: "b", codex: "b" } };
    expect(normalizeShareRecord({ ...raw, enabledApps: ["codex", "gemini"] })?.enabledApps).toEqual(["codex"]);
    expect(normalizeShareRecord({ ...raw, enabledApps: [] })?.enabledApps).toEqual([]);
  });
});
