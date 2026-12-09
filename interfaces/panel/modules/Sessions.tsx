// The caller's sessions (`sessions.list`, already scoped by the Gateway). A
// row opens that session in the Chat tab. Another module can hand over a
// `session_key` intent (Overview's usage queue and subagents do) to show that
// row selected and scrolled into view. A rename or delete made in another
// window arrives as `stream.session_updated` and re-reads the list.
import { cleanup, computed, effect, List, Scroll, signal, Text, View, type InputRef, type JSX, type ListRef, type ViewRef } from "nsh";
import { Button, Dialog, Input } from "nsh/base";
import { ListFilter, type FilterFocusRegistration } from "../shell/ListFilter";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_DIALOG_BODY, PANEL_DIALOG_FRAME, PanelAction } from "../shell/panelLook";
import type { Intent, PanelSdk } from "../shell/sdk";
import { WorkbenchIcon } from "../shell/WorkbenchIcon";
import { TeamDetails } from "./TeamDetails";
import type { TeamConversation } from "./chat/TeamConversation";
import { newIdempotencyKey } from "./chatIdempotency";

export type SessionRow = {
  key: string;
  agent_id?: string | null;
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

type TeamPreview = {
  id: string;
  members_preview?: { id: string; name: string; emoji?: string | null }[];
  last_message?: string | null;
  last_message_at?: number | null;
};

const teamAvatarColors = ["#247dbd", "#1c8c80", "#6654a8", "#ae544d"];

export function Sessions(props: {
  sdk: PanelSdk;
  desktop?: boolean;
  directory?: boolean;
  landing?: Intent | null;
  chinese?: () => boolean;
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
  workspace?: { selected(): string | null; disabled(): boolean; select(key: string, title: string): void; deleted(key: string): void; openTeam(team: TeamConversation): void };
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
  const label = (zh: string, en: string) => props.chinese?.() ? zh : en;
  const landing = props.landing;
  const landedFilter = typeof landing?.filter_agent_id === "string" ? landing.filter_agent_id : null;
  const filterAgentId = props.filterAgentId ?? (() => landedFilter);
  const teamError = signal<string | null>(null);
  const query = signal("");
  const needle = computed(() => query().trim().toLowerCase());
  const scopedSessions = computed(() => {
    const rows = sessions();
    const agent = filterAgentId() ?? (props.workspace ? props.teamAgent?.() : null);
    return agent ? rows?.filter((row) => !row.agent_id || row.agent_id === agent) : rows;
  });
  const displayedSessions = computed(() => {
    const rows = scopedSessions();
    const search = needle();
    return search ? rows?.filter((row) => title(row).toLowerCase().includes(search)) : rows;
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
  // Set when another window changed a listed conversation while a read was
  // already in flight: that read may predate the change, so read again after.
  let sessionsStale = false;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const restoreFocus = () => {
    const request = props.focusRequest?.();
    if (!request || !search || !active()) return;
    const selected = props.workspace?.selected();
    const rows = displayedSessions();
    if (!request.search && selected && !rows && !error()) return;
    props.onFocusHandled?.();
    const index = !request.search && selected ? (rows?.findIndex((row) => row.key === selected) ?? -1) : -1;
    requestAnimationFrame(() => {
      if (!active()) return;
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
        // The Core scope stays authoritative: the filter is only an extra RPC argument.
        const scoped = filterAgentId();
        const result = await props.sdk.invoke("sessions.list", scoped ? { agent_id: scoped } : undefined) as { sessions?: SessionRow[] } | null;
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
    if (topic !== "connection.warning" && topic !== "connection.stale") return;
    if (sessions() !== null) void load(false);
    if (grouped || showTeams()) refreshTeams();
  });
  const stopTeamUpdates = props.workspace || directory ? props.sdk.on("team.changed", () => {
    if (grouped || showTeams()) refreshTeams();
  }) : undefined;
  cleanup(() => {
    stopUpdates();
    stopGaps();
    stopTeamUpdates?.();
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
      if (edit.kind === "delete") {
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

  let teamRequest = 0;
  async function loadTeamGroups() {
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

  function refreshTeams() {
    void loadTeamGroups();
    if (props.workspace) void loadTeamPreviews(props.teamAgent?.() ?? null);
  }

  function openTeam(team: TeamConversation) {
    if (props.workspace) props.workspace.openTeam(team);
    else navigationFailed.set(!props.sdk.navigate("aleph:chat", { team_id: team.id, team_name: team.name }));
  }

  function teamRow(team: () => TeamConversation) {
    const preview = () => teamPreviews().get(team().id);
    const members = () => preview()?.members_preview?.slice(0, 3) ?? [];
    const unread = () => props.unreadTeam?.(team().id) === true;
    const manageLabel = () => label(`Manage ${team().name}`, `管理${team().name}`);
    let button: ViewRef | undefined;
    return <View class="flex-row items-center gap-1">
      <View class="min-w-0 flex-1">
        <NavigationRow label={team().name} disabled={actionDisabled()}
          accessibilityDescription={unread() ? label("Unread messages", "有未读消息") : undefined}
          selected={props.selectedTeam?.() === team().id} onPress={() => openTeam(team())}>
          <If when={members().length > 0} else={
            <View class="size-6 items-center justify-center rounded-full bg-sidebar-accent">
              <Text class="text-xs text-foreground" accessibilityElementsHidden>{team().name.slice(0, 1)}</Text>
            </View>
          }>
            <View class="flex-row items-center pl-1" accessibilityElementsHidden>
              <Each of={members()} key={member => member.id}>{(member, index) =>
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
        <Button class="size-7 shrink-0 items-center justify-center rounded-md hover:bg-muted focus-visible:bg-muted"
          accessibilityLabel={manageLabel()} disabled={actionDisabled()} ref={node => { button = node; }}
          onPress={() => { manageTrigger = button; managing.set(team()); }}>
          <WorkbenchIcon name="more" color="muted-foreground" />
        </Button>
      </If>
    </View>;
  }

  void load();
  if (grouped) void loadTeamGroups();
  if (props.workspace) effect(() => {
    const agentId = props.teamAgent?.() ?? null;
    teamPreviews.set(new Map());
    void loadTeamPreviews(agentId);
  });

  return (
    <View class={desktop ? "flex-1 min-h-0 gap-2" : "flex-1 min-h-0 gap-2 p-4"}>
      <If when={props.workspace !== undefined && !desktop}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="font-medium text-foreground">Sessions</Text>
          <Button disabled={loading()} onPress={() => void load()} accessibilityLabel="Refresh sessions"><Text>Refresh</Text></Button>
        </View>
      </If>
      <If when={!grouped}>
        {props.createTeam?.()}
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
        class={desktop ? "rounded-lg bg-muted px-2 py-1.5 text-sm text-foreground" : undefined}
        label={label("搜索对话", "Search conversations")} />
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
            {teamRow}
          </List>}
        </If>
      </If>
      <If when={grouped && teamError()}>
        <Button onPress={refreshTeams}><Text class="text-xs text-destructive">{label("群聊加载失败，重试", "Couldn't load team chats. Retry")}</Text></Button>
      </If>
      <If when={grouped && (displayedTeams()?.length ?? 0) > 0}>
        <View class="gap-1 border-b border-sidebar-border pb-2">
          <NavigationRow label={label("群聊列表", "Team chat list")} expanded={groupsExpanded()}
            onPress={() => groupsExpanded.update(value => !value)}>
            <WorkbenchIcon name={groupsExpanded() ? "expand" : "collapse"} color="muted-foreground" />
            <Text class="text-xs text-muted-foreground">{label("群聊", "Team chats")} {displayedTeams()?.length}</Text>
          </NavigationRow>
          <If when={groupsExpanded()}>
            <List each={displayedTeams() ?? []} keyExtractor={team => team.id}
              style={{ height: Math.min(5, displayedTeams()?.length ?? 0) * 48 }}>{teamRow}</List>
          </If>
        </View>
      </If>
      <If when={directory && !teamError() && !displayedTeams()?.length}>
        <View class="gap-1 border-b border-sidebar-border pb-2">
          <Text class="text-sm font-medium text-foreground">{label("群聊", "Team chats")}</Text>
          <Text class="text-sm text-muted-foreground">{displayedTeams() === null || displayedTeams() === undefined
            ? label("正在加载群聊…", "Loading team chats…")
            : needle() ? label("没有匹配的群聊", "No matching team chats") : label("暂无群聊", "No team chats yet")}</Text>
        </View>
      </If>
      <If when={directory}><Text class="text-sm font-medium text-foreground">{label("普通会话", "Conversations")}</Text></If>
      <If when={!showTeams() ? displayedSessions() : null} else={<If when={!showTeams() && loading()}><Text class="text-muted-foreground">{label("正在加载会话…", "Loading sessions…")}</Text></If>}>
        {(rows) => (
          <List
            ref={(node) => { list = node; }}
            each={rows()}
            keyExtractor={(row) => row.key}
            initialScrollIndex={targetIndex(rows())}
            empty={<Text class="text-muted-foreground">{needle() ? label("没有匹配的会话", "No matching conversations") : label("暂无会话", "No sessions yet")}</Text>}
            class="flex-1"
          >
            {(row) => {
              const key = row().key;
              cleanup(() => { rowRefs.delete(key); });
              return <View class={desktop ? "flex-row items-center gap-1" : "flex-row items-center gap-1 border-b border-border"}>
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
                <If when={!directory}><View class="shrink-0 flex-col">
                  <Button class="rounded px-1 focus-visible:bg-muted" disabled={actionDisabled()} accessibilityLabel={`Rename ${title(row())}`}
                    onPress={() => { topic.set(title(row())); action.set({ key, kind: "rename" }); }}><Text class="text-xs text-muted-foreground">{desktop ? "✎" : "Rename"}</Text></Button>
                  <Button class="rounded px-1 focus-visible:bg-muted" disabled={actionDisabled()} accessibilityLabel={`Delete ${title(row())}`}
                    onPress={() => action.set({ key, kind: "delete" })}><Text class="text-xs text-muted-foreground">{desktop ? "×" : "Delete"}</Text></Button>
                </View></If>
              </View>;
            }}
          </List>
        )}
      </If>
      <If when={managing()}>{group => <Dialog open animation="none" class={PANEL_DIALOG_FRAME}
        backdropClass="bg-black/40" accessibilityLabel={label("Manage team chat", "管理群聊")}
        onOpenChange={({ open }) => { if (!open) closeManagement(); }}>
        <View class={`${PANEL_DIALOG_BODY} h-[70%]`}>
          <Scroll class="min-h-0 flex-1">
            <TeamDetails sdk={props.sdk} chinese={() => props.chinese?.() ?? false} teamId={group().id} inline
              onUnavailable={() => { closeManagement(); props.onTeamRemoved?.(group().id); refreshTeams(); }}
              onName={name => {
                const id = group().id;
                teams.update(rows => rows?.map(row => row.id === id ? { ...row, name } : row) ?? null);
                props.onTeamName?.(id, name);
              }}
              onChanged={() => { closeManagement(); props.onTeamRemoved?.(group().id); refreshTeams(); }} />
          </Scroll>
          <PanelAction onPress={closeManagement}><Text>{label("Close", "关闭")}</Text></PanelAction>
        </View>
      </Dialog>}</If>
    </View>
  );
}
