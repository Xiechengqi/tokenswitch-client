import { useState, useCallback, useRef, useEffect } from "react";
import i18n from "i18next";
import { repairError } from "@/lib/authBinding";
import { type QueryClient, useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { authApi } from "@/lib/api";
import type {
  ManagedAuthProvider,
  ManagedAuthAccount,
  ManagedAuthStatus,
  ManagedAuthDeviceCodeResponse,
  QoderSite,
  CodeBuddySite,
} from "@/lib/api";
import type { KiroIdcSettings } from "@/lib/api/auth";
import { oauthQuotaRootKey } from "@/lib/query/oauthQuotaKeys";

type PollingState = "idle" | "polling" | "success" | "error";

interface ManagedAuthStartParams {
  operationGeneration: number;
  oauthFlowMode?: "web_paste" | "localhost" | "cli" | "cli_manual" | "device";
  kiroLoginProvider?: "google" | "github" | null;
  kiroIdc?: KiroIdcSettings;
  qoderSite?: QoderSite | null;
  codeBuddySite?: CodeBuddySite | null;
  accountId?: string | null;
  authIdentityGeneration?: number;
}

interface ManagedAuthCallbackParams {
  operationGeneration: number;
  deviceCode: string;
  sessionId?: string | null;
  callbackUrl: string;
  inFlightPoll: Promise<ManagedAuthAccount | null> | null;
}

export function refreshAccountViews(client: QueryClient, provider: ManagedAuthProvider) {
  const keys = [
    ["managed-auth-status", provider], ["managed-auth-accounts"], ["account-checkin"],
    ["subscription"], oauthQuotaRootKey(provider), ["providers"], ["provider-bundles"],
    ["providerHealth"], ["share"],
  ];
  return Promise.all(keys.map(queryKey => client.invalidateQueries({ queryKey })));
}

export function useManagedAuth(
  authProvider: ManagedAuthProvider,
  githubDomain?: string,
  repair?: ManagedAuthAccount,
) {
  const loginError = (e: unknown) => repair ? repairError(e, repair) : e instanceof Error ? e.message : String(e);
  const queryClient = useQueryClient();
  const queryKey = ["managed-auth-status", authProvider];

  const [pollingState, setPollingState] = useState<PollingState>("idle");
  const [deviceCode, setDeviceCode] =
    useState<ManagedAuthDeviceCodeResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  const pollingIntervalRef = useRef<ReturnType<typeof setInterval> | null>(
    null,
  );
  const pollingTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const operationGenerationRef = useRef(0);
  const pollingGenerationRef = useRef(0);
  const resumePollingRef = useRef<(() => void) | null>(null);
  const pollRequestRef = useRef<Promise<ManagedAuthAccount | null> | null>(null);
  const repairFlowRef = useRef<string | null>(null);

  const {
    data: authStatus,
    isLoading: isLoadingStatus,
    isFetching: isFetchingStatus,
    isError: isStatusError,
    error: statusQueryError,
    refetch: refetchStatus,
  } = useQuery<ManagedAuthStatus>({
    queryKey,
    queryFn: () => authApi.authGetStatus(authProvider),
    staleTime: 30000,
  });

  const invalidateManagedAccountViews = useCallback(
    () => refreshAccountViews(queryClient, authProvider),
    [authProvider, queryClient],
  );

  const stopPolling = useCallback(() => {
    pollingGenerationRef.current += 1;
    repairFlowRef.current = null;
    resumePollingRef.current = null;
    pollRequestRef.current = null;
    if (pollingIntervalRef.current) {
      clearInterval(pollingIntervalRef.current);
      pollingIntervalRef.current = null;
    }
    if (pollingTimeoutRef.current) {
      clearTimeout(pollingTimeoutRef.current);
      pollingTimeoutRef.current = null;
    }
  }, []);

  const beginOperation = useCallback(() => {
    operationGenerationRef.current += 1;
    return operationGenerationRef.current;
  }, []);

  const isCurrentOperation = useCallback(
    (generation: number) => operationGenerationRef.current === generation,
    [],
  );

  const retireOperation = useCallback((generation: number) => {
    if (operationGenerationRef.current !== generation) return null;
    operationGenerationRef.current += 1;
    return operationGenerationRef.current;
  }, []);

  const cancelRemoteLogin = useCallback(
    async (activeDeviceCode: string) => {
      try {
        await authApi.authCancelLogin(authProvider, activeDeviceCode);
      } catch {
        // The server also expires abandoned flows.
      }
    },
    [authProvider],
  );

  useEffect(() => {
    return () => {
      operationGenerationRef.current += 1;
      const repairFlow = repairFlowRef.current;
      stopPolling();
      if (repairFlow) void cancelRemoteLogin(repairFlow);
    };
  }, [cancelRemoteLogin, stopPolling]);

  const startLoginMutation = useMutation({
    mutationFn: (params: ManagedAuthStartParams) => {
      const args: Parameters<typeof authApi.authStartLogin> = [
        authProvider, githubDomain, params.oauthFlowMode, params.kiroLoginProvider,
        params.qoderSite, params.codeBuddySite, params.accountId,
      ];
      if (params.authIdentityGeneration != null) args[7] = params.authIdentityGeneration;
      if (params.kiroIdc) args[8] = params.kiroIdc;
      return authApi.authStartLogin(...args);
    },
    onSuccess: async (response, params) => {
      const generation = params.operationGeneration;
      if (!isCurrentOperation(generation)) {
        void cancelRemoteLogin(response.device_code);
        return;
      }
      if (params.accountId) {
        repairFlowRef.current = response.device_code;
      }
      setDeviceCode(response);
      setPollingState("polling");
      setError(null);

      if ((repair && params.oauthFlowMode === "web_paste") || response.flow === "cli_manual" || response.flow === "web_paste") {
        pollingTimeoutRef.current = setTimeout(() => {
          if (retireOperation(generation) === null) return;
          stopPolling();
          setPollingState("error");
          setError(repair ? i18n.t("accountRepair.expired") : "OAuth session expired. Please try again.");
        }, response.expires_in * 1000);
        return;
      }

      // Add a small buffer on top of GitHub's suggested interval to avoid
      // hitting slow_down responses too aggressively during device polling.
      let interval = Math.max((response.interval || 5) + 3, 8) * 1000;
      let expiresAt = Date.now() + response.expires_in * 1000;

      const pollOnce = async () => {
        if (!isCurrentOperation(generation)) return;
        const pollingGeneration = pollingGenerationRef.current;
        const isCurrentPoll = () =>
          isCurrentOperation(generation) &&
          pollingGenerationRef.current === pollingGeneration;
        if (Date.now() >= expiresAt) {
          if (retireOperation(generation) === null) return;
          stopPolling();
          setPollingState("error");
          setError(repair ? i18n.t("accountRepair.expired") : "Device code expired. Please try again.");
          return;
        }

        try {
          const request = authApi.authPollForAccount(
            authProvider,
            response.device_code,
            githubDomain,
            response.state,
            ...(authProvider === "muse_oauth" ? [
              (pending: authApi.MusePollPending) => {
                if (!isCurrentPoll()) return;
                expiresAt = Math.min(expiresAt, pending.expiresAtMs);
                interval = Math.max(1000, pending.retryAfterSecs * 1000);
              },
            ] as const : []),
          );
          pollRequestRef.current = request;
          const newAccount = await request;
          if (!isCurrentPoll()) return;
          if (newAccount) {
            const completionGeneration = retireOperation(generation);
            if (completionGeneration === null) return;
            stopPolling();
            setPollingState("success");
            await invalidateManagedAccountViews();
            if (!isCurrentOperation(completionGeneration)) return;
            setPollingState("idle");
            setDeviceCode(null);
            setError(null);
            return;
          }
        } catch (e) {
          if (!isCurrentPoll()) return;
          const errorMessage = e instanceof Error ? e.message : String(e);
          const status = Number((e as { status?: number } | null)?.status);
          if (authProvider === "muse_oauth" &&
              (e instanceof TypeError || status === 408 || status === 429 || status >= 500)) {
            interval = Math.min(60_000, interval * 2);
          } else if (
            !errorMessage.includes("pending") &&
            !errorMessage.includes("slow_down")
          ) {
            if (retireOperation(generation) === null) return;
            stopPolling();
            setPollingState("error");
            setError(loginError(e));
            return;
          }
        }

        if (!isCurrentPoll()) return;
        pollingIntervalRef.current = setTimeout(() => {
          void pollOnce();
        }, Math.max(0, Math.min(interval, expiresAt - Date.now())));
      };

      resumePollingRef.current = () => void pollOnce();
      void pollOnce();
      pollingTimeoutRef.current = setTimeout(() => {
        if (retireOperation(generation) === null) return;
        stopPolling();
        setPollingState("error");
        setError(repair ? i18n.t("accountRepair.expired") : "Device code expired. Please try again.");
      }, response.expires_in * 1000);
    },
    onError: (e, params) => {
      if (retireOperation(params.operationGeneration) === null) return;
      stopPolling();
      setPollingState("error");
      setError(loginError(e));
    },
  });

  const submitOauthCallbackMutation = useMutation({
    mutationFn: async (params: ManagedAuthCallbackParams) => {
      // A poll may already have persisted the automatic callback's account.
      // Wait for that result before manually consuming the same flow.
      const polledAccount = await params.inFlightPoll?.catch((error) => {
        if (repair) throw error;
        return null;
      });
      if (!isCurrentOperation(params.operationGeneration)) {
        throw new Error("OAuth session is not active.");
      }
      if (polledAccount) return polledAccount;
      if (authProvider === "devin_oauth" || authProvider === "claude_oauth") {
        return authApi.authSubmitOauthCode(
          authProvider,
          params.deviceCode,
          params.callbackUrl,
          params.sessionId,
        );
      }
      return authApi.authSubmitOauthCallback(
        authProvider,
        params.deviceCode,
        params.callbackUrl,
      );
    },
    onSuccess: async (_, params) => {
      const completionGeneration = retireOperation(params.operationGeneration);
      if (completionGeneration === null) return;
      stopPolling();
      setPollingState("success");
      await refetchStatus();
      await invalidateManagedAccountViews();
      if (!isCurrentOperation(completionGeneration)) return;
      setPollingState("idle");
      setDeviceCode(null);
      setError(null);
    },
    onError: (e, params) => {
      if (!isCurrentOperation(params.operationGeneration)) return;
      setError(loginError(e));
      if (repair || authProvider === "devin_oauth") {
        retireOperation(params.operationGeneration);
        stopPolling();
        setDeviceCode(null);
        setPollingState("error");
        return;
      }
      resumePollingRef.current?.();
    },
  });

  const logoutMutation = useMutation({
    mutationFn: () => authApi.authLogout(authProvider),
    onMutate: () => setError(null),
    onSuccess: async () => {
      setPollingState("idle");
      setDeviceCode(null);
      setError(null);
      queryClient.setQueryData(queryKey, {
        provider: authProvider,
        authenticated: false,
        default_account_id: null,
        codex_oauth:
          authProvider === "codex_oauth"
            ? {
                status: "unconfigured",
                accountCount: 0,
                activeAccountId: null,
              }
            : null,
        accounts: [],
      });
      await invalidateManagedAccountViews();
    },
    onError: async (e) => {
      console.error("[ManagedAuth] Failed to logout:", e);
      setError(e instanceof Error ? e.message : String(e));
      await refetchStatus();
    },
  });

  const removeAccountMutation = useMutation({
    mutationFn: (accountId: string) =>
      authApi.authRemoveAccount(authProvider, accountId),
    onMutate: () => setError(null),
    onSuccess: async () => {
      setPollingState("idle");
      setDeviceCode(null);
      setError(null);
      await refetchStatus();
      await invalidateManagedAccountViews();
    },
    onError: (e) => {
      console.error("[ManagedAuth] Failed to remove account:", e);
      setError(e instanceof Error ? e.message : String(e));
    },
  });

  const setDefaultAccountMutation = useMutation({
    mutationFn: (accountId: string) =>
      authApi.authSetDefaultAccount(authProvider, accountId),
    onMutate: () => setError(null),
    onSuccess: async () => {
      setError(null);
      await refetchStatus();
      await invalidateManagedAccountViews();
    },
    onError: (e) => {
      console.error("[ManagedAuth] Failed to set default account:", e);
      setError(e instanceof Error ? e.message : String(e));
    },
  });

  const setWorkspaceMutation = useMutation({
    mutationFn: (params: { accountId: string; workspaceId: string }) =>
      authApi.authSetWorkspace(
        authProvider,
        params.accountId,
        params.workspaceId,
      ),
    onMutate: () => setError(null),
    onSuccess: async () => {
      setError(null);
      await refetchStatus();
      await invalidateManagedAccountViews();
    },
    onError: (e) => {
      console.error("[ManagedAuth] Failed to set workspace:", e);
      setError(e instanceof Error ? e.message : String(e));
    },
  });

  const startAuth = useCallback(
    (
      oauthFlowMode?:
        "web_paste" | "localhost" | "cli" | "cli_manual" | "device",
      options?: {
        kiroLoginProvider?: "google" | "github" | null;
        kiroIdc?: KiroIdcSettings;
        qoderSite?: QoderSite | null;
        codeBuddySite?: CodeBuddySite | null;
        accountId?: string | null;
        authIdentityGeneration?: number;
      },
    ) => {
      const activeDeviceCode = deviceCode?.device_code;
      stopPolling();
      const operationGeneration = beginOperation();
      if (activeDeviceCode) {
        void cancelRemoteLogin(activeDeviceCode);
      }
      setPollingState("idle");
      setDeviceCode(null);
      setError(null);
      startLoginMutation.mutate({
        operationGeneration,
        oauthFlowMode,
        kiroLoginProvider: options?.kiroLoginProvider,
        kiroIdc: options?.kiroIdc,
        qoderSite: options?.qoderSite,
        codeBuddySite: options?.codeBuddySite,
        accountId: options?.accountId,
        authIdentityGeneration: options?.authIdentityGeneration,
      });
    },
    [
      beginOperation,
      cancelRemoteLogin,
      deviceCode?.device_code,
      startLoginMutation,
      stopPolling,
    ],
  );

  const startDefaultAuth = useCallback(() => startAuth(), [startAuth]);

  const cancelAuth = useCallback(() => {
    const activeDeviceCode = deviceCode?.device_code;
    beginOperation();
    stopPolling();
    setPollingState("idle");
    setDeviceCode(null);
    setError(repair ? i18n.t("accountRepair.cancelled") : null);
    if (activeDeviceCode) {
      void cancelRemoteLogin(activeDeviceCode);
    }
  }, [repair, beginOperation, cancelRemoteLogin, deviceCode?.device_code, stopPolling]);

  const submitOauthCallback = useCallback(
    (callbackUrl: string) => {
      const activeDeviceCode = deviceCode?.device_code;
      if (!activeDeviceCode) {
        return Promise.reject(new Error("OAuth session is not active."));
      }
      // Manual completion may consume the flow before an older poll returns.
      // Retire those polls, retaining the expiry deadline and retry on failure.
      pollingGenerationRef.current += 1;
      if (pollingIntervalRef.current) {
        clearTimeout(pollingIntervalRef.current);
        pollingIntervalRef.current = null;
      }
      setError(null);
      return submitOauthCallbackMutation.mutateAsync({
        operationGeneration: operationGenerationRef.current,
        deviceCode: activeDeviceCode,
        sessionId: deviceCode?.session_id,
        callbackUrl,
        inFlightPoll: pollRequestRef.current,
      });
    },
    [deviceCode?.device_code, deviceCode?.session_id, submitOauthCallbackMutation],
  );

  const logout = useCallback(() => {
    const activeDeviceCode = deviceCode?.device_code;
    beginOperation();
    stopPolling();
    setPollingState("idle");
    setDeviceCode(null);
    setError(null);
    if (activeDeviceCode) {
      void cancelRemoteLogin(activeDeviceCode).then(() => {
        logoutMutation.mutate();
      });
      return;
    }
    logoutMutation.mutate();
  }, [
    beginOperation,
    cancelRemoteLogin,
    deviceCode?.device_code,
    logoutMutation,
    stopPolling,
  ]);

  const logoutAsync = useCallback(async () => {
    const activeDeviceCode = deviceCode?.device_code;
    beginOperation();
    stopPolling();
    setPollingState("idle");
    setDeviceCode(null);
    setError(null);
    if (activeDeviceCode) {
      await cancelRemoteLogin(activeDeviceCode);
    }
    return logoutMutation.mutateAsync();
  }, [
    beginOperation,
    cancelRemoteLogin,
    deviceCode?.device_code,
    logoutMutation,
    stopPolling,
  ]);

  const removeAccount = useCallback(
    (accountId: string) => {
      removeAccountMutation.mutate(accountId);
    },
    [removeAccountMutation],
  );

  const setDefaultAccount = useCallback(
    (accountId: string) => {
      setDefaultAccountMutation.mutate(accountId);
    },
    [setDefaultAccountMutation],
  );

  const setWorkspace = useCallback(
    (accountId: string, workspaceId: string) => {
      setWorkspaceMutation.mutate({ accountId, workspaceId });
    },
    [setWorkspaceMutation],
  );

  const accounts = authStatus?.accounts ?? [];
  const codexSelection = authStatus?.codex_oauth ?? null;
  const statusErrorMessage = statusQueryError
    ? statusQueryError instanceof Error
      ? statusQueryError.message
      : String(statusQueryError)
    : null;

  return {
    authStatus,
    isLoadingStatus,
    isFetchingStatus,
    isStatusError,
    accounts,
    hasAnyAccount: accounts.length > 0,
    isAuthenticated: authStatus?.authenticated ?? false,
    defaultAccountId: authStatus?.default_account_id ?? null,
    codexSelection,
    activeCodexAccountId: codexSelection?.activeAccountId ?? null,
    needsCodexAccountSelection: codexSelection?.status === "needs_selection",
    migrationError: authStatus?.migration_error ?? null,
    pollingState,
    deviceCode,
    error: error ?? statusErrorMessage,
    isPolling: pollingState === "polling",
    isAddingAccount: startLoginMutation.isPending || pollingState === "polling",
    isRemovingAccount: removeAccountMutation.isPending,
    isLoggingOut: logoutMutation.isPending,
    isSettingDefaultAccount: setDefaultAccountMutation.isPending,
    isSettingWorkspace: setWorkspaceMutation.isPending,
    isSubmittingOauthCallback: submitOauthCallbackMutation.isPending,
    startAuth: startDefaultAuth,
    addAccount: startDefaultAuth,
    addAccountWithMode: startAuth,
    cancelAuth,
    logout,
    logoutAsync,
    removeAccount,
    removeAccountAsync: removeAccountMutation.mutateAsync,
    setDefaultAccount,
    selectActiveCodexAccount: setDefaultAccountMutation.mutateAsync,
    setWorkspace,
    submitOauthCallback,
    refetchStatus,
    invalidateAccountViews: invalidateManagedAccountViews,
  };
}
