import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Search } from "lucide-react";

import { ProviderIcon } from "@/components/ProviderIcon";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { managedAuthProvidersMatch } from "@/lib/authBinding";
import { cn } from "@/lib/utils";
import {
  profileById,
  providerRegistry,
  type CoreProviderApp,
  type ProviderFamilySpec,
} from "@/server/providerRegistry";
import { createDraftForProfile } from "@/server/providers/editor/providerDraft";
import {
  CUSTOM_FAMILY_IDS,
  familyAuthKind,
  familyIsExperimental,
  familyLabel,
  familySupportedApps,
  filterFamilies,
  groupFamilies,
  type FamilyCategoryId,
} from "./familyCatalog";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { PLAN_KEY_GUIDES } from "./planKeyGuide";

function FamilyLogo({ family, label }: { family: ProviderFamilySpec; label: string }) {
  const profile = profileById(family.credentialProfileId);
  const preset = profile ? createDraftForProfile(profile) : undefined;
  return (
    <ProviderIcon
      icon={preset?.icon}
      name={label}
      color={preset?.iconColor}
      size={16}
      className="shrink-0"
      showFallback
    />
  );
}

function categoryLabel(
  categoryId: FamilyCategoryId,
  t: (key: string, options?: { defaultValue: string }) => string,
): string {
  switch (categoryId) {
    case "custom":
      return t("providerBundle.categoryCustom", { defaultValue: "Custom" });
    case "subscription":
      return t("providerBundle.categorySubscription", {
        defaultValue: "Subscription accounts",
      });
    case "plan_key":
      return t("providerBundle.categoryPlanKey", { defaultValue: "Plan keys" });
    case "api_key":
      return t("providerBundle.categoryApiKey", {
        defaultValue: "API Key",
      });
  }
}

