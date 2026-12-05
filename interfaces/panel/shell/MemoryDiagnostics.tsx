import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";

type Stage = { name: string; duration_ms: number; input_count: number; output_count: number };
type Trace = { trace: { stages: Stage[] }; results: unknown[] };
type Dream = {
  daily: { date: string; content: string }[];
  synthesis: { path: string; title: string }[];
  runs: { id: string; pipeline_type: string; duration_ms: number }[];
  namespaces: { namespace: string }[];
};
type Corrections = { corrections: { id: string; content: string; status: string; suggested_rule?: string }[] };
type Report = { kind: "trace"; data: Trace } | { kind: "dream"; data: Dream } |
  { kind: "corrections"; data: Corrections };

export function MemoryDiagnostics(props: { sdk: PanelSdk; agentId?: string }) {
  const agentId = props.agentId;
  const scope = agentId ? { agent_id: agentId } : {};
  const query = signal("");
  const namespace = signal("");
  const includeDistilled = signal(true);
  const report = signal<Report | null>(null);
  const busy = signal(false);
  const failure = signal("");
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  async function run(kind: Report["kind"]) {
    if (!active() || busy()) return;
    busy.set(true);
    failure.set("");
    report.set(null);
    try {
      const sdk = props.sdk;
      let result: Report;
      if (kind === "trace") {
        const data = await sdk.invoke("memory.retrieve_with_trace", { ...scope, query: query().trim(), limit: 10 }) as Trace;
        if (!Array.isArray(data?.trace?.stages) || !Array.isArray(data.results)) throw new Error();
        result = { kind, data };
      } else if (kind === "dream") {
        const data = await sdk.invoke("dreaming.list_insights", {
          limit: 20, ...(namespace() ? { agent_id: namespace() } : {}),
        }) as Dream;
        if (!Array.isArray(data?.daily) || !Array.isArray(data.synthesis) ||
            !Array.isArray(data.runs) || !Array.isArray(data.namespaces)) throw new Error();
        result = { kind, data };
      } else {
        const data = await sdk.invoke("memory.list_corrections", {
          ...scope, limit: 25, include_distilled: includeDistilled(),
        }) as Corrections;
        if (!Array.isArray(data?.corrections)) throw new Error();
        result = { kind, data };
      }
      if (active()) report.set(result);
    } catch (error) {
      if (active()) failure.set(error instanceof RpcError ? error.message : "The Gateway returned an unreadable memory report.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  const trace = () => { const value = report(); return value?.kind === "trace" ? value.data : null; };
  const dream = () => { const value = report(); return value?.kind === "dream" ? value.data : null; };
  const corrections = () => { const value = report(); return value?.kind === "corrections" ? value.data.corrections : null; };

  return <View class="gap-2 border-t border-border pt-3">
    <Text class="text-lg text-foreground">Memory diagnostics</Text>
    <Input accessibilityLabel="Memory trace query" value={query()} onChange={({ value }) => query.set(value)} />
    <View class="flex-row flex-wrap gap-2">
      <Button disabled={busy() || !query().trim()} onPress={() => void run("trace")}><Text>Run retrieval trace</Text></Button>
      <If when={!agentId}>
        <Button disabled={busy()} onPress={() => { namespace.set(""); void run("dream"); }}><Text>Load Dream insights</Text></Button>
      </If>
      <Button disabled={busy()} onPress={() => void run("corrections")}><Text>Load corrections</Text></Button>
    </View>
    <Checkbox disabled={busy()} checked={includeDistilled()} onChange={(event) => includeDistilled.set(event.checked)}>
      <Text>Include distilled corrections</Text>
    </Checkbox>
    <If when={busy()}><Text accessibilityLiveRegion="polite">Loading memory report…</Text></If>
    <If when={failure()}><Text accessibilityLiveRegion="polite">{failure()}</Text></If>
    <If when={trace()}>{(value) => <View class="gap-1">
      <Text>{`${value().results.length} retrieval matches`}</Text>
      <Each of={value().trace.stages} key={(stage) => stage.name}>{(stage) => <Text>
        {`${stage().name} · ${stage().input_count} → ${stage().output_count} · ${stage().duration_ms} ms`}
      </Text>}</Each>
    </View>}</If>
    <If when={dream()}>{(value) => <View class="gap-2">
      <Each of={value().namespaces} key={(item) => item.namespace}>{(item) => <Button disabled={busy() || item().namespace === namespace()}
        onPress={() => { namespace.set(item().namespace); void run("dream"); }}><Text>{item().namespace}</Text></Button>}</Each>
      <If when={!value().daily.length && !value().synthesis.length && !value().runs.length}><Text>No Dream activity recorded.</Text></If>
      <Each of={value().daily} key={(item) => item.date}>{(item) => <Text>{`${item().date} · ${item().content}`}</Text>}</Each>
      <Each of={value().synthesis} key={(item) => item.path}>{(item) => <Text>{item().title}</Text>}</Each>
      <Each of={value().runs} key={(item) => item.id}>{(item) => <Text>{`${item().pipeline_type} · ${item().duration_ms} ms`}</Text>}</Each>
    </View>}</If>
    <If when={corrections()}>{(rows) => <View class="gap-2">
      <If when={rows().length === 0}><Text>No corrections recorded.</Text></If>
      <Each of={rows()} key={(row) => row.id}>{(row) => <View class="gap-1">
        <Text>{`${row().status} · ${row().content}`}</Text>
        <If when={row().suggested_rule}><Text>{row().suggested_rule}</Text></If>
      </View>}</Each>
    </View>}</If>
  </View>;
}
