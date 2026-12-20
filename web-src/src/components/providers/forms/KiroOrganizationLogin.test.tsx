import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { KiroOrganizationLogin } from "./KiroOrganizationLogin";
import { authStartLogin } from "@/lib/api/auth";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@/lib/runtime", () => ({ invokeCommand: invoke }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

let host: HTMLDivElement;
let root: Root;
const complete = vi.fn();
const initial = { stage: "portal", verification_uri: "https://app.kiro.dev/signin", device_code: "flow", expires_in: 600 };
beforeEach(async () => {
  vi.clearAllMocks();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<KiroOrganizationLogin disabled={false} onComplete={complete} onDevice={vi.fn()} />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

async function click(label: string) {
  const button = Array.from(host.querySelectorAll("button")).find((b) => b.textContent === label);
  expect(button?.disabled).toBe(false);
  await act(async () => button!.click());
}

async function paste(value: string) {
  const input = host.querySelector("input[type=password]")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click("kiroOauth.continueLogin");
}

it("submits each manual redirect once, clears callback secrets, and selects the completed account", async () => {
  invoke.mockResolvedValueOnce(initial)
    .mockResolvedValueOnce({ ...initial, stage: "organization", verification_uri: "https://acme.okta.com/oauth2/v1/authorize" })
    .mockResolvedValueOnce({ stage: "complete", accountId: "saved" });
  await click("kiroOauth.newOrganization");
  expect(invoke).toHaveBeenCalledWith("auth_start_login", expect.objectContaining({ kiroLoginProvider: "organization" }));
  await paste("http://localhost:3128/signin/callback?state=first");
  expect((host.querySelector("input") as HTMLInputElement).value).toBe("");
  expect(host.querySelector("a")?.host).toBe("acme.okta.com");
  expect(complete).not.toHaveBeenCalled();
  await paste("http://localhost:3128/oauth/callback?state=second&code=secret");
  expect(complete).toHaveBeenCalledWith("saved");
  expect(invoke).toHaveBeenCalledTimes(3);
  expect(host.textContent).not.toContain("secret");
});

it("revokes a pending handoff on cancel", async () => {
  invoke.mockResolvedValueOnce(initial).mockResolvedValueOnce({});
  await click("kiroOauth.newOrganization");
  await click("common.cancel");
  expect(invoke).toHaveBeenLastCalledWith("auth_cancel_login", { authProvider: "kiro_oauth", deviceCode: "flow" });
  expect(host.querySelector("input[type=password]")).toBeNull();
});

it("forwards explicit IdC settings to the device flow", async () => {
  const idc = { region: "eu-central-1", startUrl: "https://org.awsapps.com/start", issuerUrl: "https://identitycenter.amazonaws.com/ssoins-1234" };
  invoke.mockResolvedValueOnce({});
  await authStartLogin("kiro_oauth", undefined, "device", undefined, undefined, undefined, undefined, undefined, idc);
  expect(invoke).toHaveBeenCalledWith("auth_start_login", expect.objectContaining(idc));
});
