import { afterEach, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { ShareRecord } from "@/lib/api/share";
import { TenantSetup, tenantRouterOrigin } from "./TenantSetup";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
afterEach(() => { vi.unstubAllGlobals(); });

it("uses only a login link for the current tenant lease", () => {
  const link = "https://router.test/client-market/leases/r/open";
  expect(tenantRouterOrigin(link, "r")).toBe("https://router.test");
  expect(tenantRouterOrigin(link, "b")).toBeNull();
  expect(tenantRouterOrigin("javascript:void(0)", "r")).toBeNull();
  expect(tenantRouterOrigin("https://a:b@router.test/client-market/leases/r/open", "r")).toBeNull();
});

it("guides the tenant from a new Provider to Share configuration and Router access", async () => {
  const props = { leaseId: "r", add: vi.fn(), configure: vi.fn() };
  const bundle = { id: "b", name: "First" } as ProviderBundleView;
  const root = createRoot(document.body.appendChild(document.createElement("div")));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await act(async () => root.render(<TenantSetup {...props} bundles={[]} shares={[]} />));
  document.querySelector("button")!.click();
  expect(props.add).toHaveBeenCalledTimes(1);
  await act(async () => root.render(<TenantSetup {...props} bundles={[bundle]} shares={[]} />));
  document.querySelector("button")!.click();
  expect(props.configure).toHaveBeenCalledWith(bundle);
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({
    workspaceRole: "tenant", openUrl: "https://router.test/client-market/leases/r/open",
  })));
  const share = { id: "s&x", status: "active", subdomain: "shared", autoStart: true, name: "Shared", apiKey: "never-in-link" } as ShareRecord;
  await act(async () => root.render(<TenantSetup {...props} bundles={[bundle]} shares={[share]} />));
  const link = document.querySelector("a")!;
  expect(link.getAttribute("href")).toBe("https://router.test/?tab=mine&focusKind=share&focusId=s%26x&action=connect");
  await act(async () => root.unmount());
});
