import { errorDetail } from "@/utils/errorUtils";
export function isNonRetryableHttpError(error: unknown): boolean {
  if (error instanceof Error && error.name === "AbortError") return true;
  if (typeof error === "object" && error !== null && "status" in error) {
    const status = Number((error as { status?: unknown }).status);
    if ((status >= 400 && status <= 404) || status === 410) return true;
  }
  const message = errorDetail(error);
  return /HTTP (40[0-4]|410)/.test(message);
}
