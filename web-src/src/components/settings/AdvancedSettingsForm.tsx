import { useEffect, useState } from "react";
import { Loader2, Save } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { withErrorDetail } from "@/lib/providerErrors";
import { extractErrorMessage } from "@/utils/errorUtils";

type Field<K extends string> = {
  key: K;
  id: string;
  label: string;
  note?: string;
  range?: { min: number; max: number; unit: "seconds" | "retries" };
};

type Props<K extends string> = {
  fields: Field<K>[];
  load: () => Promise<Record<K, string>>;
  save: (values: Record<K, string>) => Promise<void>;
  onDirtyChange: (dirty: boolean) => void;
  success: string;
};

export function AdvancedSettingsForm<K extends string>({
  fields, load, save, onDirtyChange, success,
}: Props<K>) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<Record<K, string> | null>(null);
  const [draft, setDraft] = useState<Record<K, string> | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [generation, setGeneration] = useState(0);
  const [saving, setSaving] = useState(false);
  const [validate, setValidate] = useState(false);
  const dirty = fields.some(({ key }) => draft?.[key] !== saved?.[key]);

  useEffect(() => { onDirtyChange(dirty); }, [dirty, onDirtyChange]);

  useEffect(() => {
    let active = true;
    setLoadError(null);
    void load().then(values => {
      if (!active) return;
      setSaved(values);
      setDraft(values);
    }).catch(error => {
      if (active) setLoadError(extractErrorMessage(error));
    });
    return () => { active = false; };
  }, [load, generation]);

  if (loadError !== null) {
    return (
      <div role="alert" className="space-y-3 break-words text-sm text-destructive">
        <p>{withErrorDetail(t("settings.loadFailed"), loadError)}</p>
        <Button variant="outline" onClick={() => setGeneration(n => n + 1)}>{t("common.retry")}</Button>
      </div>
    );
  }
  if (!draft || !saved) return <Loader2 className="mx-auto h-6 w-6 animate-spin text-muted-foreground" />;

  const invalid = ({ key, range }: Field<K>) => {
    const value = draft[key].trim();
    if (!value) return true;
    if (!range) return new TextEncoder().encode(value).length > 256;
    const n = Number(value);
    return !Number.isSafeInteger(n) || n < range.min || n > range.max;
  };

  const submit = async () => {
    const first = fields.find(invalid);
    if (first) {
      setValidate(true);
      document.getElementById(first.id)?.focus();
      return;
    }
    const values = { ...draft };
    for (const { key, range } of fields) {
      values[key] = range ? String(Number(draft[key])) : draft[key].trim();
    }
    setSaving(true);
    try {
      await save(values);
      setDraft(values);
      setSaved(values);
      setValidate(false);
      toast.success(success, { closeButton: true });
    } catch (error) {
      toast.error(withErrorDetail(t("settings.saveFailedGeneric"), extractErrorMessage(error)));
    } finally {
      setSaving(false);
    }
  };

  return (
    <form className="space-y-5" noValidate onSubmit={event => {
      event.preventDefault();
      if (dirty && !saving) void submit();
    }}>
      <div className="grid gap-4 md:grid-cols-3">
        {fields.map(field => {
          const { key, label, id, range, note } = field;
          const error = validate && invalid(field);
          return (
            <div key={key} className="min-w-0 space-y-2">
              <Label htmlFor={id}>{label}</Label>
              <Input
                id={id}
                type={range ? "number" : "text"}
                min={range?.min}
                max={range?.max}
                step={range ? 1 : undefined}
                aria-invalid={error}
                aria-describedby={range || error ? id + "-hint" : undefined}
                disabled={saving}
                value={draft[key]}
                onChange={event => setDraft({ ...draft, [key]: event.target.value })}
              />
              {(range || error) && (
                <p id={id + "-hint"} role={error ? "alert" : undefined}
                  className={error ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
                  {range
                    ? t(error ? "settings.advanced.invalidInteger" : "settings.advanced." + range.unit, range)
                    : t(draft[key].trim() ? "settings.advanced.modelTest.tooLong" : "settings.advanced.modelTest.required")}
                </p>
              )}
              {note && <p className="text-xs text-muted-foreground">{note}</p>}
            </div>
          );
        })}
      </div>
      <div className="flex flex-wrap justify-end gap-2">
        {dirty && (
          <Button type="button" variant="outline" disabled={saving}
            onClick={() => { setDraft(saved); setValidate(false); }}>
            {t("settings.advanced.restore")}
          </Button>
        )}
        <Button type="submit" disabled={!dirty || saving}>
          {saving ? <Loader2 className="mr-2 h-4 w-4 animate-spin" /> : <Save className="mr-2 h-4 w-4" />}
          {t("common.save")}
        </Button>
      </div>
    </form>
  );
}
