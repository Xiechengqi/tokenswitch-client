import { act } from "react";
import { createRoot } from "react-dom/client";
import { it, expect, vi } from "vitest";
import { DeepSeekAccountSection } from "./DeepSeekAccountSection";

const mocks = vi.hoisted(() => ({ verify: vi.fn(), save: vi.fn() }));
vi.mock("@/lib/api", () => ({
  authApi: { deepseekAccountVerify: mocks.verify },
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("./hooks/useDeepSeekAccount", () => ({
  useDeepSeekAccount: () => ({
    accounts: [{ id: "bound", login: "example" }],
    hasAnyAccount: true,
    defaultAccountId: "bound",
    addAccount: mocks.save,
  }),
}));

it("checks the stored token without reading it and replaces the same account", async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const click = async (key: string) => {
    const button = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === key,
    );
    expect(button).toBeDefined();
    await act(async () => button!.click());
  };
  try {
    await act(async () =>
      root.render(<DeepSeekAccountSection showLoggedInAccounts />),
    );
    expect(container.textContent).toContain("deepseekAccount.unverified");
    mocks.verify.mockResolvedValue({
      status: "invalid",
      checkedAt: 1,
      needsNormalization: true,
    });
    await click("deepseekAccount.verify");
    expect(mocks.verify).toHaveBeenCalledWith("bound");
    expect(container.textContent).toContain("deepseekAccount.invalid");
    expect(container.textContent).toContain("deepseekAccount.normalize");
    await click("deepseekAccount.update");
    const input = container.querySelector<HTMLInputElement>(
      "#deepseek-access-token",
    )!;
    expect(input.type).toBe("password");
    expect(input.value).toBe("");
    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(input, "replacement");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    mocks.save.mockResolvedValue({ id: "bound" });
    await click("deepseekAccount.verifySave");
    expect(mocks.save).toHaveBeenCalledWith({
      accountId: "bound",
      identifier: "example",
      accessToken: "replacement",
      verify: true,
    });
    expect(container.textContent).toContain("deepseekAccount.valid");
    expect(container.querySelector("#deepseek-access-token")).toBeNull();
  } finally {
    await act(async () => root.unmount());
    container.remove();
  }
});
