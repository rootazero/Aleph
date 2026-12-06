import { cleanup, Overlay, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type Decision = { action: string; reason: string; subject: string; created_at: number };
type Ledger = { rows: Decision[]; truncated: boolean };

function isDecision(row: unknown): row is Decision {
  if (typeof row !== "object" || row === null) return false;
  const entry = row as Partial<Decision>;
  return typeof entry.action === "string" && typeof entry.reason === "string"
    && typeof entry.subject === "string" && typeof entry.created_at === "number"
    && Number.isFinite(new Date(entry.created_at * 1000).getTime());
}

export function MemoryWriteLedger(props: { sdk: PanelSdk; agentId: string; close: () => void }) {
  const agentId = props.agentId;
  const ledger = signal<Ledger | null>(null);
  const failed = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function load() {
    try {
      const result = await props.sdk.invoke("memory.trace", {
        agent_id: agentId, target: "", kind: "write_decision", max_results: 20,
      }) as { target: string; write_decisions?: unknown; truncated?: boolean };
      if (!mounted || !props.sdk.active()) return;
      const rows = result?.write_decisions === undefined ? [] : result.write_decisions;
      if (result?.target !== "" || !Array.isArray(rows) || !rows.every(isDecision)) {
        throw new Error("Invalid write decision ledger.");
      }
      ledger.set({ rows, truncated: result.truncated === true });
    } catch {
      if (mounted && props.sdk.active()) failed.set(true);
    }
  }

  void load();

  return <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
    <View class="w-full max-w-lg gap-3 rounded-xl border border-border bg-card p-4 shadow-xl">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-lg font-semibold">Recent write decisions</Text>
        <Button onPress={props.close}><Text>Hide write decisions</Text></Button>
      </View>
      <If when={failed()}><Text class="text-destructive">Unable to read write decisions.</Text></If>
      <If when={!ledger() && !failed()}><Text class="text-muted-foreground">Loading write decisions…</Text></If>
      <If when={ledger()}>{(data) => <Scroll class="max-h-80" scrollbar>
        <View class="gap-2">
          <If when={!data().rows.length}><Text class="text-muted-foreground">No recorded write decisions.</Text></If>
          <Each of={data().rows.map((entry, index) => ({ entry, index }))} key={(row) => row.index}>{(row) => <View>
            <Text>{row().entry.subject}</Text>
            <Text class="text-muted-foreground">{`${row().entry.action} · ${row().entry.reason}`}</Text>
            <Text class="text-muted-foreground">{new Date(row().entry.created_at * 1000).toISOString()}</Text>
          </View>}</Each>
          <If when={data().truncated}><Text class="text-muted-foreground">Older decisions omitted.</Text></If>
        </View>
      </Scroll>}</If>
    </View>
  </Overlay>;
}
