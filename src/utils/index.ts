import { type ClassValue, clsx } from "clsx";
import { t } from "i18next";
import { twMerge } from "tailwind-merge";

export function sleep(ms: number) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

// find element and highlight
export function findAndHighlightElement(elementId: string, retry = 10) {
  const ele = document.getElementById(elementId);
  if (!ele) {
    if (retry > 0) {
      requestAnimationFrame(() =>
        findAndHighlightElement(elementId, retry - 1),
      );
    }
  } else {
    ele.classList.add("animate-highlight");
    setTimeout(() => {
      ele?.classList.remove("animate-highlight");
    }, 1000);
  }
}

export function getErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

// Backend sends stable codes like "webdav_auth_failed"; show a localized reason
// instead of the raw response details, which are written to the log.
export function getWebdavErrorMessage(err: unknown): string {
  const message = getErrorMessage(err);
  if (!message.startsWith("webdav_")) return message;
  return t(`messages.backup.webdavErrors.${message}`, {
    defaultValue: t("messages.backup.webdavErrors.webdav_unknown"),
  });
}
