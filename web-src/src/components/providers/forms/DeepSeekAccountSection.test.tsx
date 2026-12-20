import { act } from "react";
import { createRoot } from "react-dom/client";
import { it, expect, vi, afterEach } from "vitest";
import { DeepSeekAccountSection } from "./DeepSeekAccountSection";

const mocks = vi.hoisted(() => ({
  verify: vi.fn(),
  save: vi.fn(),
  success: vi.fn(),
}));
vi.mock("sonner", () => ({ toast: { success: mocks.success } }));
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

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

async function renderSection() {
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
  await act(async () =>
    root.render(<DeepSeekAccountSection showLoggedInAccounts />),
  );
  const cleanup = async () => {
    await act(async () => root.unmount());
    container.remove();
  };
  return { container, click, cleanup };
}

it("checks the stored token without reading it and replaces the same account", async () => {
  const { container, click, cleanup } = await renderSection();
  try {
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
    expect(mocks.success).toHaveBeenCalledWith("deepseekAccount.updated");
  } finally {
    await cleanup();
  }
});

function clipboard() {
  const readText = vi.fn();
  vi.stubGlobal("navigator", { clipboard: { readText } });
  return readText;
}

it("opens the official site separately and only submits pasted text after confirmation", async () => {
  const read = clipboard().mockResolvedValue("  Bearer example-token  ");
  const { container, click, cleanup } = await renderSection();
  try {
    await click("deepseekAccount.importAnotherAccount");
    const link = container.querySelector("a")!;
    expect(link.href).toBe("https://chat.deepseek.com/");
    expect(link.target).toBe("_blank");
    expect(link.rel).toBe("noopener noreferrer");
    expect(read).not.toHaveBeenCalled();
    await click("deepseekAccount.paste");
    const input = container.querySelector<HTMLInputElement>(
      "#deepseek-access-token",
    )!;
    expect(input.value).toBe("Bearer example-token");
    expect(container.textContent).not.toContain("example-token");
    expect(mocks.verify).not.toHaveBeenCalled();
    expect(mocks.save).not.toHaveBeenCalled();
    mocks.save.mockResolvedValue({ id: "new" });
    await click("deepseekAccount.verifySave");
    expect(mocks.save).toHaveBeenCalledExactlyOnceWith({
      accountId: undefined,
      identifier: null,
      verify: true,
      accessToken: "Bearer example-token",
    });
    expect(mocks.success).toHaveBeenCalledWith("deepseekAccount.saved");
  } finally {
    await cleanup();
  }
});

it("keeps the draft on denied or empty clipboard and clears the draft on cancel", async () => {
  clipboard()
    .mockResolvedValueOnce("draft")
    .mockRejectedValueOnce(new Error("denied"))
    .mockResolvedValueOnce("   ")
    .mockResolvedValueOnce("one\ntwo");
  const { container, click, cleanup } = await renderSection();
  try {
    await click("deepseekAccount.update");
    await click("deepseekAccount.paste");
    const input = container.querySelector<HTMLInputElement>(
      "#deepseek-access-token",
    )!;
    for (const hint of ["manualPaste", "emptyClipboard", "badFormat"]) {
      await click("deepseekAccount.paste");
      expect(container.textContent).toContain("deepseekAccount." + hint);
      expect(document.activeElement).toBe(input);
      expect(input.value).toBe("draft");
      expect(
        container.querySelector<HTMLButtonElement>('button[type="submit"]')!
          .disabled,
      ).toBe(true);
    }
    await click("common.cancel");
    await click("deepseekAccount.importAnotherAccount");
    expect(
      container.querySelector<HTMLInputElement>("#deepseek-access-token")!
        .value,
    ).toBe("");
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(mocks.save).not.toHaveBeenCalled();
  } finally {
    await cleanup();
  }
});

it("keeps rejected updates open, hides raw errors, and retries on the original account", async () => {
  clipboard()
    .mockResolvedValueOnce("rejected")
    .mockResolvedValueOnce("replacement");
  const { container, click, cleanup } = await renderSection();
  try {
    await click("deepseekAccount.update");
    await click("deepseekAccount.paste");
    mocks.save
      .mockRejectedValueOnce(
        new Error("DeepSeek verification failed (invalid). rejected"),
      )
      .mockResolvedValueOnce({ id: "bound" });
    await click("deepseekAccount.verifySave");
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      "deepseekAccount.invalid",
    );
    expect(container.textContent).not.toContain("rejected");
    expect(mocks.success).not.toHaveBeenCalled();
    await click("deepseekAccount.paste");
    expect(container.querySelector('[role="alert"]')).toBeNull();
    await click("deepseekAccount.verifySave");
    expect(mocks.save).toHaveBeenLastCalledWith({
      accountId: "bound",
      identifier: "example",
      verify: true,
      accessToken: "replacement",
    });
  } finally {
    await cleanup();
  }
});

it.each(["importAnotherAccount", "update"])(
  "toggles token help during %s without touching the draft or submitting it",
  async (action) => {
    const read = clipboard().mockResolvedValue("draft");
    const { container, click, cleanup } = await renderSection();
    try {
      await click("deepseekAccount." + action);
      const help = container.querySelector("details")!;
      const summary = help.querySelector("summary")!;
      expect(summary.textContent).toBe("deepseekAccount.tokenHelpTitle");
      expect(help.open).toBe(false);
      await act(async () => summary.click());
      expect(help.open).toBe(true);
      expect(help.querySelectorAll("ol li")).toHaveLength(3);
      expect(read).not.toHaveBeenCalled();

      await click("deepseekAccount.paste");
      await act(async () => summary.click());
      expect(help.open).toBe(false);
      expect(
        container.querySelector<HTMLInputElement>("#deepseek-access-token")!
          .value,
      ).toBe("draft");
      expect(read).toHaveBeenCalledTimes(1);
      expect(mocks.verify).not.toHaveBeenCalled();
      expect(mocks.save).not.toHaveBeenCalled();
    } finally {
      await cleanup();
    }
  },
);
