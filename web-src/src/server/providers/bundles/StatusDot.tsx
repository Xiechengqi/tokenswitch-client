import { useTranslation } from "react-i18next";

import { cn } from "@/lib/utils";
import type { BundleGap } from "./bundleReadiness";

export type ReadinessTone = "ready" | "warn" | "gap" | "off";

export function readinessTone(surface: { enabled: boolean; gap: BundleGap | null }): ReadinessTone {
  if (!surface.enabled && !surface.gap) return "off";
  return surface.gap ? "gap" : "ready";
}

export function StatusDot({ tone, className }: { tone: ReadinessTone; className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "h-1.5 w-1.5 shrink-0 rounded-full",
        tone === "ready" && "bg-emerald-500",
        tone === "warn" && "bg-amber-500",
        tone === "gap" && "bg-destructive",
        tone === "off" && "bg-muted-foreground/40",
        className,
      )}
    />
  );
}

export function useGapLabel() {
  const { t } = useTranslation();
  return (gap: BundleGap): string => {
    switch (gap) {
      case "invalid":
        return t("providerEdit.invalid");
      case "account":
        return t("providerBundle.gapAccount", { defaultValue: "缺账号" });
      case "endpoint":
        return t("providerBundle.gapEndpoint", { defaultValue: "缺地址" });
      case "credential":
        return t("providerBundle.gapCredential", { defaultValue: "缺凭据" });
      default:
        return t("providerBundle.gapModel", { defaultValue: "缺模型" });
    }
  };
}
