import { signal } from "nsh";
import { createTranslator, resolveLocale } from "./generated";
export { createTranslator, terminationReason, localeOptions, resolveLocale, type Args, type Locale, type MessageRef, type Translator } from './generated';

export function createPanelI18n(hostLocale: () => string) {
  const language = signal<string | null>(null);
  const locale = () => resolveLocale(language() ?? hostLocale());
  return { locale, t: createTranslator(locale), setGatewayLanguage: (value: string | null) => language.set(value) };
}
