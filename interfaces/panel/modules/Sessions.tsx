import type { Translator } from "../i18n";
// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab. Another module can hand over a
// `session_key` intent (Overview's usage queue and subagents do) to show that
// row selected and scrolled into view. A rename or delete made in another
// window arrives as `stream.session_updated` and re-reads the list.
import { cleanup, computed, context, effect, keymap, lifecycle, linkedSignal, List, signal, Text, token, View, type InputRef, type JSX, type ListRef, type ViewRef } from "nsh";
import { ListFilter, type FilterFocusRegistration } from "../shell/ListFilter";
import type { Density } from "../shell/prefs";
import type { Intent, PanelSdk, SessionRefresh } from "../shell/sdk";
import {
  EdgeFade, NavigationRow, navigationRowHeight, PANEL_DIVIDER, PanelAction, PanelDialog, PanelEmpty, PanelSheet, PanelInput, PanelSection, PanelStatus, rowActionClass, rowSurface, springNextLayout,
} from "../ui";
import { desktopGlass } from "../ui/Glass";
import { NavigationColumn, navigationHighlight, panelGround } from "../ui/Surface";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import { SessionActivityBadge, type SessionActivity } from "./chat/SessionActivity";
import { TeamDetails } from "./TeamDetails";
import type { TeamConversation } from "./chat/TeamConversation";
import { newIdempotencyKey } from "./chatIdempotency";

import { recoveryStatus, type RecoveryView } from "./chat/Recovery";
export const SidebarFocus = context<{
  open: () => boolean;
  ready: () => boolean;
  interaction: () => number;
} | null>(null);

