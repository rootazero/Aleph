// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab. Another module can hand over a
// `session_key` intent (Overview's usage queue and subagents do) to show that
// row selected and scrolled into view. A rename or delete made in another
// window arrives as `stream.session_updated` and re-reads the list.
import { cleanup, List, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import type { TeamConversation } from "./chat/TeamConversation";
import { newIdempotencyKey } from "./chatIdempotency";

export type SessionRow = {
  key: string;
  label?: string | null;
  topic?: string | null;
  message_count?: number;
  last_active_at?: string;
};

// The name a conversation goes by wherever the panel lists it.
export function title(row: SessionRow) {
  return row.topic || row.label || row.key;
}

export function Sessions(props: {
  sdk: PanelSdk;
  workspace?: { selected(): string | null; disabled(): boolean; select(key: string | null): void; openTeam(team: TeamConversation): void };
}) {
  const sessions = signal<SessionRow[] | null>(null);
  const teams = signal<TeamConversation[] | null>(null);
  const showTeams = signal(false);
  const query = signal("");
  const needle = () => query().trim().toLowerCase();
  const displayedSessions = () => {
    const rows = sessions();
    return needle() ? rows?.filter((row) => title(row).toLowerCase().includes(needle())) : rows;
  };
  const displayedTeams = () => teams()?.filter((team) => team.name.toLowerCase().includes(needle()));
  const action = signal<{ key: string; kind: "rename" | "delete" } | null>(null);
  const topic = signal("");
  const updating = signal(false);
  const error = signal<string | null>(null);
  const navigationFailed = signal(false);
  // Chat's embedded list follows Chat's own conversation, so only the standalone
  // list reads a handed-over session. The shell hands it over once per navigation.
  const handedOver = props.workspace ? undefined : props.sdk.intent()?.session_key;
  const target = signal(typeof handedOver === "string" ? handedOver : null);
  const isSelected = (key: string) => props.workspace ? props.workspace.selected() === key : target() === key;
  const targetMissing = () => {
    const rows = sessions();
    return target() !== null && rows !== null && !rows.some((row) => row.key === target());
  };
  // A long list opens on the handed-over row rather than its first rows.
  const targetIndex = (rows: SessionRow[]) => {
    const index = rows.findIndex((row) => row.key === target());
    return index >= 0 ? index : undefined;
  };
  const loading = signal(false);
  // Set when another window changed a listed conversation while a read was
  // already in flight: that read may predate the change, so read again after.
  let sessionsStale = false;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();

  async function load(teamDirectory = showTeams()) {
    if (!active()) return;
    if (loading()) {
      if (!teamDirectory) sessionsStale = true;
      return;
    }
    if (!teamDirectory) sessionsStale = false;
    loading.set(true);
    error.set(null);
    try {
      if (teamDirectory) {
        const result = await props.sdk.invoke("teams.list") as { teams?: TeamConversation[] } | null;
        if (active()) teams.set(result?.teams ?? []);
      } else {
        const result = await props.sdk.invoke("sessions.list") as { sessions?: SessionRow[] } | null;
        if (active()) {
          const rows = result?.sessions ?? [];
          sessions.set(rows);
          // A rename or delete form open on a conversation deleted elsewhere
          // would only fail with "not found".
          const edit = action();
          if (edit && !updating() && !rows.some((row) => row.key === edit.key)) action.set(null);
        }
      }
    } catch (failure) {
      if (active()) error.set((failure as Error).message);
    } finally {
      if (active()) {
        loading.set(false);
        if (sessionsStale) void load(false);
      }
    }
  }

  // The Gateway announces a rename or delete with `stream.session_updated`
  // and no `origin_run_id`; a frame that names a run is a turn finishing,
  // which renames nothing. Only a conversation this list shows is re-read.
  const stopUpdates = props.sdk.on("stream.session_updated", ({ data }) => {
    const update = data as { session_key?: unknown; origin_run_id?: unknown } | null;
    if (typeof update?.session_key !== "string" || update.origin_run_id) return;
    const key = update.session_key;
    if (sessions()?.some((row) => row.key === key)) void load(false);
  });
  // Frames are not replayed: after a gap, a rename made meanwhile is only
  // found by reading again.
  const stopGaps = props.sdk.on("connection.", ({ topic }) => {
    if ((topic === "connection.warning" || topic === "connection.stale") && sessions() !== null) void load(false);
  });
  cleanup(() => {
    stopUpdates();
    stopGaps();
  });
  const actionDisabled = () => updating() || (props.workspace?.disabled() ?? false);

  async function save() {
    const edit = action();
    if (!edit || actionDisabled() || loading() || !active()) return;
    const nextTopic = topic().trim();
    if (edit.kind === "rename" && !nextTopic) return;
    updating.set(true);
    error.set(null);
    try {
      const params = { session_key: edit.key, idempotency_key: newIdempotencyKey() };
      if (edit.kind === "rename") {
        await props.sdk.invoke("sessions.set_topic", { ...params, topic: nextTopic });
      } else {
        await props.sdk.invoke("sessions.delete", params);
      }
      if (!active()) return;
      if (edit.kind === "delete" && props.workspace?.selected() === edit.key) props.workspace.select(null);
      if (edit.kind === "delete" && target() === edit.key) target.set(null);
      action.set(null);
      await load();
    } catch (failure) {
      if (active()) error.set((failure as Error).message);
    } finally {
      if (active()) updating.set(false);
    }
  }

  void load();

  return (
    <View class="flex-1 gap-2 p-4">
      <If when={props.workspace !== undefined}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="font-medium text-foreground">Sessions</Text>
          <Button disabled={loading()} onPress={() => void load()} accessibilityLabel="Refresh sessions"><Text>Refresh</Text></Button>
        </View>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={loading() || updating() || !showTeams()} onPress={() => {
          showTeams.set(false);
          error.set(null);
        }}><Text>Conversations</Text></Button>
        <Button disabled={loading() || updating() || showTeams()} onPress={() => {
          showTeams.set(true);
          action.set(null);
          void load(true);
        }}><Text>Team conversations</Text></Button>
      </View>
      <Input value={query()} onChange={({ value }) => query.set(value)}
        placeholder="Search conversations" accessibilityLabel="Search conversations" />
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={navigationFailed()}>
        <Text class="text-destructive">Chat is hidden. Show it in Settings to open this conversation.</Text>
      </If>
      <If when={!showTeams() && targetMissing()}>
        <Text class="text-muted-foreground">That conversation is no longer in your sessions.</Text>
      </If>
      <If when={action()}>{(edit) => (
        <View class="gap-2 rounded border border-input p-2">
          <If when={edit().kind === "rename"} else={<Text>Delete this conversation and its history?</Text>}>
            <Input value={topic()} onChange={({ value }) => topic.set(value)}
              accessibilityLabel="Conversation title" onSubmit={() => void save()} />
          </If>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={actionDisabled() || loading() || (edit().kind === "rename" && !topic().trim())}
              onPress={() => void save()}><Text>{edit().kind === "rename" ? "Save conversation title" : "Delete conversation"}</Text></Button>
            <Button disabled={updating()} onPress={() => action.set(null)}><Text>Cancel</Text></Button>
          </View>
        </View>
      )}</If>
      <If when={showTeams()}>
        <If when={displayedTeams()} else={<If when={loading()}><Text>Loading teams…</Text></If>}>
          {(rows) => <List each={rows()} class="flex-1" keyExtractor={(team) => team.id}
            empty={<Text class="text-muted-foreground">{needle() ? "No matching teams" : "No teams available"}</Text>}>
            {(team) => <Button disabled={actionDisabled()} class="justify-start rounded p-2"
              onPress={() => {
                if (props.workspace) props.workspace.openTeam(team());
                else navigationFailed.set(!props.sdk.navigate("aleph:chat", { team_id: team().id, team_name: team().name }));
              }}><Text>{team().name}</Text></Button>}
          </List>}
        </If>
      </If>
      <If when={!showTeams() ? displayedSessions() : null} else={<If when={!showTeams() && loading()}><Text class="text-muted-foreground">Loading sessions…</Text></If>}>
        {(rows) => (
          <List
            each={rows()}
            keyExtractor={(row) => row.key}
            initialScrollIndex={targetIndex(rows())}
            empty={<Text class="text-muted-foreground">{query().trim() ? "No matching conversations" : "No sessions yet"}</Text>}
            class="flex-1"
          >
            {(row) => (
              <View class="flex-row items-center gap-1">
                <Button
                  disabled={actionDisabled()}
                  onPress={() => {
                    if (props.workspace) props.workspace.select(row().key);
                    else navigationFailed.set(!props.sdk.navigate("aleph:chat", { session_key: row().key }));
                  }}
                  accessibilityLabel={`Open chat ${title(row())}`}
                  selected={isSelected(row().key)}
                  class={isSelected(row().key)
                    ? "flex-1 flex-row justify-between gap-2 rounded-(--radius) bg-muted px-2 py-2"
                    : "flex-1 flex-row justify-between gap-2 rounded-(--radius) px-2 py-2 active:bg-muted"}
                >
                  <Text class="flex-1 text-foreground">{title(row())}</Text>
                  <Text class="text-muted-foreground">{row().message_count ?? 0} messages</Text>
                </Button>
                <Button disabled={actionDisabled()} accessibilityLabel={`Rename ${title(row())}`}
                  onPress={() => { topic.set(title(row())); action.set({ key: row().key, kind: "rename" }); }}><Text>Rename</Text></Button>
                <Button disabled={actionDisabled()} accessibilityLabel={`Delete ${title(row())}`}
                  onPress={() => action.set({ key: row().key, kind: "delete" })}><Text>Delete</Text></Button>
              </View>
            )}
          </List>
        )}
      </If>
    </View>
  );
}
