import { cleanup, computed, effect, keymap, List, signal, Text, View, type InputRef, type ListRef, type ViewRef } from "nsh";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { Teams } from "../Teams";
import { mostSalientTask, taskStatusLabel, type TeamTask } from "../teamTasks";
import { claimBandWorkspace, PanelAction, PanelEmpty, PanelFloat, PanelInput, PanelStatus, PanelTabs, touchLayout } from "../../ui";
import { WorkspacePane, WorkspaceToggle } from "../../shell/WorkspacePane";
import { dispatchAppearanceCommand, isAppearanceCommand } from "./appearanceCommand";
import { TeamDeliverables } from "./TeamDeliverables";

export type TeamConversation = { id: string; name: string; description?: string; status?: string; created_at?: number };
type Message = {
  content: string;
  from_agent: string;
  kind: "user" | "agent" | "system";
  author_display_name: string | null;
};

function TeamMentions(props: {
  sdk: PanelSdk;
  team: () => TeamConversation;
  query: () => string;
  focused: () => boolean;
  dismiss(): void;
  select(id: string): void;
}) {
  const members = signal<string[] | null>(null);
  const names = signal(new Map<string, string>());
  const failed = signal(false);
  const selected = signal(0);
  let list: ListRef | undefined;
  let request = 0;
  async function load(id: string) {
    const current = ++request;
    members.set(null);
    names.set(new Map());
    failed.set(false);
    try {
      const result = await props.sdk.invoke("teams.get", { team_id: id, include_tasks: false }) as {
        team?: { id: string };
        members?: { agent_id: string }[];
      };
      if (result.team?.id !== id || !Array.isArray(result.members)) throw new Error("Invalid team details");
      if (current !== request || !props.sdk.active()) return;
      const ids = new Set(result.members.map((member) => member.agent_id)
        .filter((agent) => typeof agent === "string" && /^[\w-]+$/.test(agent) && agent !== "all"));
      members.set(ids.size ? ["all", ...ids] : []);
      if (!ids.size) return;
      try {
        const directory = await props.sdk.invoke("agents.list") as { agents?: { id: string; name: string }[] };
        if (current !== request || !props.sdk.active() || !Array.isArray(directory.agents)) return;
        names.set(new Map(directory.agents.filter((agent) => ids.has(agent.id) && typeof agent.name === "string")
          .map((agent) => [agent.id, agent.name])));
      } catch {
        // The roster still provides usable IDs when names are unavailable.
      }
    } catch {
      if (current === request && props.sdk.active()) failed.set(true);
    }
  }
  effect(() => void load(props.team().id));
  const unsubscribe = props.sdk.on("team.changed", ({ data }) => {
    const id = props.team().id;
    const changed = (data as { team_id?: string } | null)?.team_id;
    if (!changed || changed === id) void load(id);
  });
  cleanup(() => { request++; unsubscribe(); });
  const matches = computed(() => {
    const query = props.query().toLowerCase();
    const displayNames = names();
    return (members() ?? []).filter((id) => id.toLowerCase().includes(query)
      || displayNames.get(id)?.toLowerCase().includes(query));
  });
  const activeMember = computed(() => matches()[Math.min(selected(), matches().length - 1)]);
  effect(() => {
    props.query();
    selected.set(0);
  });
  effect(() => {
    if (!props.focused()) return;
    const cancel = keymap.bind("escape", props.dismiss, { when: "always" });
    if (!matches().length) return cancel;
    const move = (delta: number) => {
      const count = matches().length;
      if (!count) return;
      const index = (Math.min(selected(), count - 1) + delta + count) % count;
      selected.set(index);
      list?.scrollToIndex({ index, animated: false });
    };
    const previous = keymap.bind("up", () => move(-1), { when: "always", repeat: true });
    const next = keymap.bind("down", () => move(1), { when: "always", repeat: true });
    const accept = keymap.bind("enter", () => {
      const member = activeMember();
      if (member) props.select(member);
    }, { when: "always" });
    return () => { cancel(); previous(); next(); accept(); };
  });
  return <PanelFloat inset class="max-h-40 gap-1 p-2">
    <If when={failed()}>
      <PanelAction onPress={() => void load(props.team().id)} label="Couldn’t load team members. Retry" />
    </If>
    <If when={members()} else={<If when={!failed()}><PanelStatus message="Loading team members…" /></If>}>
      <List each={matches()} keyExtractor={(id) => id} ref={(ref) => { list = ref; }}
        style={{ height: Math.max(1, Math.min(4, matches().length)) * 30 }}
        empty={<Text class="text-sm text-muted-foreground">No matching team members</Text>}>
        {(member) => {
          const name = () => names().get(member());
          const display = () => name() ? `${name()} (@${member()})` : `@${member()}`;
          const active = () => activeMember() === member();
          return <PanelAction tone="quiet" class="h-[30px] items-start justify-center px-2 selected:bg-sidebar-accent"
            selected={active()} accessibilityState={{ selected: active() }} accessibilityLabel={`Mention ${display()}`}
            onPress={() => props.select(member())}><Text class="text-sm text-foreground">{display()}</Text></PanelAction>;
        }}
      </List>
    </If>
  </PanelFloat>;
}