export type SessionRow = {
  recovery?: RecoveryView | null;
  activity?: SessionActivity | null;
  key: string;
  agent_id?: string | null;
  channel?: string | null;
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

function localDate(date: Date) {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function activity(t: Translator, value?: string) {
  if (!value) return null;
  const time = Date.parse(value);
  if (!Number.isFinite(time)) return null;
  const minutes = Math.floor(Math.max(0, Date.now() - time) / 60_000);
  if (minutes < 1) return t("conversations.panel.just_now");
  if (minutes < 60) return t("conversations.panel.minutes_m_ago", { minutes: String(minutes) });
  if (minutes < 1440) return t("conversations.panel.hours_h_ago", { hours: String(Math.floor(minutes / 60)) });
  return value.slice(0, 10);
}

function statusLabel(t: Translator, row: SessionRow) {
  const chinese = t.locale() === "zh-Hans";
  if (row.recovery) {
    const status = recoveryStatus(row.recovery, false, chinese);
    return row.recovery.actions.includes("continue") ? `${status} · ${chinese ? "可接续" : "Continuation available"}` : status;
  }
  switch (row.last_run?.disposition) {
    case "interrupted": return t("conversations.panel.last_run_interrupted");
    case "unanswered": return t("conversations.panel.unanswered");
    case "log_inconsistent": return t("conversations.panel.run_status_unavailable");
    default: return row.status || (row.state === "active" ? null : row.state);
  }
}

// The name a conversation goes by wherever the panel lists it.
export function title(row: SessionRow) {
  return row.topic || row.label || row.key;
}

type TeamPreview = {
  id: string;
  members_preview?: { id: string; name: string; emoji?: string | null }[];
  last_message?: string | null;
  last_message_at?: number | null;
};

const teamAvatarColors = ["#247dbd", "#1c8c80", "#6654a8", "#ae544d"];

export function Sessions(props: {
  t: Translator;
  sdk: PanelSdk;
  desktop?: boolean;
  density?: () => Density;
  directory?: boolean;
  landing?: Intent | null;
  teamAgent?: () => string | null;
  // An explicit agent filter wins over the caller's own agent choice.
  filterAgentId?: () => string | null;
  selectedTeam?: () => string | null;
  unreadTeam?: (id: string) => boolean;
  createTeam?: () => JSX.Element;
  onTeamName?: (id: string, name: string) => void;
  onTeamRemoved?: (id: string) => void;
  focusRequest?: () => { search: boolean } | null;
  onFocusHandled?: () => void;
  registerFilterFocus?: FilterFocusRegistration;
  workspace?: { selected(): string | null; localRun(): string | null; disabled(): boolean; select(key: string, title: string): void; deleted(key: string): void; openTeam(team: TeamConversation): void };
}) {
  const sessions = signal<SessionRow[] | null>(null);
  const teams = signal<TeamConversation[] | null>(null);
  const teamPreviews = signal(new Map<string, TeamPreview>());
  const showTeams = signal(false);
  const groupsExpanded = signal(true);
  const managing = signal<TeamConversation | null>(null);
  let manageTrigger: ViewRef | undefined;
  const closeManagement = () => {
    managing.set(null);
    requestAnimationFrame(() => manageTrigger?.focus());
  };
  const desktop = props.desktop === true;
  const directory = props.directory === true;
  const grouped = desktop || directory;
  const { t } = props;
  const landing = props.landing;
  const landedFilter = typeof landing?.filter_agent_id === "string" ? landing.filter_agent_id : null;
  const filterAgentId = props.filterAgentId ?? (() => landedFilter);
  const teamError = signal<string | null>(null);
  const query = signal("");
  const needle = computed(() => query().trim().toLowerCase());
  const scopedSessions = computed(() => {
    const rows = sessions();
    const agent = filterAgentId() ?? (!desktop && props.workspace ? props.teamAgent?.() : null);
    return agent ? rows?.filter((row) => !row.agent_id || row.agent_id === agent) : rows;
  });
  function untitledChat(row: SessionRow) {
    if (!desktop || row.topic || row.label) return null;
    if (row.channel != null && row.channel !== "gui:chat") return null;
    const match = /^agent:([^:\s]+):main:s(\d+)$/.exec(row.key);
    if (!match) return null;
    const [, agent, number] = match;
    const name = t("module_navigation.untitled_chat", { number });
    return agent === "main" ? name : `${name} · ${agent}`;
  }
  const displayedSessions = computed(() => {
    const rows = scopedSessions();
    const search = needle();
    return search ? rows?.filter((row) => title(row).toLowerCase().includes(search)
      || untitledChat(row)?.toLowerCase().includes(search)) : rows;
  });
  const displayedTeams = computed(() => {
    const search = needle();
    const filtered = teams()?.filter(team => (!props.workspace || !team.status || team.status === "active") && team.name.toLowerCase().includes(search));
    if (!filtered) return filtered;
    const previews = teamPreviews();
    const lastActivity = (team: TeamConversation) => previews.get(team.id)?.last_message_at ?? team.created_at ?? 0;
    return filtered.sort((a, b) => lastActivity(b) - lastActivity(a));
  });
  let list: ListRef | undefined;
  let search: InputRef | undefined;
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
  // A handed-over session is still highlighted, and the filter never replaces it.
  const handedOver = landing?.session_key;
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
  let deferredActivity: string | null = null;
  let sessionRead: SessionRefresh | null = null;
  let sessionsStale = false;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const sidebar = SidebarFocus();
  const navigation = NavigationColumn();
  const glass = () => navigation && desktopGlass();
  let stillRequested: (() => boolean) | undefined;
  cleanup(() => { if (stillRequested) props.onFocusHandled?.(); });
  const restoreFocus = () => {
    const request = props.focusRequest?.();
    if (!request || !search || !active()) return;
    const selected = props.workspace?.selected();
    if (sidebar && !request.search) {
      // Activating a native text field can block the display loop while macOS starts the input method.
      if (!stillRequested) {
        const interaction = sidebar.interaction();
        stillRequested = () => sidebar.open() && sidebar.interaction() === interaction && props.workspace?.selected() === selected;
      }
      if (!stillRequested()) {
        stillRequested = undefined;
        props.onFocusHandled?.();
        return;
      }
      if (!sidebar.ready()) return;
    }
    const rows = displayedSessions();
    if (!request.search && selected && !rows && !error()) return;
    const pending = request.search ? undefined : stillRequested;
    stillRequested = undefined;
    props.onFocusHandled?.();
    const index = !request.search && selected ? (rows?.findIndex((row) => row.key === selected) ?? -1) : -1;
    requestAnimationFrame(() => {
      if (!active() || (pending && !pending())) return;
      if (index === -1 || !selected || !list) {
        search?.focus();
        return;
      }
      pendingFocus = selected;
      if (rowRefs.has(selected)) focusRow(selected);
      else list.scrollToIndex({ index, animated: false, viewPosition: 0.5 });
    });
  };
  effect(restoreFocus);

  async function load(teamDirectory = showTeams(), refresh = false) {
    if (!active()) return;
    if (loading()) {
      if (!teamDirectory && !sessionRead?.queued) sessionsStale = true;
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
        // The Core scope stays authoritative: the filter is only an extra RPC argument.
        const scoped = filterAgentId();
        const subject = props.sdk.connection().subject;
        const connection = props.sdk.connectionScope();
        const workspace = props.sdk.workspaceGeneration();
        const params = scoped ? { agent_id: scoped } : undefined;
        deferredActivity = null;
        sessionRead = refresh ? props.sdk.refreshSession("sessions.list", params) : null;
        const result = await (sessionRead?.result ?? props.sdk.invoke("sessions.list", params)) as { sessions?: SessionRow[] } | null;
        if (active() && (subject !== props.sdk.connection().subject || connection !== props.sdk.connectionScope() ||
          workspace !== props.sdk.workspaceGeneration())) {
          sessions.set(null);
          sessionsStale = true;
          return;
        }
        if (active() && !sessionsStale && scoped === filterAgentId()) {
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
        sessionRead = null;
        loading.set(false);
        if (sessionsStale) invalidate();
      }
    }
  }

  // Mutations change titles or membership. Settled turns change activity,
  // message counts, and the last-run disposition for rows already shown.
  const invalidate = () => { void load(false, true); };
  const hiddenActivity = () => props.selectedTeam?.() ? null : props.workspace?.selected();
  effect(() => {
    const selected = hiddenActivity();
    if (deferredActivity && deferredActivity !== selected) invalidate();
  });
  const stopUpdates = props.sdk.on("stream.", ({ topic, data }) => {
    if (topic === "stream.ask_user" || topic === "stream.clarification_ended") return invalidate();
    if (topic === "stream.running_set_changed") {
      const selected = hiddenActivity();
      const running = (data as { running?: unknown } | null)?.running;
      if (!loading() && selected && Array.isArray(running) && running.every(key => key === selected) &&
        sessions()?.every(row => row.key === selected || (row.activity?.kind !== "running" && row.activity?.kind !== "queued"))) {
        deferredActivity = selected;
      } else invalidate();
      return;
    }
    if (topic !== "stream.session_updated" && topic !== "stream.session_receipt_changed") return;
    const update = data as { session_key?: unknown; origin_run_id?: unknown } | null;
    const key = update?.session_key;
    if (typeof key !== "string" || !key) return;
    if (key === hiddenActivity() && (topic === "stream.session_receipt_changed" ||
      (update?.origin_run_id && update.origin_run_id === props.workspace?.localRun()))) {
      deferredActivity = key;
    } else if ((props.workspace && topic === "stream.session_updated") || sessions()?.some((row) => row.key === key)) invalidate();
  });
  const stopRecovery = props.sdk.on("sessions.changed", invalidate);
  const stopApprovals = props.sdk.on("approval.", invalidate);
  // Frames are not replayed: after a gap, a rename made meanwhile is only
  // found by reading again.
  const stopGaps = props.sdk.on("connection.", ({ topic }) => {
    if (topic !== "connection.warning" && topic !== "connection.stale") return;
    if (sessions() !== null) void load(false);
    if (grouped || showTeams()) refreshTeams();
  });
  const stopTeamUpdates = props.workspace || directory ? props.sdk.on("team.changed", () => {
    if (grouped || showTeams()) refreshTeams();
  }) : undefined;
  cleanup(() => {
    stopUpdates();
    stopRecovery();
    stopApprovals();
    stopGaps();
    stopTeamUpdates?.();
  });
  const actionDisabled = () => updating() || (props.workspace?.disabled() ?? false);
  function open(row: SessionRow) {
    if (desktop) cancelAction();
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
      if (edit.kind === "delete") {
        // The confirmed row leaves now, its neighbours closing the gap on the glide
        // spring; the reload below only reconciles with the Gateway.
        springNextLayout("glide");
        sessions.set(sessions()?.filter((row) => row.key !== edit.key) ?? null);
        props.workspace?.deleted(edit.key);
        if (target() === edit.key) target.set(null);
      }
      action.set(null);
      await load();
      if (desktop && edit.kind === "delete") {
        requestAnimationFrame(() => {
          if (active()) search?.focus();
        });
      }
    } catch (failure) {
      if (active()) error.set((failure as Error).message);
    } finally {
      if (active()) updating.set(false);
    }
  }

  const today = signal(new Date(Date.now()));
  if (desktop) {
    let rollover: ReturnType<typeof setTimeout>;
    function scheduleMidnight() {
      const next = new Date(Date.now());
      next.setHours(24, 0, 0, 0);
      rollover = setTimeout(() => {
        today.set(new Date(Date.now()));
        scheduleMidnight();
      }, next.getTime() - Date.now());
    }
    scheduleMidnight();
    cleanup(() => clearTimeout(rollover));
  }
  const headings = computed(() => {
    const date = today();
    const current = localDate(date);
    const yesterday = localDate(new Date(date.getFullYear(), date.getMonth(), date.getDate() - 1));
    const result = new Map<string, string>();
    let previous = "";
    for (const row of displayedSessions() ?? []) {
      const time = Date.parse(row.last_active_at ?? "");
      const day = Number.isFinite(time) ? localDate(new Date(time)) : "";
      if (day && day !== previous) result.set(row.key, day === current ? t("module_navigation.today") :
        day === yesterday ? t("module_navigation.yesterday") : day);
      previous = day;
    }
    return result;
  });
  const cancelAction = () => {
    if (!action() || updating()) return;
    action.set(null);
    error.set(null);
  };
  if (desktop) effect(() => {
    const edit = action();
    if (!edit || updating()) return;
    if (!displayedSessions()?.some(row => row.key === edit.key)) {
      cancelAction();
      return;
    }
    return keymap.bind("escape", cancelAction, { when: "always" });
  });

  function historyRow(row: () => SessionRow) {
    const key = row().key;
    const hovered = linkedSignal(() => { lifecycle(); query(); sidebar?.open(); return false; });
    const focused = signal(false);
    const edit = () => action()?.key === key ? action()?.kind : null;
    const armed = () => edit() === "delete";
    const selected = () => isSelected(key) && !props.selectedTeam?.();
    const controls = () => hovered() || focused() || selected() || armed();
    const fallback = computed(() => untitledChat(row()));
    const name = () => fallback() ?? title(row());
    const removeLabel = () => armed() ? t("module_navigation.confirm_delete_title", { title: name() })
      : t("conversations.panel.delete_title", { title: name() });
    let remove: ViewRef | undefined;
    const activateDelete = (clickCount: number) => {
      if (actionDisabled() || loading() || clickCount > 1) return;
      if (armed()) {
        void save();
        return;
      }
      error.set(null);
      action.set({ key, kind: "delete" });
      remove?.focus();
    };
    return <View>
      <If when={headings().get(key)}>{day => <Text class="px-2 pb-1 pt-2 text-xs font-medium text-muted-foreground">{day()}</Text>}</If>
      <View testID={`history-${key}`} class={`relative flex-row items-center ${glass()
        ? navigationHighlight(selected(), hovered() || armed(), actionDisabled() && !armed()) : "rounded-(--radius)"}`} style={{
        minHeight: navigationRowHeight(props.density?.()),
        backgroundColor: !glass() && controls()
          ? token(selected() ? "sidebar-accent" : navigation && panelGround() !== "altitude" ? "muted" : "background")
          : undefined,
      }} onMouseEnter={() => hovered.set(true)} onMouseLeave={() => hovered.set(false)}
        onFocusIn={() => focused.set(true)} onFocusOut={() => {
          focused.set(false);
          if (armed()) cancelAction();
        }}>
        <If when={glass() && selected()}>
          <View accessibilityElementsHidden class="pointer-events-none absolute bottom-1.5 left-0 top-1.5 w-0.5 rounded-full bg-primary" />
        </If>
        <If when={edit() === "rename"} else={
          <View role="button" ref={node => rowRefs.set(key, node)} onLayout={() => focusRow(key)}
            class={rowActionClass("row")}
            disabled={actionDisabled()} focusable captureKeys={rowKeys} onKeyDown={event => {
              if (event.key.toLowerCase() === "enter") {
                if (!event.repeat) open(row());
              } else moveFocus(key, event.key);
            }} onPress={() => open(row())} tooltip={name()}
            accessibilityLabel={t("conversations.panel.open_chat_title", { title: name() })}
            accessibilityState={{ selected: selected() }}>
            <If when={row().activity && !selected()}>
              <SessionActivityBadge session={key} t={t}
                foreground={props.sdk.chatForeground} activity={() => row().activity ?? null} />
            </If>
            <View class="flex-1 min-w-0" style={controls() ? {
              maskImage: "linear-gradient(90deg, black 55%, transparent 69%)",
            } : undefined}>
              <Text class={`truncate text-sm text-sidebar-foreground ${selected() ? "font-semibold" : ""}`}>{name()}</Text>
            </View>
          </View>
        }>
          <PanelInput class="flex-1" value={topic()} onChange={({ value }) => topic.set(value)} autoFocus readonly={updating()}
            accessibilityLabel={t("conversations.panel.conversation_title")} submitBehavior="submit" onSubmit={() => void save()} />
        </If>
        <If when={controls() && edit() !== "rename"}>
          <View class="absolute right-1 flex-row items-center">
            <PanelAction tone="quiet" icon disabled={actionDisabled()} accessibilityLabel={t("conversations.panel.rename_title", { title: name() })}
              onPress={() => { error.set(null); topic.set(fallback() ? "" : title(row())); action.set({ key, kind: "rename" }); }}>
              <WorkbenchIcon name="edit" color="muted-foreground" />
            </PanelAction>
            <View role="button" focusable ref={node => { remove = node; }} disabled={actionDisabled() && !armed()}
              accessibilityState={{ busy: armed() && updating() }}
              class={rowActionClass("icon")}
              accessibilityLabel={removeLabel()} tooltip={removeLabel()} onPress={event => activateDelete(event.clickCount)}
              captureKeys={["enter", "space"]} onKeyDown={event => {
                if (!event.repeat && ["enter", "space"].includes(event.key.toLowerCase())) activateDelete(0);
              }}>
              <WorkbenchIcon name={armed() ? "check" : "trash"} color={armed() ? "destructive" : "muted-foreground"} />
            </View>
          </View>
        </If>
      </View>
    </View>;
  }

  let teamRequest = 0;
  async function refreshTeams() {
    if (!active()) return;
    const request = ++teamRequest;
    const current = () => active() && request === teamRequest;
    teamError.set(null);
    try {
      const result = await props.sdk.invoke("teams.list") as { teams?: TeamConversation[] } | null;
      if (current()) teams.set(result?.teams ?? []);
    } catch (failure) {
      if (current()) teamError.set((failure as Error).message);
    }
  }

  let previewRequest = 0;
  async function loadTeamPreviews(agentId: string | null) {
    const request = ++previewRequest;
    if (!active() || !agentId) return;
    const current = () => active() && request === previewRequest && props.teamAgent?.() === agentId;
    try {
      const result = await props.sdk.invoke("agents.teams", { agent_id: agentId }) as { teams?: TeamPreview[] };
      if (current()) teamPreviews.set(new Map((result?.teams ?? []).map((team) => [team.id, team])));
    } catch {
      if (current()) teamPreviews.set(new Map());
    }
  }

  function openTeam(team: TeamConversation) {
    if (props.workspace) props.workspace.openTeam(team);
    else navigationFailed.set(!props.sdk.navigate("aleph:chat", { team_id: team.id, team_name: team.name }));
  }

  function teamRow(team: () => TeamConversation) {
    const preview = () => teamPreviews().get(team().id);
    const members = () => preview()?.members_preview?.slice(0, 3) ?? [];
    const unread = () => props.unreadTeam?.(team().id) === true;
    const manageLabel = () => t("conversations.panel.manage_name", { name: String(team().name) });
    let button: ViewRef | undefined;
    return <View class="flex-row items-center gap-1">
      <View class="min-w-0 flex-1">
        <NavigationRow label={team().name} disabled={actionDisabled()}
          accessibilityDescription={unread() ? t("conversations.panel.unread_messages") : undefined}
          selected={props.selectedTeam?.() === team().id} onPress={() => openTeam(team())}>
          <If when={members().length > 0} else={
            <View class="size-6 items-center justify-center rounded-full bg-sidebar-accent">
              <Text class="text-xs text-foreground" accessibilityElementsHidden>{team().name.slice(0, 1)}</Text>
            </View>
          }>
            <View class="flex-row items-center pl-1" accessibilityElementsHidden>
              <Each of={members()} key={member => member.id}>{(member, index) =>
                // style-guard-exempt bordered-box: avatar ring that separates overlapping member avatars, not a box
                <View class="-ml-1 size-5 items-center justify-center rounded-full border border-sidebar"
                  style={{ backgroundColor: teamAvatarColors[index()] }}>
                  <Text class="text-xs text-white">{member().emoji || member().name.slice(0, 1)}</Text>
                </View>}
              </Each>
            </View>
          </If>
          <View class="min-w-0 flex-1">
            <Text class="text-sm text-sidebar-foreground" style={{ numberOfLines: 1 }}>{team().name}</Text>
            <If when={preview()?.last_message}>{message =>
              <Text class="text-xs text-muted-foreground" style={{ numberOfLines: 1 }}>{message()}</Text>}
            </If>
          </View>
          <If when={unread()}><View testID={`unread-team-${team().id}`}
            class="size-2 shrink-0 rounded-full bg-primary" accessibilityElementsHidden /></If>
        </NavigationRow>
      </View>
      <If when={props.workspace}>
        <PanelAction tone="quiet" icon class="shrink-0"
          accessibilityLabel={manageLabel()} disabled={actionDisabled()} ref={node => { button = node; }}
          onPress={() => { manageTrigger = button; managing.set(team()); }}>
          <WorkbenchIcon name="more" color="muted-foreground" />
        </PanelAction>
      </If>
    </View>;
  }

  void load();
  if (grouped) refreshTeams();
  if (props.workspace) effect(() => {
    const agentId = teams()?.length ? props.teamAgent?.() ?? null : null;
    teamPreviews.set(new Map());
    void loadTeamPreviews(agentId);
  });

  return (
    <View class={desktop ? "flex-1 min-h-0 gap-2" : "flex-1 min-h-0 gap-2 p-4"}>
      <If when={props.workspace !== undefined && !desktop}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-sm font-medium text-foreground">{t("conversations.panel.sessions")}</Text>
          <PanelAction tone="quiet" disabled={loading()} onPress={() => void load()} accessibilityLabel={t("conversations.panel.refresh_sessions")} label={t("conversations.panel.refresh")} />
        </View>
      </If>
      <If when={!grouped}>
        {props.createTeam?.()}
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={t("conversations.panel.conversations")} disabled={loading() || updating() || !showTeams()} onPress={() => {
            showTeams.set(false);
            error.set(null);
          }} />
          <PanelAction label={t("conversations.panel.team_conversations")} disabled={loading() || updating() || showTeams()} onPress={() => {
            showTeams.set(true);
            action.set(null);
            void load(true);
          }} />
        </View>
      </If>
      <ListFilter
        inputRef={(node) => { search = node; restoreFocus(); }} registerFocus={props.registerFilterFocus}
        value={query} onChange={(value) => { pendingFocus = null; query.set(value); }}
        onFirstRow={() => moveFocus(null, "arrowdown")}
        onSubmit={() => {
          const match = showTeams() ? undefined : displayedSessions()?.[0];
          if (match) open(match);
          else if (directory) {
            const team = displayedTeams()?.[0];
            if (team) openTeam(team);
          }
        }}
        label={t("conversations.panel.search_conversations")} />
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={navigationFailed()}>
        <PanelStatus error message={t("conversations.panel.chat_is_hidden_show_it_in_settings_to_open_this")} />
      </If>
      <If when={!showTeams() && targetMissing()}>
        <PanelStatus message={t("conversations.panel.that_conversation_is_no_longer_in_your_sessions")} />
      </If>
      <If when={!desktop && action()?.kind === "rename"}>
        <PanelSection>
          <PanelInput value={topic()} onChange={({ value }) => topic.set(value)}
            accessibilityLabel={t("conversations.panel.conversation_title")} onSubmit={() => void save()} />
          <View class="flex-row flex-wrap gap-2">
            <PanelAction tone="primary" label={t("conversations.panel.save_conversation_title")} busy={updating()}
              disabled={actionDisabled() || loading() || !topic().trim()} onPress={() => void save()} />
            <PanelAction tone="quiet" label={t("common.cancel")} disabled={updating()} onPress={() => action.set(null)} />
          </View>
        </PanelSection>
      </If>
      <If when={!desktop && action()?.kind === "delete"}>
        <PanelDialog title={t("conversations.panel.delete_conversation")}
          confirm={{ label: t("conversations.panel.delete_conversation"), tone: "danger", disabled: actionDisabled() || loading(), run: save }}
          cancel={{ label: t("common.cancel"), run: () => action.set(null) }}>
          <Text class="text-sm text-foreground">{t("conversations.panel.delete_this_conversation_and_its_history")}</Text>
          <Text class="text-sm text-muted-foreground">{t.locale() === "zh-Hans" ? "独立分叉会保留，指向此会话的动态引用将失效。" : "Independent forks are kept. Live references to this conversation will stop working."}</Text>
          <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        </PanelDialog>
      </If>
      <If when={showTeams()}>
        <If when={displayedTeams()} else={<If when={loading()}><PanelStatus message={t("conversations.panel.loading_teams")} /></If>}>
          {(rows) => <List each={rows()} class="flex-1" keyExtractor={(team) => team.id}
            empty={<PanelEmpty text={needle() ? t("conversations.panel.no_matching_teams") : t("conversations.panel.no_teams_available")} />}>
            {teamRow}
          </List>}
        </If>
      </If>
      <If when={grouped && teamError()}>
        <PanelAction tone="danger" class="self-start" onPress={refreshTeams}
          label={t("conversations.panel.couldnt_load_team_chats_retry")} />
      </If>
      <If when={grouped && (displayedTeams()?.length ?? 0) > 0}>
        <View class={`gap-1 border-b ${PANEL_DIVIDER} pb-2`}>
          <NavigationRow density={props.density?.()} label={t("conversations.panel.team_chat_list")} expanded={groupsExpanded()}
            onPress={() => groupsExpanded.update(value => !value)}>
            <WorkbenchIcon name={groupsExpanded() ? "expand" : "collapse"} color="muted-foreground" />
            <Text class="text-xs text-muted-foreground">{t("conversations.panel.team_chats")} {displayedTeams()?.length}</Text>
          </NavigationRow>
          <If when={groupsExpanded()}>
            <List each={displayedTeams() ?? []} keyExtractor={team => team.id}
              style={{ height: Math.min(5, displayedTeams()?.length ?? 0) * 48 }}>{teamRow}</List>
          </If>
        </View>
      </If>
      <If when={directory && !teamError() && !displayedTeams()?.length}>
        <View class={`gap-1 border-b ${PANEL_DIVIDER} pb-2`}>
          <Text class="text-sm font-medium text-foreground">{t("conversations.panel.team_chats")}</Text>
          <PanelStatus message={displayedTeams() === null
            ? t("conversations.panel.loading_team_chats")
            : needle() ? t("conversations.panel.no_matching_team_chats") : t("conversations.panel.no_team_chats_yet")} />
        </View>
      </If>
      <If when={directory}><Text class="text-sm font-medium text-foreground">{t("conversations.panel.conversations")}</Text></If>
      <If when={!showTeams() ? displayedSessions() : null} else={
        <If when={!showTeams() && loading()}><PanelStatus message={t("conversations.panel.loading_sessions")} /></If>
      }>
        {(rows) => (
          <View class="relative flex-1 min-h-0">
            <List
              footer={desktop ? <View class="h-6" /> : undefined}
              ref={(node) => { list = node; }}
              each={rows()}
              keyExtractor={(row) => row.key}
              initialScrollIndex={targetIndex(rows())}
              empty={<PanelEmpty text={needle() ? t("conversations.panel.no_matching_conversations") : t("conversations.panel.no_sessions_yet")} />}
              class="flex-1"
            >
              {(row) => {
                const key = row().key;
                cleanup(() => { rowRefs.delete(key); });
                if (desktop) return historyRow(row);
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
                    accessibilityLabel={t("conversations.panel.open_chat_title", { title: String(title(row())) })}
                    accessibilityState={{ selected: isSelected(key) }}
                    class={`flex-1 min-w-0 flex-col items-start gap-1 px-2 py-2 ${rowSurface(isSelected(key))}`}
                  >
                    <Text class="text-sm font-medium text-foreground" style={{ numberOfLines: 2 }}>{title(row())}</Text>
                    <View class="flex-row flex-wrap gap-x-2">
                      <Text class="text-xs tabular-nums text-muted-foreground">{t("conversations.panel.messages", { count: row().message_count ?? 0 })}</Text>
                      <If when={activity(t, row().last_active_at)}>{(when) => <Text class="text-xs text-muted-foreground">{when()}</Text>}</If>
                      <If when={statusLabel(t, row())}>{(status) => <Text class="text-xs text-foreground" style={{ numberOfLines: 1 }}>{status()}</Text>}</If>
                    </View>
                  </View>
                  <SessionActivityBadge session={key} t={t}
                    foreground={props.sdk.chatForeground}
                    activity={() => props.workspace?.selected() === key && !props.selectedTeam?.() ? null : row().activity ?? null} />
                  <If when={!directory}>
                    <View class="shrink-0 flex-col">
                      <PanelAction tone="quiet" disabled={actionDisabled()} accessibilityLabel={t("conversations.panel.rename_title", { title: String(title(row())) })}
                        onPress={() => { topic.set(title(row())); action.set({ key, kind: "rename" }); }}>
                        <Text class="text-xs text-muted-foreground">{t("conversations.panel.rename")}</Text>
                      </PanelAction>
                      <PanelAction tone="quiet" disabled={actionDisabled()} accessibilityLabel={t("conversations.panel.delete_title", { title: String(title(row())) })}
                        onPress={() => action.set({ key, kind: "delete" })}>
                        <Text class="text-xs text-muted-foreground">{t("conversations.panel.delete")}</Text>
                      </PanelAction>
                    </View>
                  </If>
                </View>;
              }}
            </List>
            <If when={desktop && panelGround() === "altitude"}><EdgeFade edge="bottom" height={24} color={token("ground-4")} /></If>
          </View>
        )}
      </If>
      <If when={managing()}>{group => <PanelSheet title={t("conversations.panel.manage_team_chat")} height="tall" close={closeManagement}
        footer={<PanelAction class="self-end" onPress={closeManagement} label={t("conversations.panel.close")} />}>
        <TeamDetails sdk={props.sdk} t={props.t} teamId={group().id} inline
          onUnavailable={() => { closeManagement(); props.onTeamRemoved?.(group().id); refreshTeams(); }}
          onName={name => {
            const id = group().id;
            teams.update(rows => rows?.map(row => row.id === id ? { ...row, name } : row) ?? null);
            props.onTeamName?.(id, name);
          }}
          onChanged={() => { closeManagement(); props.onTeamRemoved?.(group().id); refreshTeams(); }} />
      </PanelSheet>}</If>
    </View>
  );
}
