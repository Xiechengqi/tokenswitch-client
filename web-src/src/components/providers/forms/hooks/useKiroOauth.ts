import type { KiroIdcSettings } from "@/lib/api/auth";
import { useManagedAuth } from "./useManagedAuth";

export function useKiroOauth() {
  const auth = useManagedAuth("kiro_oauth");
  return {
    ...auth,
    addIdcAccount: (kiroIdc: KiroIdcSettings) =>
      auth.addAccountWithMode("device", { kiroIdc }),
    addSocialAccount: (provider: "google" | "github") =>
      auth.addAccountWithMode(undefined, { kiroLoginProvider: provider }),
  };
}
