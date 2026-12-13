import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { APP_LABELS } from "./bundleApps";
import {
  bundleValidationIssues,
  type BundleValidationIssue,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";

export function useProviderValidation(draft: ProviderBundleEditorDraft) {
  const { t } = useTranslation();
  const issues = useMemo(() => [...bundleValidationIssues(draft)], [draft]);
  const [selected, setSelected] = useState<BundleValidationIssue | null>(null);
  // Drop server-only conflicts after a relevant edit. Do not retain a
  // snapshot of a draft containing credentials just to compare identity.
  useEffect(() => {
    setSelected((item) => (item?.code === "shareCredentialConflict" ? null : item));
  }, [draft.surfaces, draft.endpoint, draft.secrets, draft.accountId, draft.accountGeneration]);
  const validation =
    selected?.code === "shareCredentialConflict"
      ? selected
      : (issues.find(
          (issue) =>
            issue.field === selected?.field &&
            issue.surface === selected.surface &&
            issue.slot === selected.slot,
        ) ?? null);
  const setValidation = setSelected;
  const validationMessage = (issue: BundleValidationIssue) =>
    issue.code === "shareCredentialConflict"
      ? issue.message
      : t(`providerBundle.validation.${issue.code}`, {
          defaultValue: issue.message,
          app: issue.surface ? APP_LABELS[issue.surface] : undefined,
        });
  return { issues, validation, setValidation, validationMessage };
}