export function TeamConversationView(props: {
  sdk: PanelSdk;
  team: () => TeamConversation;
  chinese: () => boolean;
  preferredWorkspaceWidth: number | null;
  onWorkspaceWidth: (width: number | null) => void;
  unreadRevision?: (id: string) => number;
  onHistoryRead?: (id: string, revision: number) => void;
  close(): void;
}) {
  const { sdk } = props;
  const messages = signal<Message[] | null>(null);
  const workspace = signal<"tasks" | "deliverables" | null>(null);
  const tasks = signal<TeamTask[] | null>(null);
  const salientTask = computed(() => mostSalientTask(tasks() ?? []));
  const taskRequest = signal<{ id: string } | null>(null);
  let workspaceButton: ViewRef | undefined;
  let summaryButton: ViewRef | undefined;
  function closeWorkspace() {
    const fromSummary = taskRequest() !== null;
    workspace.set(null);
    taskRequest.set(null);
    requestAnimationFrame(() => {
      if (active && !workspace()) (fromSummary && salientTask() ? summaryButton ?? workspaceButton : workspaceButton)?.focus();
    });
  }
  const draft = signal("");
  let draftRevision = 0;
  effect(() => { draft(); ++draftRevision; });
  const selection = signal({ start: 0, end: 0 });
  const focused = signal(false);
  const composing = signal(false);
  const dismissedMention = signal<string | null>(null);
  const mention = () => {
    if (composing() || draft() === dismissedMention()) return null;
    const value = draft();
    const { start: caret, end } = selection();
    if (caret !== end) return null;
    const left = /(?:^|\s)@([\p{L}\p{N}_-]*)$/u.exec(value.slice(0, caret));
    if (!left) return null;
    const right = /^[\p{L}\p{N}_-]*/u.exec(value.slice(caret))?.[0] ?? "";
    return { query: left[1], start: caret - left[1].length - 1, end: caret + right.length };
  };
  let composer: InputRef | undefined;
  function changeDraft(value: string) {
    const previous = draft();
    const next = Math.max(0, Math.min(value.length, selection().end + value.length - previous.length));
    draft.set(value);
    selection.set({ start: next, end: next });
    dismissedMention.set(null);
  }
  function selectMention(id: string) {
    const match = mention();
    if (!match) return;
    const tail = draft().slice(match.end);
    const insertion = `@${id}${/^\s/.test(tail) ? "" : " "}`;
    const next = `${draft().slice(0, match.start)}${insertion}${tail}`;
    const caret = match.start + insertion.length + (/^\s/.test(tail) ? 1 : 0);
    dismissedMention.set(next);
    draft.set(next);
    selection.set({ start: caret, end: caret });
    composer?.focus();
    requestAnimationFrame(() => composer?.setSelection(caret));
  }
  const pending = signal(false);
  const run = signal<string | null>(null);
  const historyError = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const unknown = signal(false);
  let teamId = "";
  let active = true;
  let reading = false;
  let refreshQueued = false;
  const settled = new Set<string>();
  const current = (id: string) => active && sdk.active() && teamId === id;

  async function load() {
    if (reading) { refreshQueued = true; return; }
    const id = teamId;
    if (!id || !current(id)) return;
    reading = true;
    const revision = props.unreadRevision?.(id) ?? 0;
    try {
      const reply = await sdk.invoke("teams.chat.history", { team_id: id }) as { items: Message[] };
      if (current(id)) {
        if (!Array.isArray(reply?.items)) throw new Error("Invalid team history.");
        messages.set(reply.items);
        historyError.set(null);
        props.onHistoryRead?.(id, revision);
      }
    } catch (error) {
      if (current(id)) historyError.set((error as Error).message);
    } finally {
      reading = false;
      if (refreshQueued) { refreshQueued = false; void load(); }
    }
  }

  effect(() => {
    const id = props.team().id;
    if (id === teamId) return;
    teamId = id;
    workspace.set(null);
    taskRequest.set(null);
    tasks.set(null);
    settled.clear();
    changeDraft("");
    run.set(null);
    messages.set(null);
    historyError.set(null);
    notice.set(null);
    unknown.set(false);
    void load();
  });
  const off = sdk.on("team.", ({ topic, data }) => {
    if (!current(teamId)) return;
    const prefix = `team.${teamId}.`;
    if (topic === `${prefix}message` || topic === `${prefix}system`) {
      void load();
    } else if (topic === `${prefix}fanout`) {
      const row = data as { run_id?: string; status?: string } | null;
      if (!row?.run_id || row.status !== "settled") return;
      if (pending()) settled.add(row.run_id);
      if (run() === row.run_id) run.set(null);
      void load();
    }
  });
  cleanup(() => { active = false; off(); });

  async function send() {
    const id = teamId;
    if (!current(id) || composing()) return;
    const input = draft();
    const appearance = dispatchAppearanceCommand(sdk, input, props.chinese());
    if (appearance) {
      const revision = draftRevision;
      const result = await appearance;
      if (current(id) && revision === draftRevision) {
        changeDraft("");
        notice.set(result);
      }
      return;
    }
    const body = input.trim();
    if (!body || pending() || unknown() || run()) return;
    pending.set(true);
    notice.set(null);
    settled.clear();
    try {
      const result = await sdk.invoke("teams.chat.send", {
        team_id: id, message: body, idempotency_key: newIdempotencyKey(),
      }) as { run_id: string | null };
      if (!current(id)) return;
      changeDraft("");
      if (result.run_id && !settled.has(result.run_id)) run.set(result.run_id);
      void load();
    } catch (error) {
      if (!current(id)) return;
      if (error instanceof RpcError && error.code === HOST_UNAVAILABLE) {
        unknown.set(true);
        notice.set("The message may have reached the team. Check the transcript before sending again.");
        void load();
      } else {
        notice.set((error as Error).message);
      }
    } finally {
      if (active) pending.set(false);
      settled.clear();
    }
  }

  async function stop() {
    const id = teamId;
    const runId = run();
    if (pending() || !runId || !current(id)) return;
    pending.set(true);
    notice.set(null);
    try {
      await sdk.invoke("teams.chat.cancel", { run_id: runId, idempotency_key: newIdempotencyKey() });
      if (current(id) && run() === runId) run.set(null);
    } catch (error) {
      if (current(id)) notice.set((error as Error).message);
    } finally {
      if (active) pending.set(false);
    }
  }

  const workspaceOpen = () => workspace() !== null;
  const workspaceOpenLabel = () => props.chinese() ? "团队任务" : "Team tasks";
  const workspaceCloseLabel = () => props.chinese() ? "收起团队任务" : "Collapse team tasks";
  const workspaceButtonRef = (node: ViewRef) => { workspaceButton = node; };
  const toggleWorkspace = () => {
    if (workspace()) closeWorkspace();
    else workspace.set("tasks");
  };
  effect(() => {
    if (touchLayout()) return;
    claimBandWorkspace({
      open: workspaceOpen,
      unread: () => 0,
      toggle: toggleWorkspace,
      buttonRef: workspaceButtonRef,
      openLabel: workspaceOpenLabel(),
      closeLabel: workspaceCloseLabel(),
    });
  });

  return (
    <WorkspacePane open={workspaceOpen()} preferredWidth={props.preferredWorkspaceWidth} onCommitWidth={props.onWorkspaceWidth}
      title={props.chinese() ? "团队工作区" : "Team workspace"}
      closeLabel={workspace() === "deliverables"
        ? (props.chinese() ? "关闭团队交付物" : "Close team deliverables")
        : (props.chinese() ? "关闭团队任务" : "Close team tasks")}
      chinese={props.chinese()} close={closeWorkspace} main={
    <View class="flex-1 min-w-0 gap-2 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-foreground font-medium">{props.team().name}</Text>
        <If when={touchLayout()}>
          <WorkspaceToggle buttonRef={workspaceButtonRef} open={workspaceOpen()} chinese={props.chinese()}
            text={workspaceOpenLabel()} openLabel={workspaceOpenLabel()} closeLabel={workspaceCloseLabel()} onPress={toggleWorkspace} />
        </If>
        <PanelAction disabled={pending()} onPress={props.close} label="Back to conversation" />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={historyError()}>
        {(error) => <View class="gap-2">
          <PanelStatus error message={error()} />
          <PanelAction class="self-start" onPress={() => void load()} label="Reload team history" />
        </View>}
      </If>
      <If when={messages()} else={<If when={!historyError()}><PanelStatus message="Loading team conversation…" /></If>}>
        {(rows) => <List class="flex-1" each={rows()} initialScrollAtEnd
          empty={<PanelEmpty text="No team messages yet" />}>
          {(row) => <View class={row().kind === "user" ? "items-end gap-1 p-2" : row().kind === "system" ? "items-center gap-1 p-2" : "gap-1 p-2"}>
            <Text class="text-xs text-muted-foreground">{row().author_display_name || (row().kind === "system" ? "System" : row().from_agent)}</Text>
            <Text class="text-base text-foreground">{row().content}</Text>
          </View>}
        </List>}
      </If>
      <If when={run()}><PanelAction class="self-start" disabled={pending()} onPress={() => void stop()} label="Stop team reply" /></If>
      <If when={unknown()}>
        <PanelAction class="self-start" onPress={() => { unknown.set(false); notice.set(null); }} label="Resume composing" />
      </If>
      <If when={mention() !== null}>
        <TeamMentions sdk={sdk} team={props.team} query={() => mention()?.query ?? ""} focused={focused}
          dismiss={() => dismissedMention.set(draft())} select={selectMention} />
      </If>
      <If when={salientTask()}>{(task) =>
        <PanelAction tone="quiet" class="self-start flex-row gap-2 max-w-full"
          ref={(node) => { summaryButton = node; }} expanded={workspace() === "tasks"}
          accessibilityLabel={props.chinese() ? `查看任务状态 ${task().subject}` : `Show task status for ${task().subject}`}
          onPress={() => { taskRequest.set({ id: task().id }); workspace.set("tasks"); }}>
          <Text class="min-w-0 truncate text-foreground">{task().subject}</Text>
          <Text class="shrink-0 text-muted-foreground">{taskStatusLabel(task().status, props.chinese())}</Text>
          <If when={(tasks()?.length ?? 0) > 1}>
            <Text class="shrink-0 text-muted-foreground">+{(tasks()?.length ?? 1) - 1}</Text>
          </If>
        </PanelAction>}
      </If>
      <View class="flex-row gap-2">
        <PanelInput ref={(node) => { composer = node; }} class="flex-1" value={draft()}
          onChange={({ value }) => changeDraft(value)} onSelectionChange={selection.set}
          onFocus={() => focused.set(true)} onBlur={() => focused.set(false)}
          onCompositionChange={({ composing: active }) => composing.set(active)} submitBehavior="submit"
          accessibilityLabel="Message team" placeholder="Message team" onSubmit={() => { if (!composing()) void send(); }} />
        <PanelAction tone="primary" disabled={!draft().trim() || (!isAppearanceCommand(draft()) && (pending() || unknown() || Boolean(run())))}
          onPress={() => void send()} label="Send to team" />
      </View>
    </View>}>
      <View class="min-h-0 flex-1 gap-2">
        <If when={workspace()}>{(page) =>
          <PanelTabs<"tasks" | "deliverables"> label={props.chinese() ? "团队工作区视图" : "Team workspace views"}
            selected={page()} select={(next) => { taskRequest.set(null); workspace.set(next); }} items={[
              { key: "tasks", label: props.chinese() ? "任务" : "Tasks", accessibilityLabel: props.chinese() ? "任务" : "Tasks" },
              { key: "deliverables", label: props.chinese() ? "交付物" : "Deliverables", accessibilityLabel: props.chinese() ? "交付物" : "Deliverables" },
            ]} />
        }</If>
        <Each of={[props.team()]} key={(team) => team.id}>{(team) => <>
          <Teams sdk={sdk} chinese={props.chinese} scopedTeam={team()}
            visible={workspace() === "tasks"} onTasks={tasks.set} taskRequest={taskRequest()} />
          <If when={workspace() === "deliverables"}><TeamDeliverables sdk={sdk} teamId={team().id} chinese={props.chinese} /></If>
        </>}</Each>
      </View>
    </WorkspacePane>
  );
}
