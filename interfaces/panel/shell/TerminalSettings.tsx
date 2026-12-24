import { MessageError, messageSignal, type Translator, type MessageRef } from "../i18n";
import { cleanup, signal, Text } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelCheck, PanelField, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import type { PanelSdk } from "./sdk";

type Config = {
  enabled: boolean;
  font_family: string;
  font_size_px: number;
  max_sessions: number;
  scrollback_lines: number;
  idle_timeout_seconds: number;
};
type NumericKey = Exclude<keyof Config, "enabled" | "font_family">;
type Draft = { enabled: boolean; font_family: string } & Record<NumericKey, string>;

const numbers: readonly { key: NumericKey; label: (t: Translator) => string; min: number; max: number }[] = [
  { key: "font_size_px", label: t => t("policies.panel.terminal_font_size_px"), min: 6, max: 96 },
  { key: "max_sessions", label: t => t("policies.panel.maximum_terminal_sessions"), min: 0, max: Number.MAX_SAFE_INTEGER },
  { key: "scrollback_lines", label: t => t("policies.panel.terminal_scrollback_lines"), min: 0, max: 4_294_967_295 },
  { key: "idle_timeout_seconds", label: t => t("policies.panel.terminal_idle_timeout_seconds"), min: 0, max: 86_400 },
];

export function TerminalSettings(props: { sdk: PanelSdk; t: Translator }) {
  const { t } = props;
  const saved = signal<Config | null>(null);
  const draft = signal<Draft | null>(null);
  const status = messageSignal(t);
  // Whether `status` reports a refusal or an invalid value, not a result.
  const statusError = signal(false);
  const pending = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const dirty = () => {
    const current = saved();
    const next = draft();
    return !!current && !!next && (next.enabled !== current.enabled || next.font_family !== current.font_family ||
      numbers.some(({ key }) => next[key] !== String(current[key])));
  };

  function update(patch: Partial<Draft>) {
    const value = draft();
    if (!value || pending()) return;
    draft.set({ ...value, ...patch });
    report("");
  }

  const rangeError = signal<(typeof numbers)[number] | null>(null);
  const details = signal("");
  function report(message: string | MessageRef, error = false) {
    rangeError.set(null);
    details.set("");
    status.set(message);
    statusError.set(error);
  }

  async function read() {
    const terminal = await props.sdk.invoke("config.get", { section: "policies.terminal" }) as Config | null;
    if (!active()) return;
    if (!terminal) throw new MessageError(t, { key: "policies.panel.terminal_settings_are_unavailable", args: undefined });
    saved.set(terminal);
    draft.set({
      enabled: terminal.enabled,
      font_family: terminal.font_family,
      font_size_px: String(terminal.font_size_px),
      max_sessions: String(terminal.max_sessions),
      scrollback_lines: String(terminal.scrollback_lines),
      idle_timeout_seconds: String(terminal.idle_timeout_seconds),
    });
  }

  async function refresh() {
    if (!active() || pending()) return;
    pending.set(true);
    report("");
    try {
      await read();
    } catch (failure) {
      if (active()) report(failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure), true);
    } finally {
      if (active()) pending.set(false);
    }
  }

  async function save() {
    const current = saved();
    const next = draft();
    if (!active() || pending() || !current || !next || !dirty()) return;
    const patch: Partial<Config> = {};
    if (next.enabled !== current.enabled) patch.enabled = next.enabled;
    if (next.font_family !== current.font_family) patch.font_family = next.font_family;
    for (const { key, label, min, max } of numbers) {
      if (next[key] === String(current[key])) continue;
      const value = Number(next[key]);
      if (!/^\d+$/.test(next[key]) || !Number.isSafeInteger(value) || value < min || value > max) {
        report("", true);
        rangeError.set({ key, label, min, max });
        return;
      }
      if (value !== current[key]) patch[key] = value;
    }
    pending.set(true);
    report("");
    let applied = false;
    try {
      if (Object.keys(patch).length) {
        const result = await props.sdk.invoke("config.patch", {
          path: "policies.terminal", patch, idempotency_key: newIdempotencyKey(),
        }) as { success?: boolean; status?: string; warnings?: string[]; reload_impact?: { hint?: string } };
        if (!active()) return;
        if (result.success === false || (result.status !== undefined && result.status !== "ok")) {
          throw new MessageError(t, { key: "policies.panel.gateway_rejected_the_terminal_settings", args: undefined });
        }
        applied = true;
        await read();
        if (active()) {
          report({ key: "policies.panel.terminal_settings_saved", args: undefined });
          details.set([ ...(result.warnings ?? []), result.reload_impact?.hint].filter(Boolean).join(" "));
        }
      } else {
        await read();
      }
    } catch (failure) {
      if (!active()) return;
      if (applied) report({ key: "policies.panel.terminal_settings_saved_reload_to_read_the_current_values", args: undefined });
      else report(failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure), true);
    } finally {
      if (active()) pending.set(false);
    }
  }

  void refresh();
  return <PanelSection title={t("policies.panel.terminal")}>
    <If when={!!draft()}>{() => <>
      <PanelCheck label={t("policies.panel.terminal_access")} checked={draft()!.enabled} disabled={pending()}
        change={(enabled) => update({ enabled })} />
      <PanelField label={t("policies.panel.terminal_font_family")}>
        <PanelInput accessibilityLabel={t("policies.panel.terminal_font_family")} disabled={pending()}
          value={draft()!.font_family} onChange={({ value }) => update({ font_family: value })} />
      </PanelField>
      <Each of={numbers} key={(field) => field.key}>{(field) =>
        <PanelField label={field().label(t)}>
          <PanelInput accessibilityLabel={field().label(t)} disabled={pending()}
            value={draft()![field().key]} onChange={({ value }) => update({ [field().key]: value })} />
        </PanelField>}
      </Each>
      <Text class="text-xs text-muted-foreground">{t("policies.panel.set_the_idle_timeout_to_0_to_disable_automatic")}</Text>
    </>}</If>
    <PanelRow>
      <PanelAction tone="quiet" label={t("policies.panel.reload_terminal_settings")} disabled={pending()} onPress={() => void refresh()} />
      <PanelAction label={t("policies.panel.save_terminal_settings")} tone="primary"
        disabled={pending() || !dirty()} onPress={() => void save()} />
    </PanelRow>
    <If when={rangeError()}>{field => <PanelStatus error message={t("policies.panel.numeric_range", { label: String(field().label(t)), min: String(field().min), max: String(field().max) })} />}</If>
    <If when={!!status()}><PanelStatus message={[status(), details()].filter(Boolean).join(" ")} error={statusError()} /></If>
  </PanelSection>;
}
