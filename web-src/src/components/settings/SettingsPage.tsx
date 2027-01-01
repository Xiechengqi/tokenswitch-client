import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { motion, type MotionProps } from "framer-motion";
import {
  Loader2,
  LogOut,
  ScrollText,
  FlaskConical,
  Gauge,
  ShieldCheck,
  BellRing,
  Database,
  Store,
} from "lucide-react";
import { toast } from "sonner";
import { changeLanguage } from "@/i18n";
import { withErrorDetail } from "@/lib/providerErrors";
import { extractErrorMessage } from "@/utils/errorUtils";
import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { cn } from "@/lib/utils";
import { PAGE_SHELL_PADDING_X } from "@/lib/layout";
import {
  SERVER_SETTINGS_SECTIONS,
  SERVER_STORAGE_SETTINGS_SECTION,
  SERVICE_ALERTS_SETTINGS_SECTION,
  settingsTab,
  type SettingsTab,
  type ServerSettingsSection,
} from "@/lib/serverView";
import { LanguageSettings } from "@/components/settings/LanguageSettings";
import { ThemeSettings } from "@/components/settings/ThemeSettings";
import { BackupListSection } from "@/components/settings/BackupListSection";
import { ModelTestConfigPanel } from "@/components/usage/ModelTestConfigPanel";
import { ProviderRuntimeDefaultsPanel } from "@/components/settings/ProviderRuntimeDefaultsPanel";
import { LogConfigPanel } from "@/components/settings/LogConfigPanel";
import { ApiManagementPanel } from "@/components/settings/ApiManagementPanel";
import { ClientLifecycleSettings } from "./ClientLifecycleSettings";
import { ServerSecuritySettings } from "@/components/settings/ServerSecuritySettings";
import { ServerVersionSettings } from "@/components/settings/ServerVersionSettings";
import { ServerConfigDirSettings } from "@/components/settings/ServerConfigDirSettings";
import { ServerStorageSettings } from "@/components/settings/ServerStorageSettings";
import { ServiceAlertSettings } from "@/components/settings/ServiceAlertSettings";
import { TenantSessionSettings } from "@/components/settings/TenantSessionSettings";
import { WorkspaceBackupSection } from "@/components/settings/WorkspaceBackupSection";
import { TenantApiTokenPanel } from "@/components/settings/TenantApiTokenPanel";
import {
  HostLockedCard,
  HostLockedNotice,
} from "@/components/settings/HostLocked";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { ShareSettingsTab } from "@/components/settings/ShareSettingsTab";
import { useSettings } from "@/hooks/useSettings";
import { useTranslation } from "react-i18next";
import type { SettingsFormState } from "@/hooks/useSettings";

export type { SettingsTab };

interface SettingsDialogProps {
  troubleCount?: number;
  onViewTrouble?: () => void;
  open: boolean;
  embedded?: boolean;
  onOpenChange: (open: boolean) => void;
  onTabChange?: (tab: SettingsTab) => void;
  defaultTab?: SettingsTab | "proxy" | "router" | "diagnostics" | "tunnel" | "share";
  /** Scroll to this section (its DOM id) once, on the tab that holds it. */
  focusSection?: ServerSettingsSection | null;
  onSignOut?: () => void;
}

export interface SettingsPageHandle {
  requestClose: (leave?: () => void) => void;
}

type PendingNavigation =
  | { kind: "close"; leave?: () => void }
  | { kind: "tab"; tab: SettingsTab };

export const SettingsPage = forwardRef<
  SettingsPageHandle,
  SettingsDialogProps
