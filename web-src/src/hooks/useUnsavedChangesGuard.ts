import { useCallback, useEffect, useState } from "react";

export function useUnsavedChangesGuard({
  active,
  dirty,
  onClose,
}: {
  active: boolean;
  dirty: boolean;
  onClose: () => void;
}) {
  const [onDiscard, setOnDiscard] = useState<() => void>();

  useEffect(() => {
    if (!active || !dirty) return;
    const handleBeforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  }, [active, dirty]);

  useEffect(() => {
    if (!active) setOnDiscard(undefined);
  }, [active]);

  const requestLeave = useCallback((leave: () => void) => {
    if (dirty) setOnDiscard(() => leave);
    else leave();
  }, [dirty]);

  return {
    confirmOpen: Boolean(onDiscard),
    requestClose: () => requestLeave(onClose),
    requestLeave,
    discardAndClose: () => {
      setOnDiscard(undefined);
      onDiscard?.();
    },
    keepEditing: () => setOnDiscard(undefined),
  };
}
