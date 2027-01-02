import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { UsageRequest } from "@/types/usage";
import { RequestDetailPanel } from "./RequestDetailPanel";
import { RequestLogRow } from "./RequestLogRow";

const request = {
  requestId: "r1", app: "codex", supportedApps: [], providerName: "Test",
  outcome: "success", usageState: "missing", usageEstimated: true,
  inputTokens: 50000, outputTokens: 120, startedAtMs: 100, completedAtMs: 200,
} as unknown as UsageRequest;
vi.mock("@/lib/query/usage", () => ({ useUsageRequest: () => ({ data: { data: request } }) }));
vi.mock("@/components/ui/dialog", () => {
  const pass = ({ children }: { children: React.ReactNode }) => children;
  return { Dialog: pass, DialogContent: pass, DialogTitle: pass, DialogHeader: pass, DialogClose: pass };
});

it.each([["zh", "约 "], ["en", "~"], ["ja", "約 "], ["zh-TW", "約 "]])(
  "marks estimates on stopped and missing requests in %s", async (lang, prefix) => {
    await i18n.changeLanguage(lang);
    const row = (entry: UsageRequest) => renderToStaticMarkup(
      <RequestLogRow row={entry} service={{ name: "Test", text: "Test" }} />,
    );
    expect(row(request)).toContain(prefix + "50,120");
    expect(row({ ...request, outcome: "interrupted", usageState: "interrupted" })).toContain(prefix + "50,120");
    expect(row({ ...request, usageEstimated: false })).not.toContain("50,120");
    const detail = renderToStaticMarkup(
      <RequestDetailPanel requestId="r1" trigger={document.body} onClose={() => {}} />,
    );
    for (const value of ["50,000", "120", "50,120"]) expect(detail).toContain(prefix + value);
    expect(detail).toContain(i18n.t("usage.usageEstimated"));
  },
);
