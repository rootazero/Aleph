import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "./sdk";
import { SessionArchivePreview } from "./SessionArchivePreview";

type Match = { session_id: string; agent_id: string; started_at: number; excerpt: string };

export function SessionArchiveSearch(props: {
  sdk: PanelSdk;
  agentId: string;
  onClose: () => void;
  onChatOpened: () => void;
}) {
  const query = signal("");
  const matches = signal<Match[] | null>(null);
  const busy = signal(false);
  const error = signal(false);
  const selected = signal<string | null>(null);
  let alive = true;
  cleanup(() => { alive = false; });

  async function search() {
    const value = query().trim();
    if (busy() || !value || !props.sdk.active()) return;
    busy.set(true);
    error.set(false);
    matches.set(null);
    try {
      const response = await props.sdk.invoke("memory.sessions.search_summary", {
        query: value, limit: 20, ...(props.agentId ? { agent_id: props.agentId } : {}),
      }) as { results: Match[] };
      if (!alive || !props.sdk.active()) return;
      if (!Array.isArray(response?.results)) throw new Error("Invalid archive search result");
      matches.set(response.results);
    } catch {
      if (alive && props.sdk.active()) error.set(true);
    } finally {
      if (alive && props.sdk.active()) busy.set(false);
    }
  }

  return (
    <If when={!selected()} else={
      <SessionArchivePreview sdk={props.sdk} sessionId={selected() ?? ""} onClose={() => selected.set(null)}
        onChatOpened={props.onChatOpened} />
    }>
      <View class="gap-2">
        <Button onPress={props.onClose}><Text>Back to session filters</Text></Button>
        <Text class="text-lg text-foreground">Search archived transcripts</Text>
        <If when={props.agentId}><Text class="text-sm text-muted-foreground">{`Agent: ${props.agentId}`}</Text></If>
        <Input accessibilityLabel="Archive search query" placeholder="Search terms" value={query()}
          onChange={({ value }) => query.set(value)} />
        <Button onPress={() => void search()} disabled={busy() || !query().trim() || [...query().trim()].length > 256}>
          <Text>Search transcripts</Text>
        </Button>
        <If when={busy()}><Text>Searching archived transcripts…</Text></If>
        <If when={error()}><Text>Archive search is unavailable.</Text></If>
        <If when={matches()?.length === 0}><Text>No archived transcripts match.</Text></If>
        <Each of={matches() ?? []} key={(match) => match.session_id}>
          {(match) => <View class="gap-1 rounded-md border border-border p-2">
            <Text>{match().session_id}</Text>
            <Text class="text-sm text-muted-foreground">{match().excerpt}</Text>
            <Button accessibilityLabel={`Preview search result ${match().session_id}`} onPress={() => selected.set(match().session_id)}>
              <Text>Preview transcript</Text>
            </Button>
          </View>}
        </Each>
      </View>
    </If>
  );
}
