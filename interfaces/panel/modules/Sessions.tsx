// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab.
import { cleanup, List, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";

type SessionRow = {
  key: string;
  label?: string | null;
  topic?: string | null;
  message_count?: number;
  last_active_at?: string;
};

export function Sessions(props: {
  sdk: PanelSdk;
  workspace?: { selected(): string | null; disabled(): boolean; select(key: string): void };
}) {
  const sessions = signal<SessionRow[] | null>(null);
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
  void load();

  return (
    <View class="flex-1 gap-2 p-4">
      <If when={props.workspace !== undefined}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="font-medium text-foreground">Sessions</Text>
          <Button disabled={loading()} onPress={() => void load()} accessibilityLabel="Refresh sessions"><Text>Refresh</Text></Button>
        </View>
      </If>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={navigationFailed()}>
        <Text class="text-destructive">Chat is hidden. Show it in Settings to open this conversation.</Text>
      </If>
      <If when={sessions()} else={<If when={loading()}><Text class="text-muted-foreground">Loading sessions…</Text></If>}>
        {(rows) => (
          <List
            each={rows()}
            keyExtractor={(row) => row.key}
            empty={<Text class="text-muted-foreground">No sessions yet</Text>}
            class="flex-1"
          >
            {(row) => (
              <Button
                disabled={props.workspace?.disabled() ?? false}
                onPress={() => {
                  if (props.workspace) props.workspace.select(row().key);
                  else navigationFailed.set(!props.sdk.navigate("aleph:chat", { session_key: row().key }));
                }}
                accessibilityLabel={`Open chat ${row().label || row().topic || row().key}`}
                class={props.workspace?.selected() === row().key
                  ? "flex-row justify-between gap-3 rounded-(--radius) bg-muted px-2 py-2"
                  : "flex-row justify-between gap-3 rounded-(--radius) px-2 py-2 active:bg-muted"}
              >
                <Text class="flex-1 text-foreground">{row().label || row().topic || row().key}</Text>
                <Text class="text-muted-foreground">{row().message_count ?? 0} messages</Text>
              </Button>
            )}
          </List>
        )}
      </If>
    </View>
  );
}
