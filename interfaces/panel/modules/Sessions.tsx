// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab. Another module can hand over a
// `session_key` intent (Overview's usage queue and subagents do) to show that
// row selected and scrolled into view. A rename or delete made in another
// window arrives as `stream.session_updated` and re-reads the list.
import { cleanup, computed, List, platform, signal, Text, View, type ListRef, type ViewRef } from "nsh";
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
  status?: string | null;
  state?: string | null;
  last_run?: { disposition?: string } | null;
};

const navigationKeys = ["arrowup", "arrowdown", "home", "end"];
const rowKeys = [...navigationKeys, "enter"];

function activity(value?: string) {
  if (!value) return null;
  const time = Date.parse(value);
  if (!Number.isFinite(time)) return null;
  const minutes = Math.floor(Math.max(0, Date.now() - time) / 60_000);
  if (minutes < 1) return "Just now";
  if (minutes < 60) return `${minutes}m ago`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h ago`;
  return value.slice(0, 10);
}

function statusLabel(row: SessionRow) {
  switch (row.last_run?.disposition) {
    case "interrupted": return "Last run interrupted";
    case "unanswered": return "Unanswered";
    case "log_inconsistent": return "Run status unavailable";
    default: return row.status || (row.state === "active" ? null : row.state);
  }
}

// The name a conversation goes by wherever the panel lists it.
export function title(row: SessionRow) {
  return row.topic || row.label || row.key;
}

export function Sessions(props: {
  sdk: PanelSdk;
  workspace?: { selected(): string | null; disabled(): boolean; select(key: string, title: string): void; deleted(): void; openTeam(team: TeamConversation): void };
}) {
  const sessions = signal<SessionRow[] | null>(null);
  const teams = signal<TeamConversation[] | null>(null);
  const showTeams = signal(false);
  const query = signal("");
  const needle = computed(() => query().trim().toLowerCase());
  const displayedSessions = computed(() => {
    const rows = sessions();
    const search = needle();
    return search ? rows?.filter((row) => title(row).toLowerCase().includes(search)) : rows;
  });
  const displayedTeams = computed(() => {
    const search = needle();
    return teams()?.filter((team) => team.name.toLowerCase().includes(search));
  });
  let list: ListRef | undefined;
  let pendingFocus: string | null = null;
  const rowRefs = new Map<string, ViewRef>();
  const moveFocus = (key: string | null, pressed: string) => {
    const shortcut = pressed.toLowerCase();
    if (!navigationKeys.includes(shortcut) || showTeams() || actionDisabled() || action()) return;
    const rows = displayedSessions();
    if (!rows?.length) return;
    const current = key === null ? -1 : rows.findIndex((row) => row.key === key);
    const index = shortcut === "home" ? 0 : shortcut === "end" ? rows.length - 1 :
      Math.max(0, Math.min(rows.length - 1, current + (shortcut === "arrowdown" ? 1 : -1)));
    const next = rows[index].key;
    if (next === key) return;
    pendingFocus = next;
    if (rowRefs.has(next)) {
      focusRow(next);
    } else {
      list?.scrollToIndex({ index, animated: false, viewPosition: 0.5 });
    }
  };
  function focusRow(key: string) {
    if (!active() || pendingFocus !== key || showTeams() || actionDisabled()) return;
    const node = rowRefs.get(key);
    if (!node) return;
    pendingFocus = null;
    node.focus();
  }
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
    const key = target();
    if (key === null) return undefined;
    const index = rows.findIndex((row) => row.key === key);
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

  // Mutations change titles or membership. Settled turns change activity,
  // message counts, and the last-run disposition for rows already shown.
  const stopUpdates = props.sdk.on("stream.session_updated", ({ data }) => {
    const update = data as { session_key?: unknown } | null;
    if (typeof update?.session_key !== "string") return;
    const key = update.session_key;
    if (props.workspace?.selected() === key || sessions()?.some((row) => row.key === key)) void load(false);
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
  function open(row: SessionRow) {
    if (actionDisabled() || action()) return;
    const name = title(row);
    if (props.workspace) props.workspace.select(row.key, name);
    else navigationFailed.set(!props.sdk.navigate("aleph:chat", { session_key: row.key, session_title: name }));
  }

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
      if (edit.kind === "delete" && props.workspace?.selected() === edit.key) props.workspace.deleted();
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
      <Input value={query()} onChange={({ value }) => { pendingFocus = null; query.set(value); }}
        submitBehavior="submit"
        captureKeys={platform.os === "macos" ? undefined : ["arrowdown"]}
        onKeyDown={({ key }) => {
          if (platform.os !== "macos" && key.toLowerCase() === "arrowdown") moveFocus(null, key);
        }}
        onKeyPress={({ key }) => {
          if (platform.os === "macos" && key === "ArrowDown") moveFocus(null, key);
        }}
        onSubmit={() => {
          const match = showTeams() ? undefined : displayedSessions()?.[0];
          if (match) open(match);
        }}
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
            ref={(node) => { list = node; }}
            each={rows()}
            keyExtractor={(row) => row.key}
            initialScrollIndex={targetIndex(rows())}
            empty={<Text class="text-muted-foreground">{query().trim() ? "No matching conversations" : "No sessions yet"}</Text>}
            class="flex-1"
          >
            {(row) => {
              const key = row().key;
              cleanup(() => { rowRefs.delete(key); });
              return <View class="flex-row items-center gap-1 border-b border-border">
                <View role="button"
                  ref={(node) => { rowRefs.set(key, node); }}
                  onLayout={() => focusRow(key)}
                  disabled={actionDisabled()}
                  focusable
                  captureKeys={rowKeys} onKeyDown={(event) => {
                    if (event.key.toLowerCase() === "enter") {
                      if (!event.repeat) open(row());
                    } else moveFocus(key, event.key);
                  }}
                  onPress={() => open(row())}
                  accessibilityLabel={`Open chat ${title(row())}`}
                  accessibilityState={{ selected: isSelected(key) }}
                  class={`flex-1 min-w-0 flex-col items-start gap-1 rounded-(--radius) border px-2 py-2 focus-visible:border-primary ${isSelected(key) ? "border-primary/40 bg-muted" : "border-transparent active:bg-muted"}`}
                >
                  <Text class="text-foreground font-medium" style={{ numberOfLines: 2 }}>{title(row())}</Text>
                  <View class="flex-row flex-wrap gap-x-2">
                    <Text class="text-xs text-muted-foreground">{row().message_count ?? 0} messages</Text>
                    <If when={activity(row().last_active_at)}>{(when) => <Text class="text-xs text-muted-foreground">{when()}</Text>}</If>
                    <If when={statusLabel(row())}>{(status) => <Text class="text-xs text-foreground" style={{ numberOfLines: 1 }}>{status()}</Text>}</If>
                  </View>
                </View>
                <View class="shrink-0 flex-col">
                  <Button class="rounded px-1 focus-visible:bg-muted" disabled={actionDisabled()} accessibilityLabel={`Rename ${title(row())}`}
                    onPress={() => { topic.set(title(row())); action.set({ key, kind: "rename" }); }}><Text class="text-xs text-muted-foreground">Rename</Text></Button>
                  <Button class="rounded px-1 focus-visible:bg-muted" disabled={actionDisabled()} accessibilityLabel={`Delete ${title(row())}`}
                    onPress={() => action.set({ key, kind: "delete" })}><Text class="text-xs text-muted-foreground">Delete</Text></Button>
                </View>
              </View>;
            }}
          </List>
        )}
      </If>
    </View>
  );
}
