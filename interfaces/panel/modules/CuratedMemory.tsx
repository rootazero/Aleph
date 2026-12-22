import { messageSignal, type Translator } from "../i18n";
import { cleanup, Overlay, Scroll, signal, Text, View } from "nsh";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { PanelAction, PanelEmpty, PanelFloat, PanelInput, PanelStatus } from "../ui";
import { newIdempotencyKey } from "./chatIdempotency";

type CuratedEntry = { text: string; chars: number };
type EntryAction = { kind: "edit" | "remove"; index: number; entry: CuratedEntry };
type CuratedSnapshot = {
  entries: CuratedEntry[];
  usage_chars: number;
  usage_pct: number;
  limit: number;
  legacy: boolean;
};

const isCount = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

function readSnapshot(value: unknown): CuratedSnapshot {
  if (typeof value !== "object" || value === null) throw new Error("Invalid curated memory snapshot.");
  const snapshot = value as CuratedSnapshot;
  if (!Array.isArray(snapshot.entries) || !snapshot.entries.every(entry =>
    entry && typeof entry.text === "string" && isCount(entry.chars))
    || !isCount(snapshot.usage_chars) || !isCount(snapshot.usage_pct)
    || !isCount(snapshot.limit) || typeof snapshot.legacy !== "boolean") {
    throw new Error("Invalid curated memory snapshot.");
  }
  return snapshot;
}

export function CuratedMemory(props: { t: Translator; sdk: PanelSdk; agentId: string; close: () => void }) {
  const agentId = props.agentId;
  const snapshot = signal<CuratedSnapshot | null>(null);
  const failed = signal(false);
  const action = signal<EntryAction | null>(null);
  const draft = signal("");
  const saving = signal(false);
  const writeError = messageSignal(props.t);
  let attempt: { content: string; key: string } | null = null;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const current = () => mounted && props.sdk.active();

  function select(next: EntryAction | null) {
    if (saving()) return;
    attempt = null;
    writeError.set("");
    draft.set(next?.kind === "edit" ? next.entry.text : "");
    action.set(next);
  }

  async function save() {
    const selected = action();
    if (!selected || saving() || !current()) return;
    const content = draft();
    if (selected.kind === "edit" && (!content.trim() || content === selected.entry.text)) return;
    if (attempt?.content !== content) attempt = { content, key: newIdempotencyKey() };
    const params = { agent_id: agentId, old_text: selected.entry.text, idempotency_key: attempt.key };
    saving.set(true);
    writeError.set("");
    try {
      const reply = selected.kind === "edit"
        ? await props.sdk.invoke("memory.curated.replace", { ...params, content })
        : await props.sdk.invoke("memory.curated.remove", params);
      if (!current()) return;
      snapshot.set(readSnapshot(reply));
      action.set(null);
      draft.set("");
      attempt = null;
    } catch (error) {
      if (current()) writeError.set(error instanceof RpcError ? error.message : { key: "memory.panel.curated_update", args: undefined });
    } finally {
      if (current()) saving.set(false);
    }
  }

  async function load() {
    try {
      const response = await props.sdk.invoke("memory.curated.list", { agent_id: agentId });
      if (mounted && props.sdk.active()) snapshot.set(readSnapshot(response));
    } catch {
      if (mounted && props.sdk.active()) failed.set(true);
    }
  }

  void load();

  return <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
    <PanelFloat class="w-full max-w-lg gap-3 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-lg font-semibold text-foreground">{props.t("memory.panel.curated")}</Text>
        <PanelAction tone="quiet" accessibilityLabel={props.t("memory.panel.close_curated")} onPress={props.close}>
          <Text class="text-sm text-foreground">{props.t("memory.panel.close")}</Text>
        </PanelAction>
      </View>
      <If when={failed()}><PanelStatus error message={props.t("memory.panel.curated_failed")} /></If>
      <If when={!snapshot() && !failed()}><PanelStatus message={props.t("memory.panel.curated_loading")} /></If>
      <If when={snapshot()}>{(data) => <View class="gap-2">
        <Text class="text-xs tabular-nums text-muted-foreground">{props.t("memory.panel.curated_usage", { used: String(data().usage_chars), limit: String(data().limit), percent: String(data().usage_pct) })}</Text>
        <If when={data().legacy}><PanelStatus message={props.t("memory.panel.legacy")} /></If>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2">
            <If when={!data().entries.length}><PanelEmpty text={props.t("memory.panel.no_entries")} /></If>
            <Each of={data().entries.map((entry, index) => ({ entry, index }))} key={(row) => row.index}>{(row) => <View class="gap-1">
              <Text class="text-sm text-foreground">{row().entry.text}</Text>
              <Text class="text-xs tabular-nums text-muted-foreground">{props.t("memory.panel.entry_size", { count: String(row().entry.chars) })}</Text>
              <If when={action()?.index !== row().index}>
                <View class="flex-row flex-wrap gap-2">
                  <PanelAction tone="quiet" disabled={saving()} onPress={() => select({ kind: "edit", ...row() })} label={props.t("memory.panel.edit_entry")} />
                  <PanelAction tone="danger" disabled={saving()} onPress={() => select({ kind: "remove", ...row() })} label={props.t("memory.panel.remove_entry")} />
                </View>
              </If>
              <If when={action()?.index === row().index}>
                <If when={action()?.kind === "edit"}>
                  <PanelInput accessibilityLabel={props.t("memory.panel.entry_text")} multiline value={draft()}
                    onChange={({ value }) => draft.set(value)} disabled={saving()} />
                  <PanelAction tone="primary" class="self-start" disabled={saving() || !draft().trim() || draft() === row().entry.text}
                    busy={saving()} onPress={() => void save()} label={props.t("memory.panel.save_entry")} />
                </If>
                <If when={action()?.kind === "remove"}>
                  <Text class="text-sm text-foreground">{props.t("memory.panel.remove_confirm")}</Text>
                  <PanelAction tone="danger" class="self-start" disabled={saving()} busy={saving()} onPress={() => void save()}
                    label={props.t("memory.panel.confirm_removal")} />
                </If>
                <PanelAction tone="quiet" class="self-start" disabled={saving()} onPress={() => select(null)} label={props.t("common.cancel")} />
                <If when={writeError()}>{(message) => <PanelStatus error message={message()} />}</If>
              </If>
            </View>}</Each>
          </View>
        </Scroll>
      </View>}</If>
    </PanelFloat>
  </Overlay>;
}
