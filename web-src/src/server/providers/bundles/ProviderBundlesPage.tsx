import type { EditorTarget, ServerNavigation } from "@/hooks/useServerNavigation";
import { SavedChecks } from "./SavedChecks";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { Dialog,DialogContent,DialogTitle,DialogHeader,DialogDescription,DialogClose,DialogFooter } from "@/components/ui/dialog";
import { ShareInvitationDialog, type ShareInvitation } from "./ShareInvitation";
import { ShareConnectionDialog } from "@/components/ShareConnectionDialog";
import { canConnect, isConnectionPending } from "@/lib/shareConnection";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type CSSProperties,
  type ReactNode,
} from "react";
import {
  closestCenter,
  DndContext,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import {
  sortableKeyboardCoordinates,
  SortableContext,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { LoaderCircle, Plus, RefreshCw, X } from "lucide-react";
import { toast } from "sonner";

import { ClaudeIcon, CodexIcon, GeminiIcon } from "@/components/BrandIcons";
import { ProviderIcon } from "@/components/ProviderIcon";
import { familyById, isArchivedFamily } from "@/server/providerRegistry";
import { accountFamily, familyLabel } from "./familyCatalog";
import { resolveBundleIcon } from "./bundleIcon";
import { useProviderHealthMap } from "@/lib/query/providerHealth";
import { healthTarget, serviceTrouble } from "./serviceTrouble";
import { moveVisibleBundle } from "./bundleFilters";
import { marketInterruption } from "@/components/share/MarketSale";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Button } from "@/components/ui/button";
import type { ProviderBundleView } from "@/lib/api/providers";
import { providersApi } from "@/lib/api/providers";
import { shareApi, shareRecoveryError, type ShareRecord } from "@/lib/api/share";
import { reportTenantProvider } from "@/lib/embeddedAuth";
import {
  shareKeys,
  useManagedAccountsQuery,
  useSharesQuery,
} from "@/lib/query";
import { cn } from "@/lib/utils";
import { usageKeys, useProviderBundles, useUsageOverview } from "@/lib/query/usage";
import { HttpResponseError } from "@/lib/runtime";
import type { UsageEntry } from "@/types/usage";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { enableBundleShare, shareForBundle, type ShareFocus } from "./bundleShare";
import { accountPreflightIssue, isRetiredBundle, providerBundleDisplayTarget, savedManagedAccount } from "./bundleCard";
import { SwitchServiceDialog, addressUsers } from "./SwitchServiceDialog";
import { ProviderBundleCard } from "./ProviderBundleCard";
import { ProviderBundleEditor } from "./ProviderBundleEditor";

import { providerBundleKeys, useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { useServiceAlertsQuery } from "@/lib/query/serviceAlerts";
import { OpenAccountService, type EditAccountService } from "@/components/providers/forms/useAccountRemoval";

const commonFamilies = [
  "family.claude_oauth", "family.openai_oauth", "family.gemini_api_key",
  "family.openai_api_key", "family.anthropic_api_key", "family.custom_http",
];

function TenantAccounts({ add }: { add: (familyId?: string) => void }) {
  const { t } = useTranslation();
  return (
    <section className="mx-auto w-full max-w-2xl rounded-lg border border-dashed border-input px-4 py-6 text-center">
      <h2 className="text-lg font-semibold">{t("provider.tenantTitle")}</h2>
      <p className="mt-1 text-sm text-muted-foreground">{t("provider.tenantHint")}</p>
      <div className="mt-5 grid gap-2 sm:grid-cols-2">
        {commonFamilies.map(id => {
          const family = familyById(id);
          if (!family) return null;
          const name = familyLabel(family, t);
          return (
            <Button key={id} type="button" variant="outline" onClick={() => add(id)}
              className="h-auto min-h-9 justify-start whitespace-normal text-left focus-visible:ring-inset">
              <ProviderIcon icon={resolveBundleIcon(id)} name={name} size={16} showFallback />
              {name}
            </Button>
          );
        })}
      </div>
      <Button type="button" variant="ghost" className="mt-2 focus-visible:ring-inset" onClick={() => add()}>
        {t("provider.moreTypes")}
      </Button>
    </section>
  );
}

export interface ShareService {
  bundle: ProviderBundleView;
  account?: string | null;
  expired?: boolean;
  usage?: ComponentProps<typeof ProviderBundleCard>["usage"];
  onEdit?: (email?: string) => void;
}

export type ResolveShareService = (share: ShareRecord) => ShareService | undefined;

interface ProviderBundlesPageProps {
  navigation: ServerNavigation;
  renderOverview?: (resolve: ResolveShareService, edit: EditAccountService, troubleCount: number, showTrouble: () => void,
    create?: (familyId: string, accountId: string) => void) => ReactNode;
  onOpenAccounts?: () => void;
  onOpenUsage?: (entry: UsageEntry) => void;
  onOpenShareSettings?: () => void;
  onOpenAlertSettings?: () => void;
  toolbarActions?: ReactNode;
  backToTop?: ReactNode;
}

function SortableProviderBundleCard(
  props: ComponentProps<typeof ProviderBundleCard>,
) {
  const {
    setNodeRef,
    attributes,
    listeners,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: props.bundle.id });
  const style: CSSProperties = {
    transform: CSS.Transform.toString(transform),
    transition,
  };

  return (
    <div ref={setNodeRef} style={style}>
      <ProviderBundleCard
        {...props}
        dragHandleProps={{ attributes, listeners, isDragging }}
      />
    </div>
  );
}

function canFixAccountBinding(error: unknown) {
  if (!(error instanceof HttpResponseError)) return false;
  if (error.code === "tokenswitch_share_binding_integrity_failed") {
    const reason = (error.details as { reason?: string } | undefined)?.reason;
    return reason === "account_missing" || reason === "account_binding";
  }
  return [
    "tokenswitch_subscription_identity_unverified",
    "tokenswitch_provider_account_identity_stale",
    "tokenswitch_share_oauth_managed_auth_required",
    "tokenswitch_subscription_identity_conflict",
    "tokenswitch_provider_account_binding_mismatch",
    "provider_reauthorization_required",
  ].includes(error.code ?? "");
}

export function ProviderBundlesPage({
  navigation,
  renderOverview,
  onOpenAccounts,
  onOpenUsage,
  onOpenShareSettings,
  onOpenAlertSettings,
  toolbarActions,
  backToTop,
}: ProviderBundlesPageProps) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const bundlesQuery = useProviderBundlesQuery();
  const sharesQuery = useSharesQuery();
  // Keep keyboard order aligned with the two toolbar layouts.
  const [desktopQuery] = useState(() => window.matchMedia?.("(min-width: 768px)"));
  const [desktop, setDesktop] = useState(desktopQuery?.matches);
  useEffect(() => {
    if (!desktopQuery) return;
    const update = () => setDesktop(desktopQuery.matches);
    desktopQuery.addEventListener("change", update);
    return () => desktopQuery.removeEventListener("change", update);
  }, [desktopQuery]);
  const [invitation, setInvitation] = useState<ShareInvitation>();
  const { page, open, close, leaveRef, framed } = navigation;
  const { dialog, editor, popup } = page;
  // Keep the complete collection for optimistic sorting and rollback. Archived
  // bundles retain their positions even though their cards cannot be dragged.
  const allBundles = bundlesQuery.data ?? [];
  const bundles = useMemo(
    () => (bundlesQuery.data ?? []).filter((bundle) => !isArchivedFamily(bundle.familyId)),
    [bundlesQuery.data],
  );
  const active = bundles.find((item) => item.id === dialog?.id);
  const connection = active && shareForBundle(sharesQuery.data, active.id);
  // Keep a mounted dialog through a sync retry, without opening a new one
  // from diagnostics or a deep link while the share is still pending.
  const mountedConnection = useRef<string>();
  const connectionKey = active && connection && JSON.stringify([
    active.id, active.revision, connection.id, connection.subdomain,
  ]);
  const showConnection = connection && (canConnect(connection) ||
    (mountedConnection.current === connectionKey && isConnectionPending(connection)));
  useLayoutEffect(() => {
    mountedConnection.current = showConnection ? connectionKey : undefined;
  }, [connectionKey, showConnection]);
  const upstreamChecks = (app?: CoreProviderApp) =>
    active && (
      <SavedChecks key={active.id + ":" + active.revision} bundle={active} dirty={false} app={app} />
    );
  const checks = upstreamChecks();
  const [awaitingBundle, setAwaitingBundle] = useState<string>();
  const [publishErrors, setPublishErrors] = useState<Record<string, { message: string; editAccount: boolean }>>({});
  const clearPublishError = (id: string) => setPublishErrors(previous => {
    const next = { ...previous };
    delete next[id];
    return next;
  });
  const accountsQuery = useManagedAccountsQuery();
  // Pin the selected revision while editing. A query refresh must never
  // replace a draft or change the revision used by its save.
  const [selection, setSelection] = useState<{ target: typeof editor; bundle: ProviderBundleView }>();
  const selectedBundle = editor && editor.mode !== "create"
    ? selection?.target === editor ? selection.bundle : bundles.find(item => item.id === editor.id)
    : undefined;
  const editing = editor?.mode === "create" ? editor :
    editor && selectedBundle ? { ...editor, bundle: selectedBundle } : null;
  const [deleting, setDeleting] = useState<{bundle: ProviderBundleView; share?: ShareRecord} | null>(null);
  const [deletePending, setDeletePending] = useState(false);
  const [sortPending, setSortPending] = useState(false);
  const [sharePendingBundleId, setSharePendingBundleId] = useState<
    string | null
  >(null);
  const { role, leaseId, routerHome, commands } = useWorkspaceScope();
  const tenant = role === "tenant";
  const canSwitch = !tenant && (!commands || (commands.has("preview_bundle_switch") && commands.has("apply_bundle_switch")));
  const switchService = (id: string) => open({ dialog: { id, switching: true } });
  const deleteUsers = addressUsers(deleting?.share);
  const recoveryButton = useRef<HTMLButtonElement>(null);
  const refreshButton = useRef<HTMLButtonElement>(null);
  const confirmOverwrite = popup === "overwrite";
  const [overwriting, setOverwriting] = useState(false);
  const [overwriteError, setOverwriteError] = useState<string>();
  const rejected = sharesQuery.data?.filter(share =>
    share.routerSync?.status === "rejected" && shareRecoveryError(share.routerSync.code));
  const showRecovery = !tenant && (!commands || commands.has("overwrite_rejected_shares")) &&
    !!rejected?.length;
  useEffect(() => {
    if (!showRecovery && !overwriting) {
      if (confirmOverwrite) close();
      setOverwriteError(undefined);
    }
  }, [showRecovery, overwriting, confirmOverwrite, close]);
  const overwrite = async () => {
    if (overwriting || !showRecovery) return;
    setOverwriting(true);
    try {
      const result = await shareApi.overwriteRejected();
      setOverwriteError(result.ok ? undefined : result.reason === "save_failed"
        ? "shareRecovery.saveFailed" : "shareRecovery.failed");
      await sharesQuery.refetch();
    } catch {
      setOverwriteError("shareRecovery.requestFailed");
    } finally {
      setOverwriting(false);
      if (confirmOverwrite) close();
    }
  };
  const homeUsage = {
    range: { preset: "1d" as const },
    options: { refetchInterval: 60_000, refetchIntervalInBackground: false },
  };
  const usage = useProviderBundles({ ...homeUsage, homeScope: tenant ? `tenant:${leaseId}` : "owner" });
  const homeOverview = useUsageOverview({ ...homeUsage, home: true, enabled: !tenant && (!commands || commands.has("list_shares")) });
  const denied = usage.error instanceof HttpResponseError && [401, 403, 404].includes(usage.error.status);
  const byBundle = useMemo(() => new Map(usage.data?.data?.map(row => [row.bundleId, row])), [usage.data]);
  useEffect(() => {
    setSelection(selectedBundle ? { target: editor, bundle: selectedBundle } : undefined);
    if (!selectedBundle && bundlesQuery.isSuccess && ((editor && editor.mode !== "create") || (dialog && !active))) {
      open({}, true);
    }
  }, [editor, selectedBundle, bundlesQuery.isSuccess, dialog, active, open]);

  // Router's tenant setup link is a one-time hint for an empty workspace.
  useEffect(() => {
    if (!framed || !tenant || !bundlesQuery.isSuccess) return;
    const url = new URL(window.location.href);
    if (url.searchParams.get("add") !== "1") return;
    url.searchParams.delete("add");
    history.replaceState(history.state, "", url);
    if (!bundles.length && !editor) open({ editor: { mode: "create" } });
  }, [framed, tenant, bundlesQuery.isSuccess, bundles, editor, open]);

  const home = useRef<{ main: HTMLElement; scroll: number; button: number }>();
  const openEditor = (target: EditorTarget) => {
    const main = refreshButton.current?.closest("main");
    if (main) {
      home.current = {
        main, scroll: main.scrollTop,
        button: Array.from(main.querySelectorAll("button")).findIndex(button => button === document.activeElement),
      };
    }
    open({ editor: target });
  };
  useLayoutEffect(() => {
    if (!home.current) return;
    const { main, scroll, button } = home.current;
    main.scrollTop = editor ? 0 : scroll;
    if (!editor) main.querySelectorAll("button")[button]?.focus({ preventScroll: true });
  }, [editor]);

  useEffect(() => {
    if (!editor || page.panel) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing ||
          document.querySelector('[role="dialog"], [role="listbox"], [role="menu"]')) return;
      if (leaveRef.current) leaveRef.current(close);
      else close();
    };
    document.addEventListener("keydown", escape);
    return () => document.removeEventListener("keydown", escape);
  }, [editor, page.panel, close, leaveRef]);

  // The Router tracks the first usable Provider independently of Share setup.
  useEffect(() => {
    if (role === "tenant" && leaseId && bundlesQuery.isSuccess &&
        bundles.some(bundle => !isRetiredBundle(bundle))) {
      reportTenantProvider(leaseId);
    }
  }, [role, leaseId, bundlesQuery.isSuccess, bundles]);
  const [selectedFamilies, setSelectedFamilies] = useState<string[]>([]);
  const filters = useMemo(() => {
    const counts = new Map<string, number>();
    for (const { familyId } of bundles) {
      counts.set(familyId, (counts.get(familyId) ?? 0) + 1);
    }
    return Array.from(counts, ([id, count]) => {
      const family = familyById(id);
      return { id, count, label: family ? familyLabel(family, t) : id };
    }).sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));
  }, [bundles, t]);
  const selected = selectedFamilies.filter(id => filters.some(filter => filter.id === id));
  const [troubleOnly, setTroubleOnly] = useState(false);
  const allowed = !commands || commands.has("get_provider_health");
  const apps = new Set(allowed ? bundles.filter(b => !isRetiredBundle(b)).map(b => healthTarget(b).app) : []);
  const probes = {
    claude: useProviderHealthMap("claude", apps.has("claude")),
    codex: useProviderHealthMap("codex", apps.has("codex")),
    gemini: useProviderHealthMap("gemini", apps.has("gemini")),
  };
  const loading = bundlesQuery.isLoading || accountsQuery.isLoading || usage.isLoading ||
    [...apps].some(app => probes[app].isLoading);
  const troubled = new Set<string>();
  const healthFor = (bundle: ProviderBundleView) => {
    const { app, id } = healthTarget(bundle);
    return allowed && !isRetiredBundle(bundle) ? probes[app].data?.[id] : undefined;
  };
  if (!loading) {
    for (const bundle of bundles) {
      const account = savedManagedAccount(bundle, accountsQuery.data ?? []);
      if (serviceTrouble(bundle, account?.requiresReauthorization,
        denied ? undefined : byBundle.get(bundle.id), healthFor(bundle)).troubled) troubled.add(bundle.id);
    }
  }
  const alerts = useServiceAlertsQuery(troubled.size > 0 && !tenant && !!onOpenAlertSettings &&
    (!commands || commands.has("get_service_alerts")));
  useEffect(() => {
    if (troubleOnly && !loading && !troubled.size) {
      setTroubleOnly(false);
      setSelectedFamilies([]);
    }
  }, [troubleOnly, loading, troubled.size]);
  const visible = bundles.filter(bundle =>
    (!selected.length || selected.includes(bundle.familyId)) &&
    (!troubleOnly || loading || troubled.has(bundle.id)),
  );

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 8 },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );
  const sharesByBundle = useMemo(
    () =>
      new Map(
        bundles.map((bundle) => [
          bundle.id,
          shareForBundle(sharesQuery.data, bundle.id),
        ]),
      ),
    [bundles, sharesQuery.data],
  );
  const handleDragEnd = useCallback(
    async ({ active, over }: DragEndEvent) => {
      if (sortPending || !over || active.id === over.id) return;
      const oldIndex = visible.findIndex((bundle) => bundle.id === active.id);
      const newIndex = visible.findIndex((bundle) => bundle.id === over.id);
      if (oldIndex < 0 || newIndex < 0) return;

      const reordered = moveVisibleBundle(allBundles, visible, oldIndex, newIndex);
      queryClient.setQueryData<ProviderBundleView[]>(
        providerBundleKeys.all,
        reordered,
      );
      setSortPending(true);
      try {
        await providersApi.updateBundleSortOrder(
          reordered.map((bundle, sortIndex) => ({
            id: bundle.id,
            sortIndex,
          })),
        );
        await queryClient.invalidateQueries({
          queryKey: providerBundleKeys.all,
        });
        toast.success(
          t("provider.sortUpdated", { defaultValue: "排序已更新" }),
        );
      } catch (error) {
        queryClient.setQueryData<ProviderBundleView[]>(
          providerBundleKeys.all,
          allBundles,
        );
        await queryClient.invalidateQueries({
          queryKey: providerBundleKeys.all,
        });
        toast.error(
          error instanceof Error
            ? error.message
            : t("provider.sortUpdateFailed", {
                defaultValue: "排序更新失败",
              }),
        );
      } finally {
        setSortPending(false);
      }
    },
    [allBundles, visible, queryClient, sortPending, t],
  );

  const handlePrepareAccess = async (bundle: ProviderBundleView) => {
    if (sharePendingBundleId) return;
    const share = sharesByBundle.get(bundle.id);
    const retry = tenant && share?.status === "active" &&
      (share.routerSync?.status === "pending" || share.routerSync?.status === "rejected");
    if (share && share.status !== "paused" && !retry) return;
    setSharePendingBundleId(bundle.id);
    const report = (message: string, editAccount = false) => {
      setPublishErrors(previous => ({ ...previous, [bundle.id]: { message, editAccount } }));
    };
    try {
      const saved = await enableBundleShare(bundle.id, share);
      await queryClient.invalidateQueries({ queryKey: shareKeys.list() });
      if (!saved) throw new Error(t("connection.unavailable"));
      if (saved.routerSync?.status === "rejected") {
        const detail = shareRecoveryError(saved.routerSync.code) ? t("shareRecovery.unsynced")
          : saved.routerSync.message || saved.routerSync.code || t("connection.unavailable");
        report(detail);
        return;
      }
      clearPublishError(bundle.id);
      setAwaitingBundle(bundle.id);
      if (!tenant && !canConnect(saved)) toast.warning(t("connection.wait"));
    } catch (error) {
      void queryClient.invalidateQueries({ queryKey: shareKeys.list() });
      const detail = error instanceof Error ? error.message : t("connection.unavailable");
      const issue = error instanceof HttpResponseError && error.code === "tokenswitch_share_credential_source_mismatch"
        && (error.details as { reason?: string } | undefined)?.reason === "source_unverifiable"
        ? accountPreflightIssue(bundle, accountsQuery.data) : undefined;
      report(issue ? t(issue) : detail, !!issue || canFixAccountBinding(error));
    } finally {
      setSharePendingBundleId(null);
    }
  };

  // Only a user-initiated transition can open the dialog. Wait for the
  // authoritative list so a pending or rejected save never looks connected.
  useEffect(() => {
    if (!awaitingBundle || editor || page.panel || dialog || popup) return;
    const share = shareForBundle(sharesQuery.data, awaitingBundle);
    if (share && canConnect(share)) {
      open({ dialog: { id: awaitingBundle } });
      setAwaitingBundle(undefined);
      return;
    }
    if (share?.routerSync?.status === "rejected") {
      setAwaitingBundle(undefined);
    }
  }, [awaitingBundle, editor, page.panel, dialog, popup, open, sharesQuery.data]);
  useEffect(() => {
    if (!awaitingBundle) return;
    const timer = setTimeout(() => setAwaitingBundle(undefined), 30000);
    return () => clearTimeout(timer);
  }, [awaitingBundle]);

  const editService = (bundle: ProviderBundleView, initialSection?: "share" | ShareFocus | "repair" | "model", repairAccountId?: string) => {
    const edit = () => openEditor({ mode: "edit", id: bundle.id, initialSection, repairAccountId });
    if (leaveRef.current) leaveRef.current(edit);
    else edit();
  };
  const editAccountService: EditAccountService = (bundle, repair) =>
    repair === "model" || repair && "operation" in repair
      ? editService(bundle, repair) : editService(bundle, repair ? "repair" : undefined, repair?.id);
  const canCreate = !tenant && (!commands || (
    commands.has("upsert_provider_bundle") && commands.has("save_provider_bundle_share")
  ));
  const createService = canCreate
    ? (familyId: string, accountId: string) => {
        const create = () => openEditor({ mode: "create", familyId, accountId, fromAccounts: page.panel?.kind === "auth" });
        if (leaveRef.current) leaveRef.current(create);
        else create();
      }
    : undefined;
  const overview = renderOverview?.(share => {
    const matches = bundles.filter(bundle => sharesByBundle.get(bundle.id)?.id === share.id);
    const bundle = matches[0];
    if (matches.length !== 1 || isRetiredBundle(bundle)) return;
    const accounts = accountsQuery.data ?? [];
    const target = providerBundleDisplayTarget(bundle, accounts);
    return {
      bundle,
      usage: denied ? undefined : byBundle.get(bundle.id),
      expired: savedManagedAccount(bundle, accounts)?.requiresReauthorization,
      account: target.kind === "api_url" ? undefined : target.value,
      onEdit: !commands || commands.has("save_provider_bundle_share") ? email => editService(bundle, email ? { email } : "share") : undefined,
    };
  }, editAccountService, troubled.size, () => {
    const show = () => {
      open({});
      setSelectedFamilies([]);
      setTroubleOnly(true);
    };
    if (leaveRef.current) leaveRef.current(show);
    else show();
  }, createService);

  if (editing) {
    return (
      <OpenAccountService.Provider value={editAccountService}>
      {overview}
      {/* A nested request adds a history entry without replacing the current draft. */}
      <ProviderBundleEditor
        key={page.connectionRequest ? navigation.index - 1 : navigation.index}
        navigation={navigation}
        leaveRef={leaveRef}
        bundles={bundles}
        bundlesStatus={bundlesQuery.status}
        initialAccountId={editing.mode === "create" ? editing.accountId : undefined}
        repairReason={!tenant && editing.mode === "edit" && editing.initialSection === "repair" &&
          publishErrors[editing.bundle.id]?.editAccount ? publishErrors[editing.bundle.id].message : undefined}
        repairAccountId={editing.mode === "edit" ? editing.repairAccountId : undefined}
        bundle={editing.mode === "create" ? undefined : editing.bundle}
        duplicate={editing.mode === "duplicate"}
        initialFamilyId={editing.mode === "create" ? editing.familyId : undefined}
        onCreateGrok={() => openEditor({ mode: "create", familyId: "family.grok_oauth" })}
        initialSection={
          editing.mode === "edit" ? editing.initialSection : undefined
        }
        onCancel={close}
        onSaved={(saved, opened, invites) => {
          clearPublishError(saved.id);
          if (selected.length && !selected.includes(saved.familyId)) {
            setSelectedFamilies([...selected, saved.familyId]);
          }
          if (invites) {
            setAwaitingBundle(undefined);
            setInvitation(invites);
            open({ popup: "invitation" }, navigation.index > 0 || framed);
          } else {
            close();
            if (opened) setAwaitingBundle(saved.id);
          }
        }}
        onOpenShareSettings={onOpenShareSettings}
      />
      </OpenAccountService.Provider>
    );
  }

  const confirmDelete = async () => {
    if (!deleting) return;
    setDeletePending(true);
    try {
      const { bundle, share } = deleting;
      const preview = await providersApi.getBundleDeletePreview(bundle.id);
      if (preview.revision !== bundle.revision || (preview.blocked &&
          (!share || preview.shareIds.length !== 1 || preview.shareIds[0] !== share.id))) {
        toast.error(t("providerBundle.deleteBlocked"));
        return;
      }
      await providersApi.deleteBundle(bundle.id, bundle.revision,
        share ? [share.id, share.configRevision ?? 0] : undefined);
      void queryClient.invalidateQueries({ queryKey: usageKeys.all });
      void queryClient.invalidateQueries({ queryKey: shareKeys.health() });
      await queryClient.invalidateQueries({ queryKey: providerBundleKeys.all });
      close();
      toast.success(
        t("providerBundle.deleted", { defaultValue: "服务已删除" }),
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      void queryClient.invalidateQueries({ queryKey: shareKeys.list() });
      setDeletePending(false);
    }
  };

  const changeFilter = (button: HTMLButtonElement, ids: string[], trouble = troubleOnly) => {
    setTroubleOnly(trouble);
    setSelectedFamilies(ids);
    const list = button.closest("main");
    if (list) list.scrollTop = 0;
  };

  const idle = createService && !allBundles.length && accountsQuery.isSuccess
    ? accountsQuery.data.flatMap(account => {
        const family = !account.requiresReauthorization && accountFamily(account.provider);
        return family ? [{ familyId: family.familyId, accountId: account.id }] : [];
      })
    : [];
  const addLabel = tenant && !bundles.length ? t("provider.tenantTitle") : t("providers.addProvider");
  const filterClass = (pressed: boolean) => cn(
    "inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-xs font-medium transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary",
    pressed
      ? "bg-sky-100 font-semibold text-sky-800 dark:bg-sky-900 dark:text-sky-100"
      : "bg-muted text-muted-foreground hover:bg-accent hover:text-foreground",
  );

  return (
    <div className="flex min-h-full flex-col pb-16">
      {overview}
      <header className={cn(
        "sticky top-0 z-30 -mx-3 shrink-0 bg-background/95 px-3 pb-1 backdrop-blur-md md:mx-0 md:px-0 md:pb-0",
        !filters.length && "mb-3",
      )}>
        <div className="flex h-12 items-center gap-3 md:h-14">
          <a
            href={routerHome}
            target="_blank"
            rel="noreferrer"
            className="flex size-11 shrink-0 items-center justify-center rounded-lg focus-visible:outline-primary md:size-8"
          >
            <img src="./favicon.png" alt="TokenSwitch Router" className="size-7 sm:size-8" />
          </a>
          {desktop && toolbarActions}
          <div className="ml-auto flex shrink-0 items-center gap-1">
            <Button
              type="button"
              size="icon"
              variant="outline"
              className="size-11 md:size-9"
              ref={refreshButton}
              aria-label={t("common.refresh")}
              title={t("common.refresh")}
              disabled={bundlesQuery.isFetching}
              onClick={() =>
                void Promise.all([bundlesQuery.refetch(), sharesQuery.refetch(), accountsQuery.refetch()])
              }
            >
              <RefreshCw className={cn("h-4 w-4", bundlesQuery.isFetching && "animate-spin")} />
            </Button>
            <Button
              type="button"
              size="icon"
              variant={bundles.length ? "default" : "outline"}
              className={cn("size-11 shrink-0 rounded-full md:h-9 md:w-auto md:px-3 md:text-xs lg:text-sm", bundles.length ? "bg-orange-500 text-white shadow-lg shadow-orange-500/30 hover:bg-orange-600 dark:bg-orange-500 dark:shadow-orange-500/40 dark:hover:bg-orange-600" : "focus-visible:ring-inset")}
              aria-label={addLabel}
              onClick={() => openEditor({ mode: "create" })}
            >
              <Plus className="size-5 md:size-4" />
              <span className="hidden md:inline">{addLabel}</span>
            </Button>
          </div>
        </div>
        {!desktop && toolbarActions}
      </header>
      {filters.length > 0 && (
        <div
          role="group"
          aria-label={t("usage.providerType")}
          className="mb-3 flex shrink-0 items-center gap-1 pb-2 md:sticky md:top-14 md:z-30 md:bg-background/95 md:backdrop-blur-md"
        >
          <button
            type="button"
            className={filterClass(!selected.length && !troubleOnly)}
            aria-pressed={!selected.length && !troubleOnly}
            onClick={event => changeFilter(event.currentTarget, [], false)}
          >
            {t("common.all")}
          </button>
          {troubled.size > 0 && (
            <button
              type="button"
              aria-pressed={troubleOnly}
              className={cn(filterClass(troubleOnly), troubleOnly
                ? "bg-red-600 text-white dark:bg-red-700 dark:text-white"
                : "bg-red-500/10 text-red-700 hover:bg-red-500/20 hover:text-red-800 dark:text-red-400 dark:hover:text-red-300")}
              onClick={event => changeFilter(event.currentTarget, selected, !troubleOnly)}
            >
              {t("health.filter", { count: troubled.size })}
            </button>
          )}
          {troubled.size > 0 && !tenant && alerts.data?.channel === null && (
            <Button
              type="button"
              variant="link"
              size="sm"
              className="shrink-0 px-2 focus-visible:ring-inset"
              onClick={onOpenAlertSettings}
            >
              {t("health.notifyMe")}
            </Button>
          )}
          <div className="scrollbar-hidden flex min-w-0 items-center gap-1 overflow-x-auto">
            {filters.map(({ id, label, count }) => {
              const pressed = selected.includes(id);
              const title = `${label} (${count})`;
              return (
                <button
                  key={id}
                  type="button"
                  title={title}
                  aria-label={title}
                  aria-pressed={pressed}
                  className={filterClass(pressed)}
                  onClick={event => changeFilter(
                    event.currentTarget,
                    pressed ? selected.filter(key => key !== id) : [...selected, id],
                  )}
                >
                  <ProviderIcon icon={resolveBundleIcon(id)} name={label} size={16} />
                  <span className="tabular-nums">{count}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {showRecovery && (
        <div className="mb-3 flex min-w-0 flex-wrap items-center gap-3 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-sm">
          <div role="alert" className="min-w-0 flex-auto [overflow-wrap:anywhere] sm:flex-1">
            <p>{t("shareRecovery.warning")}</p>
            {(overwriteError || rejected?.some(s => s.routerSync?.code === "router_share_overwrite_failed")) && (
              <p className="mt-1 text-destructive">{t(overwriteError ?? "shareRecovery.failed")}</p>
            )}
          </div>
          <Button ref={recoveryButton} type="button" variant="outline" className="h-auto min-h-9 max-w-full whitespace-normal"
            onClick={() => open({ popup: "overwrite" })}>{t("shareRecovery.useLocal")}</Button>
        </div>
      )}
      <Dialog open={confirmOverwrite && !tenant} onOpenChange={shown => !shown && !overwriting && close()}>
        <DialogContent className="max-w-sm overflow-y-auto" onCloseAutoFocus={event => {
          event.preventDefault();
          (recoveryButton.current ?? refreshButton.current)?.focus();
        }}>
          <DialogHeader>
            <DialogTitle>{t("shareRecovery.useLocal")}</DialogTitle>
            <DialogDescription>{t("shareRecovery.confirm")}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <DialogClose asChild><Button variant="outline" disabled={overwriting}>{t("common.cancel")}</Button></DialogClose>
            <Button variant="destructive" disabled={overwriting || !showRecovery} onClick={() => void overwrite()}>
              {overwriting && <LoaderCircle className="size-4 animate-spin" />}
              {t("shareRecovery.overwrite")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {bundlesQuery.isLoading ? (
        <div className="flex flex-1 items-center justify-center py-20 text-muted-foreground">
          <LoaderCircle className="mr-2 h-5 w-5 animate-spin" />
          {t("common.loading")}
        </div>
      ) : bundlesQuery.isError ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 py-20 text-sm text-destructive">
          <span>{bundlesQuery.error.message}</span>
          <Button variant="outline" onClick={() => void bundlesQuery.refetch()}>
            {t("common.retry")}
          </Button>
        </div>
      ) : tenant && !bundles.length ? (
        <TenantAccounts add={familyId => openEditor({ mode: "create", familyId })} />
      ) : bundles.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center rounded-lg border border-dashed border-border p-10 text-center">
          <div className="mb-4 flex items-center gap-3 opacity-70">
            <ClaudeIcon size={28} />
            <CodexIcon size={28} />
            <GeminiIcon size={28} />
          </div>
          <h3 className="text-lg font-semibold">{t("provider.noProviders")}</h3>
          <p className="mt-2 max-w-lg text-sm text-muted-foreground">
            {t("provider.noProvidersDescription")}
          </p>
          {createService && idle.length > 0 && (
            <Button className="mt-6 h-auto min-h-10 max-w-full whitespace-normal [overflow-wrap:anywhere]"
              onClick={() => idle.length === 1 ? createService(idle[0].familyId, idle[0].accountId) : onOpenAccounts?.()}>
              {t("accounts.createSignedIn")}
            </Button>
          )}
          <Button variant="outline" className="mt-6 focus-visible:ring-inset" onClick={() => openEditor({ mode: "create" })}>
            <Plus className="mr-2 h-4 w-4" />
            {t("providers.addProvider", { defaultValue: "添加服务" })}
          </Button>
        </div>
      ) : (
        <DndContext
          sensors={sensors}
          collisionDetection={closestCenter}
          onDragEnd={(event) => void handleDragEnd(event)}
        >
          <SortableContext items={visible.map((bundle) => bundle.id)} strategy={verticalListSortingStrategy}>
            <div className="space-y-3">
              {visible.map((bundle) => (
                <SortableProviderBundleCard
                  key={bundle.id}
                  bundle={bundle}
                  health={healthFor(bundle) ?? null}
                  usage={denied ? undefined : byBundle.get(bundle.id)}
                  blockedCallers={homeOverview.isError || denied ? undefined : homeOverview.data?.data?.blockedCallers}
                  onOpenUsage={onOpenUsage}
                  share={sharesByBundle.get(bundle.id)}
                  accounts={accountsQuery.data ?? []}
                  onConnect={
                    canConnect(sharesByBundle.get(bundle.id)) ? () => open({ dialog: { id: bundle.id } }) : undefined
                  }
                  onDiagnose={() => open({ dialog: { id: bundle.id, diagnose: true } })}
                  onRepair={() => openEditor({ mode: "edit", id: bundle.id, initialSection: "repair" })}
                  onClients={() => openEditor({ mode: "edit", id: bundle.id, initialSection: "clients" })}
                  onEdit={() => openEditor({ mode: "edit", id: bundle.id })}
                  onEditUsageKey={() => openEditor({ mode: "edit", id: bundle.id, initialSection: "usageKey" })}
                  onEditShare={(field) => editService(bundle, field ?? "share")}
                  onDuplicate={() => openEditor({ mode: "duplicate", id: bundle.id })}
                  sharePending={sharePendingBundleId === bundle.id}
                  publishError={publishErrors[bundle.id]}
                  shareActionDisabled={
                    sharesQuery.isLoading || sharesQuery.isError || sharePendingBundleId !== null
                  }
                  onPrepareAccess={() => void handlePrepareAccess(bundle)}
                  menuOpen={typeof popup === "object" && popup.menu === bundle.id}
                  onMenuChange={shown => shown ? open({ popup: { menu: bundle.id } }) : close()}
                  onSwitch={canSwitch && sharesByBundle.get(bundle.id) ? () => switchService(bundle.id) : undefined}
                  onDelete={() => {
                    setDeleting({ bundle, share: sharesByBundle.get(bundle.id) });
                    open({ popup: "delete" });
                  }}
                />
              ))}
            </div>
          </SortableContext>
        </DndContext>
      )}

      {backToTop}
      {popup === "invitation" && invitation && !tenant && (
        <ShareInvitationDialog invitation={invitation} close={close}
          restoreFocus={() => refreshButton.current?.focus()} />
      )}
      {dialog?.switching && canSwitch && (
        <SwitchServiceDialog key={dialog.id} sourceId={dialog.id} bundles={bundles} addresses={sharesByBundle}
          troubled={troubled} accounts={accountsQuery.data ?? []} navigation={navigation}
          loading={bundlesQuery.isLoading || sharesQuery.isLoading || accountsQuery.isLoading}
          failed={bundlesQuery.isError || sharesQuery.isError || accountsQuery.isError}
          editAccess={bundle => editService(bundle, "share")}
          add={canCreate ? () => openEditor({ mode: "create" }) : undefined}
          restoreFocus={() => {
            const menu = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-service-menu]"))
              .find(button => button.dataset.serviceMenu === dialog.id);
            (menu ?? refreshButton.current)?.focus({ preventScroll: true });
          }} />
      )}
      {active && !dialog?.switching &&
        (connection && showConnection ? (
          <OpenAccountService.Provider value={editAccountService}>
            <ShareConnectionDialog
              navigation={navigation}
              onOpenShareSettings={onOpenShareSettings}
              key={active.id + ":" + active.revision + ":" + connection.id}
              share={connection}
              bundle={active}
              diagnostics={upstreamChecks}
              diagnose={dialog?.diagnose}
              close={close}
            />
          </OpenAccountService.Provider>
        ) : (
          <Dialog
            open
            onOpenChange={(open) => {
              if (!open) close();
            }}
          >
            <DialogContent className="w-[calc(100%-1rem)] overflow-hidden rounded-xl">
              <DialogHeader className="relative space-y-1 py-4 pl-5 pr-14 text-left">
                <DialogTitle className="break-all">{active.name}</DialogTitle>
                <DialogDescription>{t("bundleActions.upstream")}</DialogDescription>
                <DialogClose asChild>
                  <Button variant="ghost" size="icon" className="absolute right-3 top-3" aria-label={t("common.close")}>
                    <X className="size-4" />
                  </Button>
                </DialogClose>
              </DialogHeader>
              <div className="min-h-0 overflow-y-auto p-5">{checks}</div>
            </DialogContent>
          </Dialog>
        ))}
      <ConfirmDialog
        isOpen={popup === "delete" && deleting !== null}
        title={t("confirm.deleteProvider", { defaultValue: "删除服务" })}
        options={canSwitch && deleting && deleteUsers > 0 && (
          <Button variant="outline" className="mx-6 my-3" disabled={deletePending} onClick={() => switchService(deleting.bundle.id)}>
            {t("switchService.title")}
          </Button>
        )}
        message={(canSwitch && deleteUsers > 0 ? t("switchService.users", { count: deleteUsers }) + "\n" + t("switchService.keepAccess") + "\n" : "") + t(deleting?.share ? "bundleActions.deleteAccess" : "confirm.deleteProviderMessage", {
          defaultValue: "确定删除 {{name}}？此操作无法撤销。",
          name: deleting?.bundle.name ?? "",
        })}
        highlight={marketInterruption(deleting?.share?.marketSale, t)}
        confirmText={deletePending ? t("common.loading") : t("common.delete")}
        variant="destructive"
        confirmDisabled={deletePending}
        onConfirm={confirmDelete}
        onCancel={() => {
          if (!deletePending) close();
        }}
      />
    </div>
  );
}
