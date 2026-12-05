import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { SessionArchivePreview } from "./SessionArchivePreview";
import { SessionArchiveSearch } from "./SessionArchiveSearch";
import type { PanelSdk } from "./sdk";

type SessionRow = {
  session_id: string;
  agent_id: string;
  workspace_id: string | null;
  started_at: number;
  message_count: number;
  tool_call_count: number;
  compression_status: string;
};
type Filters = {
  agent_id?: string;
  workspace_id?: string;
  start_date?: number;
  end_date?: number;
  compression_status?: string;
};
type Page = { sessions: SessionRow[]; has_more: boolean; total: number };
const pageSize = 20;
const statusChoices = ["All", "Pending", "Compressed", "Archived"];

function utcDate(value: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return null;
  const date = new Date(`${value}T00:00:00Z`);
  if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== value) return null;
  return date.getTime() / 1000;
}

export function SessionArchive(props: { sdk: PanelSdk; onChatOpened: () => void }) {
  const { sdk } = props;
  const opened = signal(false);
  const result = signal<Page | null>(null);
  const preview = signal<string | null>(null);
  const search = signal(false);
  const offset = signal(0);
  const agent = signal("");
  const workspace = signal("");
  const startDate = signal("");
  const endDate = signal("");
  const invalidDates = signal(false);
  const status = signal("All");
  const busy = signal(false);
  const error = signal(false);
  let filters: Filters = {};
  let generation = 0;
  cleanup(() => { generation += 1; });

  async function load(nextOffset: number, nextFilters = filters) {
    if (busy() || !sdk.active()) return;
    const attempt = ++generation;
    result.set(null);
    error.set(false);
    busy.set(true);
    try {
      const page = await sdk.invoke("memory.sessions.summary", {
        ...nextFilters, limit: pageSize, offset: nextOffset,
      }) as Page;
      if (attempt !== generation || !sdk.active()) return;
      if (!Array.isArray(page?.sessions) || typeof page.has_more !== "boolean"
        || !Number.isSafeInteger(page.total) || page.total < 0) {
        throw new Error("Invalid archived session page");
      }
      filters = nextFilters;
      offset.set(nextOffset);
      result.set(page);
    } catch {
      if (attempt === generation && sdk.active()) error.set(true);
    } finally {
      if (attempt === generation && sdk.active()) busy.set(false);
    }
  }

  function submit() {
    const next: Filters = {};
    if (agent().trim()) next.agent_id = agent().trim();
    if (workspace().trim()) next.workspace_id = workspace().trim();
    const start = startDate().trim();
    const end = endDate().trim();
    const from = utcDate(start);
    const through = utcDate(end);
    const invalid = (start !== "" && from === null) || (end !== "" && through === null)
      || (from !== null && through !== null && from > through);
    invalidDates.set(invalid);
    if (invalid) {
      result.set(null);
      error.set(false);
      return;
    }
    if (from !== null) next.start_date = from;
    if (through !== null) next.end_date = through + 86_399;
    if (status() !== "All") next.compression_status = status().toLowerCase();
    void load(0, next);
  }

  function close() {
    generation += 1;
    opened.set(false);
    preview.set(null);
    search.set(false);
    result.set(null);
    busy.set(false);
    error.set(false);
    agent.set("");
    workspace.set("");
    startDate.set("");
    endDate.set("");
    invalidDates.set(false);
    status.set("All");
    filters = {};
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Session history</Text>
      <If when={opened()} else={
        <Button onPress={() => { opened.set(true); void load(0); }}><Text>Open session history</Text></Button>
      }>
        <View class="gap-2">
          <Button onPress={close}><Text>Close session history</Text></Button>
          <If when={!preview() && !search()} else={
            <If when={search()} else={
              <SessionArchivePreview sdk={sdk} sessionId={preview() ?? ""} onClose={() => preview.set(null)}
                onChatOpened={props.onChatOpened} />
            }>
              <SessionArchiveSearch sdk={sdk} agentId={agent().trim()} onClose={() => search.set(false)}
                onChatOpened={props.onChatOpened} />
            </If>
          }>
            <Button onPress={() => search.set(true)}><Text>Search session history</Text></Button>
            <Input accessibilityLabel="Session history agent" placeholder="Agent ID" value={agent()} onChange={({ value }) => agent.set(value)} />
            <Input accessibilityLabel="Session history workspace" placeholder="Workspace ID" value={workspace()} onChange={({ value }) => workspace.set(value)} />
            <Input accessibilityLabel="Session history start date" placeholder="From YYYY-MM-DD (UTC)" value={startDate()} onChange={({ value }) => startDate.set(value)} />
            <Input accessibilityLabel="Session history end date" placeholder="Through YYYY-MM-DD (UTC)" value={endDate()} onChange={({ value }) => endDate.set(value)} />
            <If when={invalidDates()}><Text>Enter valid dates in YYYY-MM-DD order.</Text></If>
            <View class="flex-row flex-wrap gap-2">
              <Each of={statusChoices}>
                {(choice) => <Button onPress={() => status.set(choice())}><Text>{status() === choice() ? `${choice()} ✓` : choice()}</Text></Button>}
              </Each>
            </View>
            <Button onPress={submit} disabled={busy()}><Text>Filter session history</Text></Button>
            <If when={busy()}><Text>Loading session history…</Text></If>
            <If when={error()}><Text>Session history is unavailable.</Text></If>
            <If when={result()}>
              <Text>{`${result()?.total} ${result()?.total === 1 ? "session" : "sessions"}`}</Text>
              <If when={result()?.sessions.length === 0}><Text>No sessions match these filters.</Text></If>
              <Each of={result()?.sessions ?? []} key={(row) => row.session_id}>
                {(row) => <View class="gap-1 rounded-md border border-border p-2">
                  <Text>{row().session_id}</Text>
                  <Text class="text-sm text-muted-foreground">{new Date(row().started_at * 1000).toLocaleString()}</Text>
                  <Text class="text-sm text-muted-foreground">{`${row().agent_id} · ${row().compression_status}`}</Text>
                  <Text class="text-sm text-muted-foreground">{`${row().message_count} messages · ${row().tool_call_count} tool calls`}</Text>
                  {row().workspace_id && <Text class="text-sm text-muted-foreground">{row().workspace_id}</Text>}
                  <Button accessibilityLabel={`Preview archived session ${row().session_id}`} onPress={() => preview.set(row().session_id)}>
                    <Text>Preview transcript</Text>
                  </Button>
                </View>}
              </Each>
              <View class="flex-row flex-wrap gap-2">
                <Button onPress={() => void load(offset() - pageSize)} disabled={offset() === 0}><Text>Previous session history page</Text></Button>
                <Button onPress={() => void load(offset() + pageSize)} disabled={!result()?.has_more}><Text>Next session history page</Text></Button>
              </View>
            </If>
          </If>
        </View>
      </If>
    </View>
  );
}
