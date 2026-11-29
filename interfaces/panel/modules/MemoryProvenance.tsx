import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type TraceKind = "note" | "raw";
type Trace = {
  target: string;
  notes: string[];
  note_sources?: Array<{ note_path: string; source_path: string; status: "available" | "unavailable" | "not_visited" }>;
  facts?: Array<{ note_path: string; fact_idx: number; text: string; origin: string; inferred: boolean; source_id?: string }>;
  evidence: Array<{ raw_id: string; via_note?: string; via_session?: string; content?: string; pruned: boolean }>;
  truncated?: boolean;
  incomplete?: boolean;
};

const sourceStatus = { available: "Available", unavailable: "Unavailable", not_visited: "Not checked within the trace limit" };

export function MemoryProvenance(props: { sdk: PanelSdk; agentId: string; target: string; kind: TraceKind }) {
  const noun = () => props.kind === "note" ? "sources" : "provenance";
  const open = signal(false);
  const busy = signal(false);
  const trace = signal<Trace | null>(null);
  const failed = signal(false);
  let request = 0;
  cleanup(() => { request += 1; });

  async function load() {
    const { agentId, target, kind } = props;
    const version = ++request;
    const current = () => version === request && props.sdk.active()
      && props.agentId === agentId && props.target === target && props.kind === kind;
    trace.set(null);
    failed.set(false);
    busy.set(true);
    try {
      const result = await props.sdk.invoke("memory.trace", {
        agent_id: agentId, target, kind, max_results: 20, exact_partition: true,
      }) as Trace;
      if (!current()) return;
      if (result?.target !== target || !Array.isArray(result.evidence) || !Array.isArray(result.notes)) {
        throw new Error("Invalid memory trace.");
      }
      trace.set(result);
    } catch {
      if (current()) failed.set(true);
    } finally {
      if (current()) busy.set(false);
    }
  }

  function toggle() {
    if (open()) {
      request += 1;
      open.set(false);
      trace.set(null);
      return;
    }
    open.set(true);
    void load();
  }

  return <View class="gap-2">
    <Button class="self-start" onPress={toggle}><Text>{open() ? `Hide ${noun()}` : `Show ${noun()}`}</Text></Button>
    <If when={open()}>
      <If when={busy()}><Text class="text-muted-foreground">Loading {noun()}…</Text></If>
      <If when={failed()}><Text class="text-destructive">Unable to read {noun()}.</Text></If>
      <If when={trace()}>{(data) => <View class="gap-2">
        <If when={props.kind === "raw" && data().notes.length > 0}>
          <Text class="text-muted-foreground">Citing notes</Text>
          <Each of={data().notes} key={(note) => note}>{(note) => <Text class="text-foreground">{note()}</Text>}</Each>
        </If>
        <If when={(props.kind === "note" || !data().notes.length) && !data().note_sources?.length && !data().facts?.length && !data().evidence.length && !data().truncated && !data().incomplete}>
          <Text class="text-muted-foreground">No recorded sources.</Text>
        </If>
        <Each of={data().note_sources ?? []} key={(row) => JSON.stringify([row.note_path, row.source_path])}>{(row) => <View>
          <Text class="text-foreground">{row().source_path}</Text>
          <Text class="text-muted-foreground">{row().note_path} · {sourceStatus[row().status]}</Text>
        </View>}</Each>
        <Each of={data().facts ?? []} key={(row) => JSON.stringify([row.note_path, row.fact_idx])}>{(row) => <View>
          <Text class="text-foreground">{row().text}</Text>
          <Text class="text-muted-foreground">{row().origin.replaceAll("_", " ")}{row().inferred && row().origin !== "inferred" ? " · inferred" : ""}</Text>
          <If when={row().source_id}><Text class="text-muted-foreground">{row().source_id}</Text></If>
        </View>}</Each>
        <Each of={data().evidence} key={(row) => JSON.stringify([row.raw_id, row.via_note, row.via_session])}>{(row) => <View>
          <Text class="text-muted-foreground">{row().raw_id}</Text>
          <If when={row().via_note ?? row().via_session}><Text class="text-muted-foreground">{row().via_note ?? row().via_session}</Text></If>
          <Text class="text-foreground">{row().pruned ? "Evidence was pruned." : row().content ?? "Evidence is unavailable."}</Text>
        </View>}</Each>
        <If when={data().truncated}><Text class="text-muted-foreground">Trace limit reached.</Text></If>
        <If when={data().incomplete}><Text class="text-muted-foreground">Some recorded sources are unavailable.</Text></If>
      </View>}</If>
    </If>
  </View>;
}
