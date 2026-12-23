import { type Translator, type MessageRef, messageSignal } from "../i18n";
// Session wakeups: the Panel's view of the Core-owned loop capability.
//
// The Gateway owns authorization, validation and every derived state; the
// Panel renders the projection Core returns and asks Core to act. The Panel
// never decides whether an action is allowed: it reads `allowed_actions` from
// the row and disables what the server did not permit.
import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelEmpty, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { SessionWakeupEditor } from "./SessionWakeupEditor";
import { watchScheduledChanges } from "./watchScheduledChanges";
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

function loadMessage(error: unknown, fallback: MessageRef): MessageRef {
  if (error instanceof RpcError && error.code === -32000) return { key: "wakeups.panel.session_wakeups_require_permission_for_this_session", args: undefined };
  if (error instanceof RpcError && error.code === -32601) return { key: "wakeups.panel.session_wakeups_are_unavailable_on_this_gateway", args: undefined };
  return fallback;
}

export function SessionWakeups(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk, t } = props;
  const rows = signal<WakeupRow[] | null>(null);
  const sessions = signal<WakeupSession[] | null>(null);
  const openSession = signal<string | null>(null);
  const detailOpen = signal(false);
  const editor = signal<{ row: WakeupRow | null } | null>(null);
  const loading = signal(false);
  const loadingSessions = signal(false);
  const saving = signal(false);
  const notice = messageSignal(t);
  const error = messageSignal(t);
  let version = 0;
  let mounted = true;
  cleanup(() => {
    mounted = false;
    version += 1;
  });
  const flushChanges = watchScheduledChanges(sdk, "loop.wakeup.changed",
    () => loading() || saving() || !!editor(), () => void load());

  const sessionLabels = computed(() => wakeupSessionLabels(sessions() ?? []));

  function sessionTitle(sessionId: string): string {
    return sessionLabels().get(sessionId) ?? (sessionId || t("wakeups.panel.unknown_session"));
  }

  function openRow(): WakeupRow | null {
    const session = openSession();
    if (!session) return null;
    return rows()?.find((row) => sessionIdOf(row) === session) ?? null;
  }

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
    error.set("");
    try {
      const inventory = await readRows();
      if (!current()) return;
      rows.set(inventory);
      const session = openSession();
      if (session && !inventory.some((row) => sessionIdOf(row) === session)) openSession.set(null);
    } catch (failure) {
      if (!current()) return;
      rows.set(null);
      openSession.set(null);
      error.set(loadMessage(failure, { key: "wakeups.panel.could_not_load_session_wakeups", args: undefined }));
    } finally {
      if (current()) loading.set(false);
      flushChanges();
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
      error.set({ key: "wakeups.panel.this_wakeup_does_not_name_a_session", args: undefined });
      return;
    }
    const request = ++version;
    const current = () => request === version && mounted && sdk.active();
    saving.set(true);
    error.set("");
    notice.set("");
    let acknowledged = false;
    try {
      const result = await sdk.invoke("loop.wakeup.manage", { action, session, idempotency_key: newIdempotencyKey() }) as ManageReply | null;
      if (!current()) return;
      if (result?.success !== true) {
        error.set(result?.message || { key: "wakeups.panel.the_request_was_refused", args: undefined });
        return;
      }
      acknowledged = true;
      notice.set(action === "pause" ? { key: "wakeups.panel.session_wakeup_paused", args: undefined }
        : action === "resume" ? { key: "wakeups.panel.session_wakeup_resumed", args: undefined } : { key: "wakeups.panel.session_wakeup_stopped", args: undefined });
      const inventory = await readRows();
      if (!current()) return;
      rows.set(inventory);
      if (!inventory.some((entry) => sessionIdOf(entry) === session)) openSession.set(null);
    } catch (failure) {
      if (!current()) return;
      if (acknowledged || (failure instanceof RpcError && failure.code === -32000)) {
        rows.set(null);
        openSession.set(null);
      }
      error.set(loadMessage(failure, acknowledged ? { key: "wakeups.panel.could_not_read_back_the_wakeup_refresh_session_wakeups", args: undefined }
        : { key: "wakeups.panel.the_operation_could_not_be_confirmed_refresh_the_list_before", args: undefined }));
    } finally {
      if (current()) saving.set(false);
      flushChanges();
    }
  }

  function openSessionChat(row: WakeupRow) {
    const session = sessionIdOf(row);
    if (!session) {
      error.set({ key: "wakeups.panel.this_wakeup_does_not_name_a_session", args: undefined });
      return;
    }
    if (!sdk.navigate("aleph:chat", { session_key: session })) {
      error.set({ key: "wakeups.panel.chat_is_hidden_show_it_in_settings_to_open_this", args: undefined });
    }
  }

  void load();
  void loadSessions();

  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen() && (!!openSession() || !!editor())} t={props.t}
      editing={!!editor()} onBack={() => detailOpen.set(false)}
      feedback={<If when={loading() || error() || notice()}><View class="gap-1 px-4 py-2">
        <If when={loading()}><PanelStatus message={t("wakeups.panel.checking_session_wakeups")} /></If>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        <If when={notice()}>{(message) => <Text accessibilityLiveRegion="polite" class="text-sm text-foreground">{message()}</Text>}</If>
      </View></If>}
      list={<View class="gap-2 p-3">
        <Text class="text-sm font-semibold text-foreground">{t("wakeups.panel.session_wakeups")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction onPress={() => void load()} disabled={loading() || saving() || !!editor()} label={t("wakeups.panel.refresh_session_wakeups")} />
          <If when={rows() != null}>
            <PanelAction tone="primary" onPress={() => void openNewWakeup()} label={t("wakeups.panel.new_session_wakeup")}
              disabled={loading() || loadingSessions() || saving() || !!editor()} />
          </If>
        </View>
        <If when={rows()?.length === 0}><PanelEmpty text={t("wakeups.panel.no_session_wakeups")} /></If>
        <Each of={rows() ?? []} key={(row) => `${sessionIdOf(row)}:${instanceIdOf(row) ?? ""}`}>
          {(row) => <NavigationRow label={t("wakeups.panel.open_session_wakeup_name", { name: String(sessionTitle(sessionIdOf(row()))) })}
            selected={openSession() === sessionIdOf(row())} disabled={saving() || !!editor()} onPress={() => {
              openSession.set(sessionIdOf(row()));
              detailOpen.set(true);
            }}>
            <Text class="min-w-0 flex-1 text-sm">{sessionTitle(sessionIdOf(row()))} · {row().status ?? t("wakeups.panel.unknown")}</Text>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<If when={editor()} else={<Scroll class="min-h-0 flex-1" scrollbar>
        <If when={openRow()} else={<PanelEmpty text={t("wakeups.panel.select_a_session_wakeup")} />}>
          {(row) => <View class="gap-2 p-4">
            <Text class="text-sm font-semibold text-foreground">{t("wakeups.panel.session_wakeup")} · {sessionTitle(sessionIdOf(row()))}</Text>
            <Text class="text-foreground">{t("wakeups.panel.target_session")} · {sessionIdOf(row()) || t("wakeups.panel.unknown")}</Text>
            <Text class="text-foreground">{t("wakeups.panel.status")} · {row().status ?? t("wakeups.panel.unknown")}</Text>
            <Text class="text-foreground">{t("wakeups.panel.trigger")} · {triggerLabel(t, row().trigger)}</Text>
            <If when={row().observed_status}>{(status) =>
              <Text class="text-muted-foreground">{t("wakeups.panel.observed_status")} · {status()}</Text>
            }</If>
            <Text class="text-foreground">{t("wakeups.panel.cadence")} · {cadenceLabel(t, row().cadence)}</Text>
            <If when={row().next_wake_ms != null}>
              <Text class="text-foreground">{t("wakeups.panel.next_wake")} · {stampLabel(t, row().next_wake_ms, "in")}</Text>
            </If>
            <If when={row().deadline_ms != null}>
              <Text class="text-foreground">{t("wakeups.panel.deadline")} · {stampLabel(t, row().deadline_ms, "in")}</Text>
            </If>
            <If when={row().last_wake_ms != null}>
              <Text class="text-foreground">{t("wakeups.panel.last_wake")} · {stampLabel(t, row().last_wake_ms, "ago")}</Text>
            </If>
            <If when={waitingFor(t, row())}>{(value) =>
              <Text class="text-foreground">{t("wakeups.panel.waiting_for")} · {value()}</Text>}</If>
            <If when={row().iterations_used != null}>
              <Text class="text-foreground">{t("wakeups.panel.iterations")} · {row().iterations_used}{row().max_iterations != null ? ` / ${row().max_iterations}` : ""}</Text>
            </If>
            <If when={row().token_budget != null}>
              <Text class="text-foreground">{t("wakeups.panel.token_budget")} · {row().token_budget}</Text>
            </If>
            <If when={row().stop_reason}>{(value) =>
              <Text class="text-foreground">{t("wakeups.panel.stop_reason")} · {value()}</Text>}</If>
            <If when={cleanupPending(row())}>
              <PanelStatus error message={t("wakeups.panel.cleanup_pending_this_wakeup_is_being_removed")} />
            </If>
            <Text class="text-muted-foreground">{row().prompt ?? ""}</Text>
            <View class="flex-row flex-wrap gap-2">
              <PanelAction onPress={() => editor.set({ row: row() })} label={t("wakeups.panel.edit_session_wakeup")}
                disabled={!(allowedAction(row(), "update") || allowedAction(row(), "edit")) || cleanupPending(row()) || loading() || saving()} />
              <PanelAction onPress={() => void changeWakeup(row(), "pause")} label={t("wakeups.panel.pause_session_wakeup")}
                disabled={!allowedAction(row(), "pause") || cleanupPending(row()) || loading() || saving()} />
              <PanelAction onPress={() => void changeWakeup(row(), "resume")} label={t("wakeups.panel.resume_session_wakeup")}
                disabled={!allowedAction(row(), "resume") || cleanupPending(row()) || loading() || saving()} />
              <PanelAction tone="danger" onPress={() => void changeWakeup(row(), "stop")} label={t("wakeups.panel.stop_session_wakeup")}
                disabled={!allowedAction(row(), "stop") || cleanupPending(row()) || loading() || saving()} />
              <PanelAction tone="quiet" onPress={() => openSessionChat(row())} disabled={loading() || saving()} label={t("wakeups.panel.open_session")} />
            </View>
          </View>}
        </If>
      </Scroll>}>
        {(view) => <SessionWakeupEditor t={t} sdk={sdk} row={view().row} sessions={sessions() ?? []} readRows={readRows}
          onCancel={(reload) => {
            editor.set(null);
            if (reload) void load();
            else flushChanges();
          }} onRefused={(acknowledged) => {
            if (acknowledged) notice.set({ key: "wakeups.panel.session_wakeup_save_accepted_by_the_gateway", args: undefined });
            rows.set(null);
            openSession.set(null);
            error.set({ key: "wakeups.panel.session_wakeups_require_permission_for_this_session", args: undefined });
            editor.set(null);
          }} onSave={(inventory) => {
            rows.set(inventory);
            openSession.set(null);
            notice.set(view().row ? { key: "wakeups.panel.session_wakeup_updated", args: undefined } : { key: "wakeups.panel.session_wakeup_created", args: undefined });
            error.set("");
            editor.set(null);
            flushChanges();
          }} />}
      </If>} />
  );
}
