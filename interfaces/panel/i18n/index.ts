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
