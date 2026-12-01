// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab.
import { cleanup, List, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type SessionRow = {
  key: string;
  label?: string | null;
  topic?: string | null;
  message_count?: number;
  last_active_at?: string;
};

function title(row: SessionRow) {
  return row.topic || row.label || row.key;
}

export function Sessions(props: {
  sdk: PanelSdk;
  workspace?: { selected(): string | null; disabled(): boolean; select(key: string | null): void };
}) {
  const sessions = signal<SessionRow[] | null>(null);
  const query = signal("");
  const displayedSessions = () => {
    const rows = sessions();
    const needle = query().trim().toLowerCase();
    return needle ? rows?.filter((row) => title(row).toLowerCase().includes(needle)) : rows;
  };
  const action = signal<{ key: string; kind: "rename" | "delete" } | null>(null);
  const topic = signal("");
  const updating = signal(false);
  const error = signal<string | null>(null);
  const navigationFailed = signal(false);
  const loading = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();

  async function load() {
    if (loading() || !active()) return;
    loading.set(true);
    error.set(null);
    try {
      const result = await props.sdk.invoke("sessions.list") as { sessions?: SessionRow[] } | null;
      if (active()) sessions.set(result?.sessions ?? []);
    } catch (failure) {
      if (active()) error.set((failure as Error).message);
    } finally {
      if (active()) loading.set(false);
    }
  }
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
      <Input value={query()} onChange={({ value }) => query.set(value)}
        placeholder="Search conversations" accessibilityLabel="Search conversations" />
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={navigationFailed()}>
        <Text class="text-destructive">Chat is hidden. Show it in Settings to open this conversation.</Text>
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
      <If when={displayedSessions()} else={<If when={loading()}><Text class="text-muted-foreground">Loading sessions…</Text></If>}>
        {(rows) => (
          <List
            each={rows()}
            keyExtractor={(row) => row.key}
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
                  class={props.workspace?.selected() === row().key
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
