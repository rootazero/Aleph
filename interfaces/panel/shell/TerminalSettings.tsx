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

const numbers: readonly { key: NumericKey; label: string; chinese: string; min: number; max: number }[] = [
  { key: "font_size_px", label: "Terminal font size (px)", chinese: "终端字号（像素）", min: 6, max: 96 },
  { key: "max_sessions", label: "Maximum terminal sessions", chinese: "终端会话上限", min: 0, max: Number.MAX_SAFE_INTEGER },
  { key: "scrollback_lines", label: "Terminal scrollback lines", chinese: "终端回滚行数", min: 0, max: 4_294_967_295 },
  { key: "idle_timeout_seconds", label: "Terminal idle timeout (seconds)", chinese: "终端空闲超时（秒）", min: 0, max: 86_400 },
];

export function TerminalSettings(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const t = (english: string, chinese: string) => props.chinese?.() ? chinese : english;
  const saved = signal<Config | null>(null);
  const draft = signal<Draft | null>(null);
  const status = signal("");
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

  function report(message: string, error = false) {
    status.set(message);
    statusError.set(error);
  }

  async function read() {
    const terminal = await props.sdk.invoke("config.get", { section: "policies.terminal" }) as Config | null;
    if (!active()) return;
    if (!terminal) throw new Error(t("Terminal settings are unavailable.", "终端设置不可用。"));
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
      if (active()) report(failure instanceof Error ? failure.message : String(failure), true);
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
    for (const { key, label, chinese, min, max } of numbers) {
      if (next[key] === String(current[key])) continue;
      const value = Number(next[key]);
      if (!/^\d+$/.test(next[key]) || !Number.isSafeInteger(value) || value < min || value > max) {
        report(t(`${label} must be a whole number from ${min} to ${max}.`, `${chinese}须为 ${min} 至 ${max} 的整数。`), true);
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
          throw new Error(t("Gateway rejected the terminal settings.", "Gateway 拒绝了终端设置。"));
        }
        applied = true;
        await read();
        if (active()) report([t("Terminal settings saved.", "终端设置已保存。"),
          ...(result.warnings ?? []), result.reload_impact?.hint].filter(Boolean).join(" "));
      } else {
        await read();
      }
    } catch (failure) {
      if (!active()) return;
      if (applied) report(t("Terminal settings saved. Reload to read the current values.", "终端设置已保存。请重新载入以读取当前值。"));
      else report(failure instanceof Error ? failure.message : String(failure), true);
    } finally {
      if (active()) pending.set(false);
    }
  }

  void refresh();
  return <PanelSection title={t("Terminal", "终端")}>
    <If when={!!draft()}>{() => <>
      <PanelCheck label={t("Terminal access", "终端访问")} checked={draft()!.enabled} disabled={pending()}
        change={(enabled) => update({ enabled })} />
      <PanelField label={t("Terminal font family", "终端字体族")}>
        <PanelInput accessibilityLabel={t("Terminal font family", "终端字体族")} disabled={pending()}
          value={draft()!.font_family} onChange={({ value }) => update({ font_family: value })} />
      </PanelField>
      <Each of={numbers} key={(field) => field.key}>{(field) =>
        <PanelField label={t(field().label, field().chinese)}>
          <PanelInput accessibilityLabel={t(field().label, field().chinese)} disabled={pending()}
            value={draft()![field().key]} onChange={({ value }) => update({ [field().key]: value })} />
        </PanelField>}
      </Each>
      <Text class="text-xs text-muted-foreground">{t("Set the idle timeout to 0 to disable automatic unload.", "空闲超时设为 0 可关闭自动卸载。")}</Text>
    </>}</If>
    <PanelRow>
      <PanelAction tone="quiet" label={t("Reload terminal settings", "重新载入终端设置")} disabled={pending()} onPress={() => void refresh()} />
      <PanelAction label={t("Save terminal settings", "保存终端设置")} tone="primary"
        disabled={pending() || !dirty()} onPress={() => void save()} />
    </PanelRow>
    <If when={!!status()}><PanelStatus message={status()} error={statusError()} /></If>
  </PanelSection>;
}
