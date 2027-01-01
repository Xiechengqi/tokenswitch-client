import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { emailAuthApi } from "@/lib/api/emailAuth";
import { HttpResponseError } from "@/lib/runtime";
import { extractErrorMessage } from "@/utils/errorUtils";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { shareKeys } from "./share";

export const emailAuthKeys = {
  all: ["email-auth"] as const,
  status: () => [...emailAuthKeys.all, "status"] as const,
  session: () => [...emailAuthKeys.all, "session"] as const,
};

export function useEmailAuthChangeOwnerEmailMutation(
  onCodeError: (message: string) => void,
  onRefreshed: () => void,
) {
  const { onOwnerTransferred } = useWorkspaceScope();
  const queryClient = useQueryClient();
  const { t } = useTranslation();

  return useMutation({
    retry: false,
    mutationFn: (params: {
      currentEmail: string;
      newEmail: string;
      code: string;
    }) => emailAuthApi.changeOwnerEmail(params),
    onSuccess: async (status, params) => {
      const email = status.email || params.newEmail;
      if (onOwnerTransferred) return onOwnerTransferred(email);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: emailAuthKeys.status() }),
        queryClient.invalidateQueries({ queryKey: emailAuthKeys.session() }),
        queryClient.invalidateQueries({ queryKey: shareKeys.list() }),
        queryClient.invalidateQueries({ queryKey: shareKeys.clientTunnel() }),
        queryClient.invalidateQueries({ queryKey: ["settings"] }),
      ]);
      toast.success(t("share.ownerChange.success", { email }));
      onRefreshed();
    },
    onError: (error: Error) => {
      if (error instanceof HttpResponseError) {
        if (error.code === "owner_change_code_rejected") {
          return onCodeError(t("share.ownerChange.codeRejected"));
        }
        if (error.code === "owner_change_code_exhausted") {
          return onCodeError(t("share.ownerChange.codeExhausted"));
        }
      }
      toast.error(
        t("share.ownerChange.failed", {
          error: extractErrorMessage(error),
        }),
      );
    },
  });
}
