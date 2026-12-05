import { cleanup, Overlay, Scroll, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";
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

export function CuratedMemory(props: { sdk: PanelSdk; agentId: string; close: () => void }) {
  const agentId = props.agentId;
  const snapshot = signal<CuratedSnapshot | null>(null);
  const failed = signal(false);
  const action = signal<EntryAction | null>(null);
  const draft = signal("");
  const saving = signal(false);
  const writeError = signal<string | null>(null);
  let attempt: { content: string; key: string } | null = null;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const current = () => mounted && props.sdk.active();

  function select(next: EntryAction | null) {
    if (saving()) return;
    attempt = null;
    writeError.set(null);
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
    writeError.set(null);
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
      if (current()) writeError.set(error instanceof RpcError ? error.message : "Unable to update curated memory.");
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
    <View class="w-full max-w-lg gap-3 rounded-xl border border-border bg-card p-4 shadow-xl">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-lg font-semibold">Curated memory</Text>
        <Button accessibilityLabel="Close curated memory" onPress={props.close}><Text>Close</Text></Button>
      </View>
      <If when={failed()}><Text class="text-destructive">Unable to read curated memory.</Text></If>
      <If when={!snapshot() && !failed()}><Text class="text-muted-foreground">Loading curated memory…</Text></If>
      <If when={snapshot()}>{(data) => <View class="gap-2">
        <Text>{`${data().usage_chars} / ${data().limit} characters · ${data().usage_pct}%`}</Text>
        <If when={data().legacy}><Text class="text-muted-foreground">Legacy memory format</Text></If>
        <Scroll class="max-h-80" scrollbar>
          <View class="gap-2">
            <If when={!data().entries.length}><Text class="text-muted-foreground">No curated entries.</Text></If>
            <Each of={data().entries.map((entry, index) => ({ entry, index }))} key={(row) => row.index}>{(row) => <View class="gap-1">
              <Text>{row().entry.text}</Text>
              <Text class="text-muted-foreground">{`${row().entry.chars} characters`}</Text>
              <If when={action()?.index !== row().index}>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={saving()} onPress={() => select({ kind: "edit", ...row() })}><Text>Edit entry</Text></Button>
                  <Button disabled={saving()} onPress={() => select({ kind: "remove", ...row() })}><Text>Remove entry</Text></Button>
                </View>
              </If>
              <If when={action()?.index === row().index}>
                <If when={action()?.kind === "edit"}>
                  <Input accessibilityLabel="Curated entry text" multiline value={draft()}
                    onChange={({ value }) => draft.set(value)} disabled={saving()} />
                  <Button disabled={saving() || !draft().trim() || draft() === row().entry.text}
                    onPress={() => void save()}><Text>Save entry</Text></Button>
                </If>
                <If when={action()?.kind === "remove"}>
                  <Text>Remove this entry from curated memory?</Text>
                  <Button disabled={saving()} onPress={() => void save()}><Text>Confirm removal</Text></Button>
                </If>
                <Button disabled={saving()} onPress={() => select(null)}><Text>Cancel</Text></Button>
                <If when={writeError()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
              </If>
            </View>}</Each>
          </View>
        </Scroll>
      </View>}</If>
    </View>
  </Overlay>;
}
