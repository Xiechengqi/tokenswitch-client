import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { SettingsPageHandle, SettingsTab } from "@/components/settings/SettingsPage";
import {
  isEmbeddedServerView, requestedServerView, requestedSettingsSection, serverBaseUrl, settingsTab,
  type ServerSettingsSection,
} from "@/lib/serverView";
import type { ShareFocus } from "@/server/providers/bundles/bundleShare";
import type { UsageEntry } from "@/types/usage";

export type Panel =
  | { kind: "auth" }
  | { kind: "shares"; people?: boolean }
  | { kind: "usage"; initial?: UsageEntry }
  | { kind: "settings"; tab?: SettingsTab; section?: ServerSettingsSection | null };

export type EditorTarget =
  | { mode: "create"; familyId?: string; accountId?: string; fromAccounts?: boolean }
  | { mode: "edit"; id: string; repairAccountId?: string; initialSection?: "share" | ShareFocus | "model" | "clients" | "repair" | "usageKey" }
  | { mode: "duplicate"; id: string };

interface Page {
  panel?: Panel;
  editor?: EditorTarget;
  connectionRequest?: string;
  dialog?: { id: string; diagnose?: boolean; switching?: boolean };
  popup?: { menu: string } | "delete" | "overwrite" | "invitation" | "sharePeople";
}

function readPage(framed = false): Page {
  const { search } = window.location;
  const params = new URLSearchParams(search);
  const view = requestedServerView(search);
  const tab = params.get("tab");
  const page: Page = {};
  if (view === "settings") {
    page.panel = { kind: view, section: requestedSettingsSection(search),
      tab: settingsTab(tab) };
  } else if (view === "shares") {
    page.panel = { kind: view, people: tab === "people" };
  } else if (view === "auth" || view === "usage") {
    page.panel = { kind: view };
  }
  // Older links may open an overview over a specific editor.
  const id = params.get("editBundle");
  const duplicate = params.get("duplicateBundle");
  const diagnose = params.get("diagnoseBundle");
  const switching = params.get("switchBundle");
  const connect = params.get("connectBundle");
  if (id !== null) page.editor = { mode: "edit", id, initialSection: "model" };
  else if (duplicate) page.editor = { mode: "duplicate", id: duplicate };
  else if (!framed && params.get("add") === "1") page.editor = { mode: "create" };
  else if (switching) page.dialog = { id: switching, switching: true };
  else if (diagnose) page.dialog = { id: diagnose, diagnose: true };
  else if (connect) page.dialog = { id: connect };
  return page;
}

function pageUrl({ panel, editor, dialog }: Page) {
  const url = serverBaseUrl(window.location.href);
  const params = url.searchParams;
  if (panel) params.set("view", panel.kind);
  if (panel?.kind === "shares" && panel.people) params.set("tab", "people");
  if (panel?.kind === "settings") {
    if (panel.section) params.set("section", panel.section);
    else if (panel.tab) params.set("tab", panel.tab);
  }
  if (editor?.mode === "create") params.set("add", "1");
  else if (editor) params.set(editor.mode === "edit" ? "editBundle" : "duplicateBundle", editor.id);
  if (dialog) params.set(dialog.switching ? "switchBundle" : dialog.diagnose ? "diagnoseBundle" : "connectBundle", dialog.id);
  return url;
}

function depth(): number {
  return window.history.state?.clientDepth ?? 0;
}

interface NavigationStack {
  pages: Page[];
  index: number;
  pending?: "restore" | "leave";
  queued?: () => void;
}

export function useServerNavigation() {
  const [framed] = useState(() => window.parent !== window || isEmbeddedServerView(location.search));
  const [page, setPage] = useState(() => readPage(framed));
  const settingsRef = useRef<SettingsPageHandle>(null);
  const leaveRef = useRef<(leave: () => void) => void>(null);
  // Only the position goes into history.state. Section hints and usage filters
  // can contain account data and live only until this console unmounts.
  const [stack] = useState<NavigationStack>(() => {
    const index = framed ? 0 : depth();
    const pages: Page[] = [];
    pages[index] = page;
    return { pages, index };
  });

  const open = useCallback(function navigate(next: Page, replace = false) {
    if (stack.pending) {
      stack.queued = () => navigate(next, replace);
      return;
    }
    const current = stack.pages[stack.index];
    if (framed) {
      // A Router iframe shares the host's session history. Consume a direct
      // link on dismissal, but never navigate the host or change its launch URL.
      if (replace && !next.panel && !next.editor) {
        const linked = readPage(true);
        if (linked.panel || linked.editor || linked.dialog) {
          history.replaceState(history.state, "", pageUrl(next));
        }
      }
    } else if (replace || current.popup) {
      history.replaceState(history.state, "", pageUrl(next));
    } else {
      history.pushState({ clientDepth: stack.index + 1 }, "", pageUrl(next));
      stack.index++;
      stack.pages.length = stack.index;
    }
    stack.pages[stack.index] = next;
    setPage(next);
  }, [framed, stack]);

  const move = useCallback(function go(delta: number) {
    if (stack.pending === "restore") {
      stack.queued = () => go(delta);
    } else if (!stack.pending) {
      stack.pending = "leave";
      if (delta === -1) history.back();
      else history.go(delta);
    }
  }, [stack]);

  const close = useCallback(() => {
    // A completed async operation must not close a subsequently opened page.
    if (page !== stack.pages[stack.index]) return;
    if (framed && page.editor?.mode === "create" && page.editor.fromAccounts) {
      open({ panel: { kind: "auth" } });
    } else if (stack.index > 0) move(-1);
    else open(page.panel && page.editor ? { editor: page.editor } : {}, true);
  }, [page, open, move, stack, framed]);

  useLayoutEffect(() => {
    if (framed) return;
    const onPop = () => {
      const index = depth();
      const delta = index - stack.index;
      const current = stack.pages[stack.index];
      if (stack.pending === "restore" && delta) {
        history.go(-delta);
        return;
      }
      const target = stack.pages[index] ?? readPage();
      const withinEditor = current.editor && current.editor === target.editor &&
        (current.connectionRequest || target.connectionRequest);
      // A guard calls allow synchronously when clean, later on discard, or
      // never while saving. Undo a blocked traversal without losing Forward.
      if (!stack.pending && delta && !withinEditor) {
        const guard = current.panel?.kind === "settings"
          ? settingsRef.current?.requestClose : leaveRef.current;
        if (guard) {
          let allowed = false;
          let checking = true;
          guard(() => {
            if (checking) allowed = true;
            else move(delta);
          });
          checking = false;
          if (!allowed) {
            stack.pending = "restore";
            history.go(-delta);
            return;
          }
        }
      }
      stack.pending = undefined;
      stack.index = index;
      stack.pages[index] = target;
      setPage(target);
      const queued = stack.queued;
      stack.queued = undefined;
      queued?.();
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, [framed, move, stack]);

  return { page, open, close, leaveRef, settingsRef, framed, index: stack.index };
}
export type ServerNavigation = ReturnType<typeof useServerNavigation>;
