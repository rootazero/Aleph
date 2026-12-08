// Session wakeups: the Panel's view of the Core-owned loop capability.
//
// The Gateway owns authorization, validation and every derived state; the
// Panel renders the projection Core returns and asks Core to act. The Panel
// never decides whether an action is allowed: it reads `allowed_actions` from
// the row and disables what the server did not permit.
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_CONTROL } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { SessionWakeupEditor } from "./SessionWakeupEditor";
import { newIdempotencyKey } from "./chatIdempotency";
import {
  allowedAction,
  cadenceLabel,
  cleanupPending,
  instanceIdOf,
  type ManageReply,
  sessionIdOf,
  stampLabel,
  triggerLabel,
  wakeupSessionLabels,
  type WakeupRow,
  type WakeupSession,
  waitingFor,
} from "./sessionWakeupFields";

function loadMessage(error: unknown, fallback: string): string {
  if (error instanceof RpcError && error.code === -32000) return "Session wakeups require permission for this session.";
  if (error instanceof RpcError && error.code === -32601) return "Session wakeups are unavailable on this Gateway.";
  return fallback;
}

export function SessionWakeups(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const rows = signal<WakeupRow[] | null>(null);
  const sessions = signal<WakeupSession[] | null>(null);
  const openSession = signal<string | null>(null);
  const detailOpen = signal(false);
  const editor = signal<{ row: WakeupRow | null } | null>(null);
  const loading = signal(false);
  const loadingSessions = signal(false);
  const saving = signal(false);
  const notice = signal<string | null>(null);
  const error = signal<string | null>(null);
  let version = 0;
  let pendingRefresh = false;
  let mounted = true;

  const sessionLabels = computed(() => wakeupSessionLabels(sessions() ?? []));

  function sessionTitle(sessionId: string): string {
    return sessionLabels().get(sessionId) ?? (sessionId || "unknown session");
  }

  function openRow(): WakeupRow | null {
    const session = openSession();
    if (!session) return null;
    return rows()?.find((row) => sessionIdOf(row) === session) ?? null;
  }

  function refreshChanged() {
    if (!pendingRefresh || !mounted || !sdk.active() || loading() || saving() || editor()) return;
    pendingRefresh = false;
    void load();
  }

  const stopChanges = sdk.on("loop.wakeup.changed", () => {
    if (!mounted || !sdk.active()) return;
    // The notification only invalidates: the scoped projection is re-read.
    pendingRefresh = true;
    refreshChanged();
  });
  let lastConnection: string | null = sdk.connection().state;
  const unsubscribe = sdk.subscribe((state) => {
    const previous = lastConnection;
    lastConnection = state.state;
    if (state.state !== "connected" || previous === "connected") return;
    // A reconnect re-reads the snapshot: the previous one may be stale.
    void load();
  });
  cleanup(() => {
    mounted = false;
    version += 1;
    stopChanges();
    unsubscribe();
  });

  async function readRows(): Promise<WakeupRow[]> {
    const projection = await sdk.invoke("loop.list", {}) as { rows?: WakeupRow[] } | null;
    if (Array.isArray(projection?.rows)) return projection.rows;
    // A Gateway that has not published the typed projection yet still exposes
    // the rows through the manage action.
    const managed = await sdk.invoke("loop.wakeup.manage", { action: "list", idempotency_key: newIdempotencyKey() }) as ManageReply | null;
    if (managed?.type === "rows" && Array.isArray(managed.rows)) return managed.rows;
    throw new Error("Missing session wakeup inventory");
  }

  async function readSessions(): Promise<WakeupSession[]> {
    const result = await sdk.invoke("sessions.list", { owned_only: true }) as { sessions?: WakeupSession[] } | null;
    return Array.isArray(result?.sessions) ? result.sessions : [];
  }

  async function load() {
    if (saving() || editor()) return;
    const request = ++version;
    const current = () => request === version && mounted && sdk.active();
    loading.set(true);
    error.set(null);
    try {
      const inventory = await readRows();
      if (!current()) return;
      rows.set(inventory);
      const session = openSession();
      if (session && !inventory.some((row) => sessionIdOf(row) === session)) openSession.set(null);
    } catch (failure) {
      if (!current()) return;
      rows.set(null);
      error.set(loadMessage(failure, "Could not load session wakeups."));
    } finally {
      if (current()) loading.set(false);
      else if (mounted && sdk.active()) pendingRefresh = true;
      refreshChanged();
    }
  }

  async function loadSessions() {
    loadingSessions.set(true);
    try {
      const inventory = await readSessions();
      if (!mounted || !sdk.active()) return;
      sessions.set(inventory);
    } catch {
      if (!mounted || !sdk.active()) return;
      sessions.set([]);
    } finally {
      if (mounted) loadingSessions.set(false);
    }
  }

  async function openNewWakeup() {
    if (loadingSessions()) return;
    await loadSessions();
    if (mounted && sdk.active()) {
      detailOpen.set(true);
      editor.set({ row: null });
    }
  }

  async function changeWakeup(row: WakeupRow, action: "pause" | "resume" | "stop") {
    if (saving() || loading() || !sdk.active()) return;
    const session = sessionIdOf(row);
    if (!session) {
      error.set("This wakeup does not name a session.");
      return;
    }
    const request = ++version;
    const current = () => request === version && mounted && sdk.active();
    saving.set(true);
    error.set(null);
    notice.set(null);
    try {
      const result = await sdk.invoke("loop.wakeup.manage", { action, session, idempotency_key: newIdempotencyKey() }) as ManageReply | null;
      if (!current()) return;
      if (result?.success !== true) {
        error.set(result?.message || "The request was refused.");
        return;
      }
      const inventory = await readRows();
      if (!current()) return;
      rows.set(inventory);
      if (!inventory.some((entry) => sessionIdOf(entry) === session)) openSession.set(null);
      notice.set(action === "pause" ? "Session wakeup paused."
        : action === "resume" ? "Session wakeup resumed." : "Session wakeup stopped.");
    } catch (failure) {
      if (!current()) return;
      error.set(loadMessage(failure, "The operation could not be confirmed. Refresh the list before trying again."));
    } finally {
      if (current()) saving.set(false);
      refreshChanged();
    }
  }

  function openSessionChat(row: WakeupRow) {
    const session = sessionIdOf(row);
    if (!session) {
      error.set("This wakeup does not name a session.");
      return;
    }
    if (!sdk.navigate("aleph:chat", { session_key: session })) {
      error.set("Chat is hidden. Show it in Settings to open this session.");
    }
  }

  void load();
  void loadSessions();

  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen() && (!!openSession() || !!editor())} chinese={props.chinese?.()}
      editing={!!editor()} onBack={() => detailOpen.set(false)}
      feedback={<If when={loading() || error() || notice()}><View class="gap-1 px-4 py-2">
        <If when={loading()}><Text class="text-muted-foreground">Checking session wakeups…</Text></If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <If when={notice()}><Text class="text-foreground">{notice()}</Text></If>
      </View></If>}
      list={<View class="gap-2 p-3">
        <Text class="font-semibold text-foreground">Session wakeups</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} onPress={() => void load()} disabled={loading() || saving() || !!editor()}>
            <Text>Refresh session wakeups</Text>
          </Button>
          <If when={rows() != null}>
            <Button class={PANEL_CONTROL} onPress={() => void openNewWakeup()} disabled={loading() || loadingSessions() || saving() || !!editor()}>
              <Text>New session wakeup</Text>
            </Button>
          </If>
        </View>
        <If when={rows()?.length === 0}><Text class="text-muted-foreground">No session wakeups.</Text></If>
        <Each of={rows() ?? []} key={(row) => `${sessionIdOf(row)}:${instanceIdOf(row) ?? ""}`}>
          {(row) => <NavigationRow label={`Open session wakeup ${sessionTitle(sessionIdOf(row()))}`}
            selected={openSession() === sessionIdOf(row())} disabled={saving() || !!editor()} onPress={() => {
              openSession.set(sessionIdOf(row()));
              detailOpen.set(true);
            }}>
            <Text class="min-w-0 flex-1 text-sm">{sessionTitle(sessionIdOf(row()))} · {row().status ?? "unknown"}</Text>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<If when={editor()} else={<Scroll class="min-h-0 flex-1" scrollbar>
        <If when={openRow()} else={<Text class="p-4 text-muted-foreground">Select a session wakeup.</Text>}>
          {(row) => <View class="gap-2 p-4">
            <Text class="font-semibold text-foreground">Session wakeup · {sessionTitle(sessionIdOf(row()))}</Text>
            <Text class="text-foreground">Target session · {sessionIdOf(row()) || "unknown"}</Text>
            <Text class="text-foreground">Status · {row().status ?? "unknown"}</Text>
            <Text class="text-foreground">Trigger · {triggerLabel(row().trigger)}</Text>
            <If when={row().observed_status}>{(status) =>
              <Text class="text-muted-foreground">Observed status · {status()}</Text>
            }</If>
            <Text class="text-foreground">Cadence · {cadenceLabel(row().cadence)}</Text>
            <If when={row().next_wake_ms != null}>
              <Text class="text-foreground">Next wake · {stampLabel(row().next_wake_ms, "in")}</Text>
            </If>
            <If when={row().deadline_ms != null}>
              <Text class="text-foreground">Deadline · {stampLabel(row().deadline_ms, "in")}</Text>
            </If>
            <If when={row().last_wake_ms != null}>
              <Text class="text-foreground">Last wake · {stampLabel(row().last_wake_ms, "ago")}</Text>
            </If>
            <If when={waitingFor(row())}>{(value) =>
              <Text class="text-foreground">Waiting for · {value()}</Text>}</If>
            <If when={row().iterations_used != null}>
              <Text class="text-foreground">Iterations · {row().iterations_used}{row().max_iterations != null ? ` / ${row().max_iterations}` : ""}</Text>
            </If>
            <If when={row().token_budget != null}>
              <Text class="text-foreground">Token budget · {row().token_budget}</Text>
            </If>
            <If when={row().stop_reason}>{(value) =>
              <Text class="text-foreground">Stop reason · {value()}</Text>}</If>
            <If when={cleanupPending(row())}>
              <Text class="text-destructive">Cleanup pending · this wakeup is being removed.</Text>
            </If>
            <Text class="text-muted-foreground">{row().prompt ?? ""}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => editor.set({ row: row() })}
                disabled={!(allowedAction(row(), "update") || allowedAction(row(), "edit")) || cleanupPending(row()) || loading() || saving()}>
                <Text>Edit session wakeup</Text>
              </Button>
              <Button onPress={() => void changeWakeup(row(), "pause")}
                disabled={!allowedAction(row(), "pause") || cleanupPending(row()) || loading() || saving()}>
                <Text>Pause session wakeup</Text>
              </Button>
              <Button onPress={() => void changeWakeup(row(), "resume")}
                disabled={!allowedAction(row(), "resume") || cleanupPending(row()) || loading() || saving()}>
                <Text>Resume session wakeup</Text>
              </Button>
              <Button onPress={() => void changeWakeup(row(), "stop")}
                disabled={!allowedAction(row(), "stop") || cleanupPending(row()) || loading() || saving()}>
                <Text>Stop session wakeup</Text>
              </Button>
              <Button onPress={() => openSessionChat(row())} disabled={loading() || saving()}>
                <Text>Open session</Text>
              </Button>
            </View>
          </View>}
        </If>
      </Scroll>}>
        {(view) => <SessionWakeupEditor sdk={sdk} row={view().row} sessions={sessions() ?? []} readRows={readRows}
          onCancel={(reload) => {
            editor.set(null);
            if (reload) void load();
            else refreshChanged();
          }} onRefused={() => {
            pendingRefresh = false;
            rows.set(null);
            openSession.set(null);
            error.set("Session wakeups require permission for this session.");
            editor.set(null);
          }} onSave={(inventory) => {
            rows.set(inventory);
            openSession.set(null);
            notice.set(view().row ? "Session wakeup updated." : "Session wakeup created.");
            error.set(null);
            editor.set(null);
            refreshChanged();
          }} />}
      </If>} />
  );
}