export function FamilyPicker({
  selectedFamilyId,
  idleAccounts = [],
  onSelect,
}: {
  /** Set only when there is a draft to come back to. */
  selectedFamilyId?: string;
  idleAccounts?: ManagedAuthAccount[];
  onSelect: (familyId: string) => void;
}) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [appFilter, setAppFilter] = useState<CoreProviderApp | "all">("all");
  const visibleFamilies = useMemo(
    () => filterFamilies(providerRegistry.families, query, appFilter),
    [appFilter, query],
  );
  const groups = useMemo(() => groupFamilies(visibleFamilies), [visibleFamilies]);

  return (
    <div className="space-y-4">
      <div className="grid gap-3 md:grid-cols-[minmax(0,1fr)_auto]">
        <div className="relative">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t("providerBundle.familySearchPlaceholder", {
              defaultValue: "搜索名称、套餐或模型",
            })}
            className="pl-9"
            aria-label={t("providerBundle.familySearchPlaceholder", {
              defaultValue: "搜索名称、套餐或模型",
            })}
          />
        </div>
        <div className="flex flex-wrap gap-1.5">
          {(["all", "claude", "codex", "gemini"] as const).map((app) => (
            <button
              key={app}
              type="button"
              className={cn(
                "inline-flex h-9 items-center gap-1.5 rounded-md border px-2.5 text-xs font-medium",
                appFilter === app
                  ? "border-sky-200 bg-sky-100 text-sky-800 dark:border-sky-800 dark:bg-sky-950 dark:text-sky-100"
                  : "border-border bg-background text-muted-foreground hover:text-foreground",
              )}
              aria-pressed={appFilter === app}
              onClick={() => setAppFilter(app)}
            >
              {app === "all" ? (
                t("providerBundle.appFilterAll", { defaultValue: "全部接口" })
              ) : (
                <>
                  <AppLogo app={app} size={14} />
                  {APP_LABELS[app]}
                </>
              )}
            </button>
          ))}
        </div>
      </div>

      {groups.length === 0 ? (
        <div className="flex flex-wrap items-center gap-3 text-sm text-muted-foreground" role="status">
          <span className="basis-full">{t("providerBundle.familySearchEmpty")}</span>
          <button
            className="h-9 rounded-md border border-primary px-3 text-foreground focus-visible:ring-2 focus-visible:ring-inset"
            type="button"
            onClick={() => onSelect(CUSTOM_FAMILY_IDS[0])}
          >
            {t("providerGuide.useCustom")}
          </button>
          <button
            className="h-9 rounded-md border border-input px-3 focus-visible:ring-2 focus-visible:ring-inset"
            type="button"
            onClick={() => {
              setQuery("");
              setAppFilter("all");
            }}
          >
            {t("providerEdit.clearFilters")}
          </button>
        </div>
      ) : (
        <div className="space-y-5">
          {visibleFamilies.some(familyIsExperimental) && (
            <p className="text-xs text-muted-foreground">{t("providerGuide.experimentalNote")}</p>
          )}
          {groups.map((group) => {
            const categoryName = categoryLabel(group.groupId, t);
            // A single-card category whose one card already carries the category name
            // does not need a heading: the two would print the same word twice in a
            // row. The pinned Custom entry is the only group shaped like that, and
            // dropping its heading leaves it reading as the default sitting on top.
            const headingRepeatsCard =
              group.families.length === 1 && familyLabel(group.families[0], t) === categoryName;
            return (
              <div key={group.groupId} className="space-y-2">
                {headingRepeatsCard ? null : (
                  <div>
                    <h3 className="text-sm font-semibold text-foreground">{categoryName}</h3>
                    {group.groupId !== "custom" && (
                      <p className="text-xs text-muted-foreground">{t(`providerGuide.group.${group.groupId}`)}</p>
                    )}
                  </div>
                )}
                <div role="group" aria-label={categoryName} className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {group.families.map((family) => {
                    const selected = family.familyId === selectedFamilyId;
                    const supported = familySupportedApps(family);
                    const label = familyLabel(family, t);
                    const experimental = familyIsExperimental(family);
                    const policy = profileById(family.credentialProfileId)?.credentialPolicy;
                    const idle = policy?.mode === "managed_account"
                      ? idleAccounts.filter(account => managedAuthProvidersMatch(account.provider, policy.accountProviderType)).length
                      : 0;
                    // The group already says what to bring; a line is added only where that is not enough.
                    const guide = PLAN_KEY_GUIDES[family.familyId];
                    const note = guide
                      ? t(`providerGuide.plan.${guide.id}`)
                      : familyAuthKind(family) === "public"
                        ? t("providerBundle.authKindPublic")
                        : headingRepeatsCard
                          ? t("providerSetup.customHint")
                          : undefined;
                    return (
                      <button
                        key={family.familyId}
                        type="button"
                        aria-pressed={selected}
                        onClick={() => onSelect(family.familyId)}
                        className={cn(
                          headingRepeatsCard && "sm:col-span-2",
                          "flex min-h-14 w-full flex-col justify-center gap-1 rounded-lg border px-3 py-2.5 text-left transition-colors",
                          selected
                            ? "border-primary bg-primary/5"
                            : "border-border bg-card hover:border-border-active",
                        )}
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                            <span className="flex min-w-0 items-center gap-2">
                              <FamilyLogo family={family} label={label} />
                              <span className="truncate text-sm font-medium">{label}</span>
                            </span>
                            {experimental ? (
                              <Badge variant="secondary" className="h-5 px-1.5 text-[10px]">
                                {t("serverProviderForm.identity.experimental")}
                              </Badge>
                            ) : null}
                          </span>
                          <span className="flex shrink-0 items-center gap-1">
                            {(["claude", "codex", "gemini"] as const).map((app) => (
                              <span key={app} title={APP_LABELS[app]}>
                                <AppLogo app={app} size={14} muted={!supported.includes(app)} />
                              </span>
                            ))}
                          </span>
                        </div>
                        {idle > 0 && <span className="text-xs text-foreground">{t("accounts.idle", { count: idle })}</span>}
                        {note ? <span className="text-xs text-muted-foreground">{note}</span> : null}
                      </button>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
