import { signal } from "nsh";
import { createTranslator, resolveLocale, type Translator, type MessageRef } from "./generated";
export { createTranslator, terminationReason, localeOptions, resolveLocale, type Args, type Locale, type MessageRef, type Translator } from './generated';

export function createPanelI18n(hostLocale: () => string) {
  const language = signal<string | null>(null);
  const locale = () => resolveLocale(language() ?? hostLocale());
  return { locale, t: createTranslator(locale), setGatewayLanguage: (value: string | null) => language.set(value) };
}

export class MessageError extends Error {
  readonly ref: MessageRef;
  constructor(t: Translator, ref: MessageRef) {
    super(t(ref));
    this.ref = ref;
  }
}

export function resolveMessage(t: Translator, current: string | MessageRef): string {
  return typeof current === "string" ? current : t(current);
}

/** Keep local notices reactive while leaving remote diagnostics verbatim. */
export function messageSignal(t: Translator) {
  const value = signal<string | MessageRef>("");
  const message = () => resolveMessage(t, value());
  message.set = (next: string | MessageRef) => value.set(next);
  return message;
}

export type ReceiptFields = {
  error_code?: string;
  message_id?: string;
  message_args?: { reset?: string; spent?: string; limit?: string };
};

/** Translate only recognized receipt metadata. Remote text never selects a key. */
export function receiptMessage(data: ReceiptFields): MessageRef | undefined {
  const id = data.message_id;
  if (data.error_code === "FAILED") {
    if (id === "errors.receipt_failed" || id === "errors.receipt_delivery_unconfirmed" ||
        id === "errors.receipt_resume_refused" || id === "errors.receipt_resume_pending") {
      return { key: id, args: undefined };
    }
    return;
  }
  if (data.error_code === "SPEND_EXHAUSTED") {
    const args = data.message_args;
    if (typeof args?.reset !== "string") return;
    if (id === "errors.receipt_total") return { key: id, args: { reset: args.reset } };
    if (id === "errors.receipt_per_user" && typeof args.limit === "string" && typeof args.spent === "string") {
      return { key: id, args: { reset: args.reset, limit: args.limit, spent: args.spent } };
    }
    return;
  }
  if (id != null) return;
  switch (data.error_code) {
    case "TIMEOUT": return { key: "errors.receipt_timeout", args: undefined };
    case "CANCELLED": return { key: "errors.receipt_cancelled", args: undefined };
    case "AGENT_BUSY": return { key: "errors.receipt_agent_busy", args: undefined };
    case "RATE_LIMITED": return { key: "errors.receipt_rate_limited", args: undefined };
    case "AUTH": return { key: "errors.receipt_auth", args: undefined };
    case "PROVIDERS_UNREACHABLE": return { key: "errors.receipt_unreachable", args: undefined };
  }
}
