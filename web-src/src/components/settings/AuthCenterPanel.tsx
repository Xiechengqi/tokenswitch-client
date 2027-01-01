import { Fragment, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ChevronDown,
  LoaderCircle,
  RefreshCw,
} from "lucide-react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import type { CodeBuddySite, ManagedAuthAccount } from "@/lib/api/auth";
import type { BuddyProviderType } from "@/lib/api/providers";
import { getAuthCenterProviders } from "./authCenterProviders";
import { settingsApi } from "@/lib/api";
import {
  accountCapabilitySupportsAuthCenter,
  findAccountCapability,
  hasLiveQuotaRefreshCapability,
  liveQuotaQueryRoots,
  useAccountCapabilitiesQuery,
  useManagedAccountsQuery,
  useSettingsQuery,
} from "@/lib/query";
import { OpenAccountService } from "@/components/providers/forms/useAccountRemoval";
import { accountFamily, familyLabel } from "@/server/providers/bundles/familyCatalog";
import { managedAuthAccountLabel, managedAuthProvidersMatch } from "@/lib/authBinding";
import { useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { savedManagedAccount, servicesUsingAccounts } from "@/server/providers/bundles/bundleCard";
import { cn } from "@/lib/utils";
import {
  DEFAULT_OAUTH_QUOTA_REFRESH_INTERVAL_MINUTES,
  DEFAULT_OAUTH_QUOTA_REFRESH_TIMEOUT_SECONDS,
  getOauthQuotaRefreshIntervalMinutes,
  getOauthQuotaRefreshTimeoutSeconds,
} from "@/lib/query/oauthQuotaRefresh";

interface AuthProviderAccordionItemProps {
  value: string;
  icon: ReactNode;
  title: string;
  description: string;
  summary: ReactNode;
  children: ReactNode;
}

function AuthProviderAccordionItem({
  value,
  icon,
  title,
  description,
  summary,
  children,
}: AuthProviderAccordionItemProps) {
  return (
    <AccordionItem
      value={value}
      data-account-product={value}
      className="rounded-xl glass-card overflow-hidden"
    >
      <AccordionTrigger className="min-w-0 px-3 py-2 sm:px-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div aria-hidden="true" className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
            {icon}
          </div>
          <span className="min-w-0 text-left text-sm font-medium">{title}</span>
        </div>
      </AccordionTrigger>
      {summary}
      <AccordionContent className="border-t border-border/50 px-3 pb-4 pt-3 sm:px-4 [&_button]:max-w-full [&_button]:whitespace-normal [&_button]:h-auto [&_button]:min-h-8">
        <p className="mb-3 text-xs text-muted-foreground">{description}</p>
        {children}
      </AccordionContent>
    </AccordionItem>
  );
}

export function AuthCenterPanel({
  serverMode = false,
  onCreate,
}: {
  onCreate?: (familyId: string, accountId: string) => void;
  serverMode?: boolean;
}) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const { data: settings } = useSettingsQuery();
  const capabilityQuery = useAccountCapabilitiesQuery({ enabled: serverMode });
  const accounts = useManagedAccountsQuery();
  const services = useProviderBundlesQuery();
  const openService = useContext(OpenAccountService);
  const [expanded, setExpanded] = useState<string[]>([]);
  const [centerOpen, setCenterOpen] = useState(false);
  const [buddyLoginSites, setBuddyLoginSites] = useState<
    Record<BuddyProviderType, CodeBuddySite>
  >({ codebuddy_oauth: "intl", workbuddy_oauth: "intl" });
  const [savingQuotaSettings, setSavingQuotaSettings] = useState(false);
  const currentRefreshInterval = getOauthQuotaRefreshIntervalMinutes(settings);
  const currentRefreshTimeout = getOauthQuotaRefreshTimeoutSeconds(settings);
  const [refreshIntervalInput, setRefreshIntervalInput] = useState(
    String(DEFAULT_OAUTH_QUOTA_REFRESH_INTERVAL_MINUTES),
  );
  const [refreshTimeoutInput, setRefreshTimeoutInput] = useState(
    String(DEFAULT_OAUTH_QUOTA_REFRESH_TIMEOUT_SECONDS),
  );

  useEffect(() => {
    setRefreshIntervalInput(String(currentRefreshInterval));
  }, [currentRefreshInterval]);

  useEffect(() => {
    setRefreshTimeoutInput(String(currentRefreshTimeout));
  }, [currentRefreshTimeout]);

  const parsedRefreshIntervalValue = Number(refreshIntervalInput);
  const parsedRefreshInterval =
    Number.isFinite(parsedRefreshIntervalValue) &&
    Number.isInteger(parsedRefreshIntervalValue) &&
    parsedRefreshIntervalValue >= 1
      ? parsedRefreshIntervalValue
      : null;

  const parsedRefreshTimeoutValue = Number(refreshTimeoutInput);
  const parsedRefreshTimeout =
    Number.isFinite(parsedRefreshTimeoutValue) &&
    Number.isInteger(parsedRefreshTimeoutValue) &&
    parsedRefreshTimeoutValue >= 1 &&
    parsedRefreshTimeoutValue <= 120
      ? parsedRefreshTimeoutValue
      : null;

  const hasQuotaSettingChanges = useMemo(
    () =>
      parsedRefreshInterval !== currentRefreshInterval ||
      parsedRefreshTimeout !== currentRefreshTimeout,
    [
      currentRefreshInterval,
      currentRefreshTimeout,
      parsedRefreshInterval,
      parsedRefreshTimeout,
    ],
  );

  const centerSubtitle = useMemo(
    () =>
      t("settings.authCenter.quotaSettingsSummary", {
        interval: currentRefreshInterval,
        timeout: currentRefreshTimeout,
        defaultValue: "间隔 {{interval}} 分钟 · 超时 {{timeout}} 秒",
      }),
    [currentRefreshInterval, currentRefreshTimeout, t],
  );

  if (serverMode && capabilityQuery.isPending) {
    return (
      <motion.div
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        className="flex items-center gap-2 text-sm text-muted-foreground"
        aria-live="polite"
      >
        <LoaderCircle className="h-4 w-4 animate-spin" />
        {t("settings.authCenter.capabilityLoading", {
          defaultValue: "正在加载账号能力...",
        })}
      </motion.div>
    );
  }

  if (serverMode && capabilityQuery.isError) {
    return (
      <motion.div
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-destructive/40 p-4 text-sm text-destructive"
        role="alert"
      >
        <span className="flex min-w-0 items-center gap-2">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          {t("settings.authCenter.capabilityLoadFailed", {
            defaultValue: "无法加载账号能力，认证入口已暂停。",
          })}
        </span>
        <Button
          type="button"
          size="sm"
          variant="outline"
          onClick={() => void capabilityQuery.refetch()}
        >
          <RefreshCw className="mr-2 h-4 w-4" />
          {t("common.retry")}
        </Button>
      </motion.div>
    );
  }

  const canShowAccountProvider = (providerType: string) =>
    !serverMode || accountCapabilitySupportsAuthCenter(
      findAccountCapability(capabilityQuery.data, providerType),
    );
  const showQuotaRefreshSettings =
    !serverMode || hasLiveQuotaRefreshCapability(capabilityQuery.data);

  const invalidateQuotaQueries = async () => {
    const quotaRoots = capabilityQuery.isSuccess
      ? liveQuotaQueryRoots(capabilityQuery.data)
      : [
          "claude_oauth",
          "codex_oauth",
          "grok_oauth",
          "google_gemini_oauth",
          "kiro_oauth",
          "amazon_q_oauth",
          "qoder_cosy",
          "codebuddy_oauth",
          "workbuddy_oauth",
          "ollama",
        ];
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["settings"] }),
      queryClient.invalidateQueries({ queryKey: ["subscription", "quota"] }),
      ...quotaRoots.map((root) =>
        queryClient.invalidateQueries({ queryKey: [root, "quota"] }),
      ),
    ]);
  };

  const handleSaveQuotaSettings = async () => {
    if (!settings) {
      return;
    }
    if (parsedRefreshInterval == null) {
      toast.error(
        t("settings.authCenter.quotaRefreshIntervalInvalid", {
          defaultValue: "刷新间隔必须是大于等于 1 的整数分钟",
        }),
      );
      setRefreshIntervalInput(String(currentRefreshInterval));
      return;
    }
    if (parsedRefreshTimeout == null) {
      toast.error(
        t("settings.authCenter.quotaRefreshTimeoutInvalid", {
          defaultValue: "刷新超时必须是 1-120 之间的整数秒",
        }),
      );
      setRefreshTimeoutInput(String(currentRefreshTimeout));
      return;
    }

    setSavingQuotaSettings(true);
    try {
      await settingsApi.saveQuotaPreferences({
        oauthQuotaRefreshIntervalMinutes: parsedRefreshInterval,
        oauthQuotaRefreshTimeoutSeconds: parsedRefreshTimeout,
      });
      await invalidateQuotaQueries();
      toast.success(
        t("settings.authCenter.quotaSettingsSaved", {
          defaultValue: "用量刷新设置已保存",
        }),
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setSavingQuotaSettings(false);
    }
  };

  const entries = getAuthCenterProviders(t, {
    sites: buddyLoginSites,
    onSiteChange: (product, site) =>
      setBuddyLoginSites((current) => ({ ...current, [product]: site })),
  }).filter(entry => canShowAccountProvider(entry.providerType)).map(entry => {
    const rows = accounts.data?.filter(account => managedAuthProvidersMatch(account.provider, entry.providerType)) ?? [];
    const rank = rows.some(account => account.requiresReauthorization) ? 0 : rows.length ? 1 : 2;
    return { ...entry, rows, rank, family: accountFamily(entry.providerType) };
  }).sort((a, b) => a.rank - b.rank);

  function summary(account: ManagedAuthAccount, value: string, familyId?: string) {
    const open = expanded.includes(value);
    const usedBy = services.isSuccess ? servicesUsingAccounts(services.data, [account]) : [];
    const repair = usedBy.find(bundle => savedManagedAccount(bundle, [account]));
    return (
      <li key={account.id} className="flex flex-wrap items-center gap-x-2 gap-y-1 border-t px-3 py-2 text-sm sm:px-4">
        <span className="min-w-0 font-medium">{managedAuthAccountLabel(account)}</span>
        {!open && account.subscriptionLevel && <span className="text-xs text-muted-foreground">{account.subscriptionLevel}</span>}
        {!open && account.is_default && <span className="rounded bg-muted px-1.5 text-xs">{t("accountAuth.defaultAccount")}</span>}
        {!open && account.requiresReauthorization && (
          <>
            <span className="text-xs text-destructive">{t("accountRepair.invalid")}</span>
            <button type="button" className="text-xs font-medium underline" onClick={event => {
              if (repair) openService(repair, account);
              else {
                event.currentTarget.closest("[data-account-product]")?.querySelector("button")?.focus();
                setExpanded(current => [...current, value]);
              }
            }}>{t("accountRepair.login")}</button>
          </>
        )}
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted-foreground sm:ml-auto">
          {services.isError ? t("accounts.unknown") : !services.isSuccess ? t("accounts.loading") :
            usedBy.length ? usedBy.map(bundle => (
              <button key={bundle.id} type="button" className="min-w-0 max-w-full truncate text-left text-primary underline" title={bundle.name}
                onClick={() => openService(bundle)}>{bundle.name}</button>
            )) : <>
              <span>{t("accounts.unused")}</span>
              {familyId && onCreate && !account.requiresReauthorization && !accounts.isError && (
                <Button type="button" size="sm" variant="outline" className="h-auto min-h-8 max-w-full whitespace-normal text-foreground"
                  onClick={() => onCreate(familyId, account.id)}>{t("accounts.create")}</Button>
              )}
            </>}
        </div>
      </li>
    );
  }

  return (
    <motion.div
      initial={{ opacity: 0, y: 10 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.3 }}
      className="min-w-0 space-y-4 [overflow-wrap:anywhere]"
    >
      {accounts.isPending && <p role="status" className="text-sm">{t("common.loading")}</p>}
      {accounts.isError && <p role="alert" className="text-sm text-destructive">
        {t("accounts.loadFailed")} <button type="button" className="underline" onClick={() => void accounts.refetch()}>{t("common.retry")}</button>
      </p>}
      {/* Keep one keyed sibling list so moving across headings preserves login state. */}
      <Accordion type="multiple" value={expanded} onValueChange={setExpanded} className="w-full space-y-2">
        {entries.map((entry, index) => {
          const signedIn = entry.rows.length > 0;
          const heading = index === 0 || signedIn !== (entries[index - 1].rows.length > 0);
          return (
            <Fragment key={entry.providerType}>
              {heading && <h3 className="pt-2 text-sm font-semibold">{t(signedIn ? "accounts.signedIn" : "accounts.add")}</h3>}
              <AuthProviderAccordionItem
                value={entry.value}
                icon={entry.icon}
                title={entry.family ? familyLabel(entry.family, t) : entry.title}
                description={entry.description}
                summary={signedIn && (
                  <ul>{entry.rows.map(account => summary(account, entry.value, entry.family?.familyId))}</ul>
                )}
              >
                {entry.content}
              </AuthProviderAccordionItem>
            </Fragment>
          );
        })}
      </Accordion>
      {showQuotaRefreshSettings ? (
        <Collapsible open={centerOpen} onOpenChange={setCenterOpen}>
          <div className="rounded-xl border border-border bg-card/50 transition-colors hover:bg-muted/50">
            <CollapsibleTrigger asChild>
              <button
                type="button"
                className="flex w-full items-center justify-between gap-4 p-4 text-left hover:bg-muted/50"
              >
                <div className="flex min-w-0 items-center gap-3">
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
                    <RefreshCw className="h-4 w-4 text-primary" />
                  </div>
                  <div className="min-w-0 space-y-1">
                    <p className="text-sm font-medium leading-none">
                      {t("settings.authCenter.title", {
                        defaultValue: "用量刷新设置",
                      })}
                    </p>
                    <p className="truncate text-xs text-muted-foreground">
                      {centerSubtitle}
                    </p>
                  </div>
                </div>
                <ChevronDown
                  className={cn(
                    "h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-200",
                    centerOpen && "rotate-180",
                  )}
                />
              </button>
            </CollapsibleTrigger>

            <CollapsibleContent>
              <div className="space-y-5 border-t border-border/50 px-4 pb-4 pt-4">
                <div className="grid gap-4 md:grid-cols-2">
                  <div className="space-y-2 rounded-lg border border-border/50 bg-background/60 p-4">
                    <Label htmlFor="oauth-quota-refresh-interval">
                      {t("settings.authCenter.quotaRefreshIntervalTitle", {
                        defaultValue: "用量刷新间隔",
                      })}
                    </Label>
                    <p className="text-sm text-muted-foreground">
                      {t(
                        "settings.authCenter.quotaRefreshIntervalDescription",
                        {
                          defaultValue:
                            "只自动刷新当前服务的用量。",
                        },
                      )}
                    </p>
                    <div className="flex items-center gap-2">
                      <Input
                        id="oauth-quota-refresh-interval"
                        type="number"
                        min={1}
                        step={1}
                        value={refreshIntervalInput}
                        onChange={(event) =>
                          setRefreshIntervalInput(event.currentTarget.value)
                        }
                        className="w-24"
                        disabled={!settings || savingQuotaSettings}
                      />
                      <span className="text-sm text-muted-foreground">
                        {t("settings.authCenter.quotaRefreshIntervalMinutes", {
                          defaultValue: "分钟",
                        })}
                      </span>
                    </div>
                  </div>

                  <div className="space-y-2 rounded-lg border border-border/50 bg-background/60 p-4">
                    <Label htmlFor="oauth-quota-refresh-timeout">
                      {t("settings.authCenter.quotaRefreshTimeoutTitle", {
                        defaultValue: "用量刷新超时",
                      })}
                    </Label>
                    <p className="text-sm text-muted-foreground">
                      {t("settings.authCenter.quotaRefreshTimeoutDescription", {
                        defaultValue:
                          "每次刷新最多等待的时间。",
                      })}
                    </p>
                    <div className="flex items-center gap-2">
                      <Input
                        id="oauth-quota-refresh-timeout"
                        type="number"
                        min={1}
                        max={120}
                        step={1}
                        value={refreshTimeoutInput}
                        onChange={(event) =>
                          setRefreshTimeoutInput(event.currentTarget.value)
                        }
                        className="w-24"
                        disabled={!settings || savingQuotaSettings}
                      />
                      <span className="text-sm text-muted-foreground">
                        {t("settings.authCenter.quotaRefreshTimeoutSeconds", {
                          defaultValue: "秒",
                        })}
                      </span>
                    </div>
                  </div>
                </div>

                <div className="flex justify-end border-t border-border/50 pt-4">
                  <Button
                    type="button"
                    onClick={() => void handleSaveQuotaSettings()}
                    disabled={
                      !settings ||
                      !hasQuotaSettingChanges ||
                      savingQuotaSettings
                    }
                  >
                    {savingQuotaSettings ? (
                      <LoaderCircle className="mr-2 h-4 w-4 animate-spin" />
                    ) : null}
                    {t("common.save", { defaultValue: "保存" })}
                  </Button>
                </div>
              </div>
            </CollapsibleContent>
          </div>
        </Collapsible>
      ) : null}
    </motion.div>
  );
}
