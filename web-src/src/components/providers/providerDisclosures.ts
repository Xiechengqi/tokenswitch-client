import { createContext, useMemo, useCallback, useContext, useState, type MouseEvent } from "react";

export type ProviderDisclosureValues = Partial<Record<string, boolean | string | null>>;
const memory = new Map<string, ProviderDisclosureValues>();

function readPreferences(key?: string, lastRead: ProviderDisclosureValues = {}): ProviderDisclosureValues {
  if (!key) return {};
  const fallback = memory.get(key);
  if (fallback) return fallback;
  try {
    const raw = window.localStorage.getItem(key);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return Object.fromEntries(Object.entries(parsed).filter(([, value]) =>
      typeof value === "boolean" || typeof value === "string" || value === null,
    ));
  } catch {
    return lastRead;
  }
}

export function useDisclosurePreferences(key?: string) {
  const initialState = () => {
    const saved = readPreferences(key);
    return { key, values: saved, saved };
  };
  const [state, setState] = useState(initialState);
  // Selecting a new family gives the creation wizard a new draft and disclosure scope.
  if (state.key !== key) setState(initialState());

  const reveal = useCallback((patch: ProviderDisclosureValues) => {
    setState(current => current.key === key ? { ...current, values: { ...current.values, ...patch } } : current);
  }, [key]);
  const remember = useCallback((patch: ProviderDisclosureValues) => {
    if (key) {
      // Merge only this manual choice with the saved preferences. The visible
      // state can also include panels temporarily opened by validation or a link.
      const saved = { ...readPreferences(key, state.saved), ...patch };
      try {
        window.localStorage.setItem(key, JSON.stringify(saved));
        memory.delete(key);
      } catch {
        memory.set(key, saved);
      }
      setState(current => current.key === key ? { key, saved, values: { ...current.values, ...patch } } : current);
    } else {
      reveal(patch);
    }
  }, [key, reveal, state.saved]);
  return useMemo(() => ({ values: state.values, remember, reveal, scoped: key !== undefined }), [state.values, remember, reveal, key]);
}

export const ProviderDisclosures = createContext<ReturnType<typeof useDisclosurePreferences> | null>(null);

/** Shared forms also run in the auth center and the Router embed, with local UI state. */
export function useProviderDisclosures() {
  const context = useContext(ProviderDisclosures);
  const local = useDisclosurePreferences();
  return context ?? local;
}

export function useProviderPanel(name: string, unscopedDefault = false) {
  const { values, scoped, remember, reveal } = useProviderDisclosures();
  const open = values[name] === true || (values[name] === undefined && !scoped && unscopedDefault);
  return {
    open,
    setOpen: (value: boolean) => remember({ [name]: value }),
    show: (value: boolean) => reveal({ [name]: value }),
  };
}

export function useProviderDetails(name: string) {
  const { open, setOpen } = useProviderPanel(name);
  // Both mouse and keyboard activate the native summary. Restoring the open
  // attribute also fires a toggle event, which is not a user preference.
  const toggle = (event: MouseEvent<HTMLElement>) => {
    event.preventDefault();
    setOpen(!open);
  };
  return { open, toggle };
}
