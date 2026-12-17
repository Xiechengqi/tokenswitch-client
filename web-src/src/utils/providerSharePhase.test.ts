import { describe, expect, it } from "vitest";
import {
  getProviderCardShareDisplayStatus,
  getProviderSharePhase,
  isShareRunning,
} from "@/utils/shareUtils";
import { normalizeShareRecord } from "./shareRecordNormalize";

describe("isShareRunning", () => {
  it("requires active status and tunnel endpoint", () => {
    expect(
      isShareRunning({
        status: "active",
        tunnelUrl: "https://example.tokenswitch.com",
      }),
    ).toBe(true);
    expect(
      isShareRunning({
        status: "paused",
        tunnelUrl: "https://example.tokenswitch.com",
      }),
    ).toBe(false);
    expect(isShareRunning({ status: "active", tunnelUrl: null })).toBe(false);
  });
});

describe("getProviderCardShareDisplayStatus", () => {
  it("maps share records to compact card statuses", () => {
    expect(
      getProviderCardShareDisplayStatus({
        status: "active",
        tunnelUrl: "https://example.tokenswitch.com",
      }),
    ).toBe("sharing");
    expect(
      getProviderCardShareDisplayStatus({
        status: "active",
        tunnelUrl: null,
      }),
    ).toBe("closed");
    expect(
      getProviderCardShareDisplayStatus({
        status: "paused",
        tunnelUrl: "https://example.tokenswitch.com",
      }),
    ).toBe("closed");
    expect(getProviderCardShareDisplayStatus({ status: "expired" })).toBe(
      "expired",
    );
    expect(getProviderCardShareDisplayStatus({ status: "exhausted" })).toBe(
      "exhausted",
    );
  });
});

describe("getProviderSharePhase", () => {
  it("maps share records to card phases", () => {
    expect(getProviderSharePhase(null)).toBe("not_created");
    expect(
      getProviderSharePhase({
        status: "active",
        tunnelUrl: "https://example.tokenswitch.com",
      } as never),
    ).toBe("sharing");
    expect(
      getProviderSharePhase({
        status: "paused",
        tunnelUrl: "https://example.tokenswitch.com",
      } as never),
    ).toBe("stopped");
  });
});

it.each(["expired", "paused", "exhausted"])("preserves %s despite autoStart", (status) => {
  expect(normalizeShareRecord({ id: "private", status, autoStart: true, personalOnly: true }))
    .toMatchObject({ status, personalOnly: true });
});