>(function SettingsPage(
  { open, embedded, onOpenChange, onTabChange, troubleCount, onViewTrouble, defaultTab = "general", focusSection, onSignOut },
  ref,
) {
  const { t } = useTranslation();
  const scope = useWorkspaceScope();
  const tenant = scope.role === "tenant";
  const tabMotion = {
    initial: embedded ? false : { opacity: 0, y: 10 },
    animate: { opacity: 1, y: 0 },
    transition: { duration: 0.3 },
  } satisfies MotionProps;
  const {
    settings,
    isLoading,
    isSaving,
    loadFailed,
    conflict,
    isDirty,
    retryLoad,
    configDir,
    updateSettings,
    autoSaveSettings,
    resetSettings,
  } = useSettings();

  const initialTab = focusSection ? SERVER_SETTINGS_SECTIONS[focusSection] : settingsTab(defaultTab);
  const [activeTab, setActiveTab] = useState<SettingsTab>(initialTab);
  const [pendingNavigation, setPendingNavigation] =
    useState<PendingNavigation | null>(null);
  const tabScrollContainerRef = useRef<HTMLDivElement>(null);
  // Keep dirty forms mounted but hidden when their accordion closes.
  const [timeoutsDirty, setTimeoutsDirty] = useState(false);
  const [healthDirty, setHealthDirty] = useState(false);
  const advancedDirty = activeTab === "advanced" && (isDirty || timeoutsDirty || healthDirty);
  const [storageAttention, setStorageAttention] = useState(false);
  const [expanded, setExpanded] = useState<string[]>(() =>
    focusSection === SERVER_STORAGE_SETTINGS_SECTION ? [focusSection] : [],
  );

  useEffect(() => {
    if (!open) return;
    setActiveTab(initialTab);
    setPendingNavigation(null);
  }, [open, initialTab, focusSection]);

  useEffect(() => {
    if (storageAttention || focusSection === SERVER_STORAGE_SETTINGS_SECTION) {
      setExpanded(current => current.includes(SERVER_STORAGE_SETTINGS_SECTION)
        ? current : [...current, SERVER_STORAGE_SETTINGS_SECTION]);
    }
  }, [storageAttention, focusSection]);

  useEffect(() => {
    if (!open || !advancedDirty) return;
    const handleBeforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  }, [advancedDirty, open]);

  useLayoutEffect(() => {
    if (tabScrollContainerRef.current) {
      tabScrollContainerRef.current.scrollTop = 0;
    }
  }, [activeTab]);

  // Deep link: once the section's tab has rendered, bring it into view and
  // move focus there so keyboard and screen-reader users land on it too.
  const focusedSectionRef = useRef<string | null>(null);
  const settingsReady = Boolean(settings);
  useEffect(() => {
    if (!open || !focusSection) {
      focusedSectionRef.current = null;
      return;
    }
    if (!settingsReady) return;
    if (activeTab !== SERVER_SETTINGS_SECTIONS[focusSection]) return;
    if (focusedSectionRef.current === focusSection) return;
    const frame = window.requestAnimationFrame(() => {
      const target = document.getElementById(focusSection);
      if (!target) return;
      focusedSectionRef.current = focusSection;
      target.scrollIntoView({ block: "start" });
      target.focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [activeTab, focusSection, open, settingsReady]);

  const navigateWithoutGuard = useCallback(
    (navigation: PendingNavigation) => {
      setPendingNavigation(null);
      if (navigation.kind === "tab") {
        setActiveTab(navigation.tab);
        onTabChange?.(navigation.tab);
        return;
      }
      if (navigation.leave) navigation.leave();
      else onOpenChange(false);
    },
    [onOpenChange, onTabChange],
  );

  const requestNavigation = useCallback(
    (navigation: PendingNavigation) => {
      if (isSaving && navigation.kind === "close") return;
      if (advancedDirty) {
        setPendingNavigation(navigation);
        return;
      }
      navigateWithoutGuard(navigation);
    },
    [advancedDirty, isSaving, navigateWithoutGuard],
  );

  const requestClose = useCallback(
    (leave?: () => void) => requestNavigation({ kind: "close", leave }),
    [requestNavigation],
  );

  useImperativeHandle(ref, () => ({ requestClose }), [requestClose]);

  const handleTabChange = useCallback(
    (nextTab: string) => {
      if (nextTab === activeTab) return;
      requestNavigation({ kind: "tab", tab: settingsTab(nextTab) });
    },
    [activeTab, requestNavigation],
  );

  const discardPendingChanges = useCallback(() => {
    if (!pendingNavigation) return;
    if (isDirty) resetSettings();
    setTimeoutsDirty(false);
    setHealthDirty(false);
    navigateWithoutGuard(pendingNavigation);
  }, [isDirty, navigateWithoutGuard, pendingNavigation, resetSettings]);

  const handleAutoSave = useCallback(
    async (updates: Partial<SettingsFormState>): Promise<boolean> => {
      if (!settings || conflict || loadFailed || isSaving) return false;
      if (updates.language && !await changeLanguage(updates.language)) return false;
      const previousValues = Object.fromEntries(
        Object.keys(updates).map((key) => [
          key,
          settings[key as keyof SettingsFormState],
        ]),
      ) as Partial<SettingsFormState>;
      updateSettings(updates);
      try {
        if (await autoSaveSettings(updates)) return true;
        updateSettings(previousValues);
        return false;
      } catch (error) {
        updateSettings(previousValues);
        toast.error(withErrorDetail(t("settings.saveFailedGeneric"), extractErrorMessage(error)));
        return false;
      }
    },
    [autoSaveSettings, conflict, isSaving, loadFailed, settings, t, updateSettings],
  );

  const isBusy = isLoading && !settings;

  return (
    <div
      className={cn(
        "flex flex-col h-full overflow-hidden",
        PAGE_SHELL_PADDING_X,
      )}
    >
      {conflict && (
        <div role="alert" className="flex flex-wrap items-center justify-between gap-2 py-2 text-sm">
          <p>{t("settings.draftConflict")}</p>
          <Button variant="outline" onClick={resetSettings}>{t("settings.discardDraft")}</Button>
        </div>
      )}
      {loadFailed && (
        <div role="alert" className="flex flex-wrap items-center justify-center gap-3 py-2">
          <p>{t("settings.loadFailed")}</p>
          <Button variant="outline" onClick={retryLoad}>{t("lease.retry")}</Button>
        </div>
      )}
      {loadFailed && !settings ? null : isBusy ? (
        <div className="flex flex-1 items-center justify-center">
          <Loader2 className="h-8 w-8 animate-spin text-muted-foreground" />
        </div>
      ) : (
        <Tabs
          value={activeTab}
          onValueChange={handleTabChange}
          activationMode={advancedDirty ? "manual" : "automatic"}
          className="flex min-h-0 flex-1 flex-col"
        >
          <TabsList
            className="glass mb-4 grid w-full grid-cols-4 rounded-lg sm:mb-6 [&>button]:min-w-0 [&>button]:whitespace-nowrap [&>button]:px-0 [&>button]:text-xs sm:[&>button]:text-sm"
          >
            <TabsTrigger value="general">
              {t("settings.tabGeneral")}
            </TabsTrigger>
            <TabsTrigger value="connection">
              {t("settings.tabConnection")}
            </TabsTrigger>
            <TabsTrigger value="backup">
              {t("settings.tabBackup")}
            </TabsTrigger>
            <TabsTrigger value="advanced">
              {t("settings.tabAdvanced")}
            </TabsTrigger>
          </TabsList>

          <div className="flex-1 min-h-0 flex flex-col">
            <div
              ref={tabScrollContainerRef}
              className="flex-1 overflow-y-auto overflow-x-hidden pr-2"
            >
              <TabsContent value="general" className="space-y-6 mt-0">
                {settings ? (
                  <motion.div {...tabMotion} className="space-y-6">
                    {!tenant && scope.marketListed ? (
                      <div
                        role="note"
                        className="flex items-start gap-3 rounded-xl border border-sky-200 bg-sky-50 px-4 py-3 text-sm text-sky-900 dark:border-sky-900/60 dark:bg-sky-950/40 dark:text-sky-100"
                      >
                        <Store
                          className="mt-0.5 h-4 w-4 shrink-0 text-sky-600 dark:text-sky-300"
                          aria-hidden="true"
                        />
                        <p className="min-w-0 leading-6">{t("lease.listed")}</p>
                      </div>
                    ) : null}
                    <LanguageSettings
                      value={settings.language}
                      onChange={(lang) => handleAutoSave({ language: lang })}
                    />
                    <ThemeSettings />
                    {tenant ? <TenantSessionSettings /> : <ServerSecuritySettings independentLogin={!!onSignOut} />}
                    {tenant ? (
                      <HostLockedCard
                        id={SERVICE_ALERTS_SETTINGS_SECTION}
                        icon={BellRing}
                        iconClassName="text-amber-700 dark:text-amber-400"
                        title={t("settings.serviceAlerts.title")}
                      />
                    ) : (
                      <ServiceAlertSettings
                        defaultOpen={focusSection === SERVICE_ALERTS_SETTINGS_SECTION}
                      />
                    )}
                    <ServerVersionSettings />
                    {!tenant && scope.canManageProcess && <ClientLifecycleSettings />}
                  </motion.div>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("settings.loadFailed")}
                  </p>
                )}
              </TabsContent>

              <TabsContent value="connection" className="space-y-6 mt-0 pb-4">
                <motion.div {...tabMotion}>
                  <ShareSettingsTab
                    troubleCount={troubleCount}
                    onViewTrouble={() => requestClose(onViewTrouble)}
                  />
                </motion.div>
              </TabsContent>

              <TabsContent value="backup" className="mt-0 pb-4">
                {settings && (
                  <motion.div {...tabMotion} className="glass-card space-y-4 rounded-xl p-4 sm:p-6">
                    <h3 className="text-sm font-medium">{t("settings.advanced.backup.title")}</h3>
                    <p className="text-xs text-muted-foreground">
                      {tenant ? t("lease.portableBackup") : t("settings.advanced.backup.description")}
                    </p>
                    {tenant ? <WorkspaceBackupSection /> : (
                      <BackupListSection
                        backupIntervalHours={settings.backupIntervalHours}
                        backupRetainCount={settings.backupRetainCount}
                        onSettingsChange={handleAutoSave}
                      />
                    )}
                  </motion.div>
                )}
              </TabsContent>

              <TabsContent value="advanced" className="space-y-6 mt-0 pb-4">
                {settings ? (
                  <motion.div {...tabMotion} className="space-y-4">
                    <Accordion
                      type="multiple"
                      value={expanded}
                      onValueChange={setExpanded}
                      className="w-full space-y-4"
                    >
                      <AccordionItem
                        value="providerRequestDefaults"
                        className="rounded-xl glass-card overflow-hidden"
                      >
                        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <Gauge className="h-5 w-5 shrink-0 text-sky-600 dark:text-sky-400" />
                            <div className="min-w-0 space-y-1 text-left">
                              <h3 className="text-sm font-medium leading-none">
                                {t("settings.advanced.providerDefaults.title")}
                              </h3>
                              <p className="text-xs font-normal text-muted-foreground">
                                {t("settings.advanced.providerDefaults.description")}
                              </p>
                            </div>
                          </div>
                        </AccordionTrigger>
                        <AccordionContent
                          forceMount={timeoutsDirty || undefined}
                          hidden={!expanded.includes("providerRequestDefaults")}
                          className="px-6 pb-6 pt-4 border-t border-border/50"
                        >
                          <ProviderRuntimeDefaultsPanel onDirtyChange={setTimeoutsDirty} />
                        </AccordionContent>
                      </AccordionItem>

                      <AccordionItem
                        value="test"
                        className="rounded-xl glass-card overflow-hidden"
                      >
                        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <FlaskConical className="h-5 w-5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                            <div className="min-w-0 space-y-1 text-left">
                              <h3 className="text-sm font-medium leading-none">
                                {t("settings.advanced.modelTest.title")}
                              </h3>
                              <p className="text-xs font-normal text-muted-foreground">
                                {t("settings.advanced.modelTest.description")}
                              </p>
                            </div>
                          </div>
                        </AccordionTrigger>
                        <AccordionContent
                          forceMount={healthDirty || undefined}
                          hidden={!expanded.includes("test")}
                          className="px-6 pb-6 pt-4 border-t border-border/50"
                        >
                          <ModelTestConfigPanel onDirtyChange={setHealthDirty} />
                        </AccordionContent>
                      </AccordionItem>

                      <AccordionItem
                        value="logConfig"
                        className="rounded-xl glass-card overflow-hidden"
                      >
                        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <ScrollText className="h-5 w-5 shrink-0 text-cyan-600 dark:text-cyan-400" />
                            <div className="min-w-0 space-y-1 text-left">
                              <h3 className="text-sm font-medium leading-none">
                                {t("settings.advanced.logConfig.title")}
                              </h3>
                              <p className="text-xs font-normal text-muted-foreground">
                                {t("settings.advanced.logConfig.description")}
                              </p>
                            </div>
                          </div>
                        </AccordionTrigger>
                        <AccordionContent className="px-6 pb-6 pt-4 border-t border-border/50">
                          {tenant ? <HostLockedNotice /> : <LogConfigPanel />}
                        </AccordionContent>
                      </AccordionItem>

                      <AccordionItem
                        value="apiManagement"
                        className="rounded-xl glass-card overflow-hidden"
                      >
                        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <ShieldCheck className="h-5 w-5 shrink-0 text-amber-700 dark:text-amber-400" />
                            <div className="min-w-0 space-y-1 text-left">
                              <h3 className="text-sm font-medium leading-none">
                                {t(tenant ? "lease.tokenTitle" : "settings.advanced.apiManagement.title")}
                              </h3>
                              <p className="text-xs font-normal text-muted-foreground">
                                {t(tenant ? "lease.tokenDescription" : "settings.advanced.apiManagement.description")}
                              </p>
                            </div>
                          </div>
                        </AccordionTrigger>
                        <AccordionContent className="px-6 pb-6 pt-4 border-t border-border/50">
                          {tenant ? <TenantApiTokenPanel /> : <ApiManagementPanel />}
                        </AccordionContent>
                      </AccordionItem>

                      <AccordionItem
                        id={SERVER_STORAGE_SETTINGS_SECTION}
                        tabIndex={-1}
                        value={SERVER_STORAGE_SETTINGS_SECTION}
                        className="scroll-mt-4 rounded-xl glass-card overflow-hidden"
                      >
                        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <Database className="h-5 w-5 shrink-0 text-sky-600 dark:text-sky-400" />
                            <div className="min-w-0 space-y-1 text-left">
                              <h3 className="text-sm font-medium leading-none">
                                {t("settings.serverStorage.title")}
                              </h3>
                              {storageAttention && (
                                <p className="text-xs text-amber-700 dark:text-amber-400">
                                  {t("settings.serverStorage.attention")}
                                </p>
                              )}
                            </div>
                          </div>
                        </AccordionTrigger>
                        <AccordionContent
                          forceMount
                          hidden={!expanded.includes(SERVER_STORAGE_SETTINGS_SECTION)}
                          className="space-y-4 px-6 pb-6 pt-4 border-t border-border/50"
                        >
                          {tenant ? <HostLockedNotice /> : (
                            <>
                              <ServerConfigDirSettings configDir={configDir} />
                              <ServerStorageSettings onAttention={setStorageAttention} />
                            </>
                          )}
                        </AccordionContent>
                      </AccordionItem>
                    </Accordion>
                  </motion.div>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("settings.loadFailed")}
                  </p>
                )}
              </TabsContent>
            </div>

            {activeTab === "general" && onSignOut ? (
              <div
                className="flex-shrink-0 pt-4 border-t border-border-default"
                style={{ backgroundColor: "hsl(var(--background))" }}
              >
                <div className="flex flex-wrap items-center justify-end gap-3">
                  {tenant && (
                    <p className="mr-auto text-xs text-muted-foreground">
                      {t("lease.leaveHint")}
                    </p>
                  )}
                  <Button
                    type="button"
                    variant="outline"
                    className="h-11 focus-visible:ring-inset"
                    onClick={onSignOut}
                  >
                    <LogOut className="h-4 w-4" aria-hidden />
                    {tenant ? t("lease.leaveWorkspace") : t("settings.serverSecurity.signOut")}
                  </Button>
                </div>
              </div>
            ) : null}
          </div>
        </Tabs>
      )}

      <ConfirmDialog
        isOpen={pendingNavigation !== null}
        title={t("settings.unsavedChanges.title")}
        message={t("settings.unsavedChanges.message")}
        confirmText={t("settings.unsavedChanges.discard")}
        cancelText={t("settings.unsavedChanges.keepEditing")}
        onConfirm={discardPendingChanges}
        onCancel={() => setPendingNavigation(null)}
      />
    </div>
  );
});
