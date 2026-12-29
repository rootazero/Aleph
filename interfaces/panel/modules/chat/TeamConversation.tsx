import type { Translator } from "../../i18n";
import { cleanup, computed, effect, List, signal, Text, View, type InputRef, type ViewRef } from "nsh";
import { HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { RunActivity } from "./RunActivity";
import { Teams } from "../Teams";
import { mostSalientTask, taskStatusLabel, type TeamTask } from "../teamTasks";
import { PanelAction, PanelEmpty, PanelFloat, PanelInput, PanelStatus, PanelTabs, touchLayout } from "../../ui";
import { WorkspacePane, WorkspaceToggle } from "../../shell/WorkspacePane";
import { appearanceReceiptSignal, dispatchAppearanceCommand, isAppearanceCommand } from "./appearanceCommand";
import { AgentSuggestions, type AgentSuggestion } from "./AgentSuggestions";
import { editTeamDraft, insertTeamMention, matchMention, prepareTeamPaste, teamMessage, type TeamDraft } from "./mention";
import { TeamDeliverables } from "./TeamDeliverables";

export type TeamConversation = { id: string; name: string; description?: string; status?: string; created_at?: number };
type Message = {
  content: string;
  from_agent: string;
  kind: "user" | "agent" | "system";
  author_display_name: string | null;
};

async function teamMemberIds(sdk: PanelSdk, teamId: string) {
  const result = await sdk.invoke("teams.get", { team_id: teamId, include_tasks: false }) as {
    team?: { id: string };
    members?: { agent_id: string }[];
  };
  if (result.team?.id !== teamId || !Array.isArray(result.members)) throw new Error("Invalid team details");
  return new Set(result.members.map((member) => member.agent_id)
    .filter((id) => typeof id === "string" && /^[\w-]+$/.test(id) && !["all", "everyone", "user"].includes(id)));
}

function TeamMentions(props: {
  t: Translator;
  sdk: PanelSdk;
  team: () => TeamConversation;
  query: () => string;
  focused: () => boolean;
  dismiss(): void;
  select(id: string, display: string): void;
}) {
  const members = signal<string[] | null>(null);
  const names = signal(new Map<string, string>());
  const failed = signal(false);
  let request = 0;
  async function load(id: string) {
    const current = ++request;
    members.set(null);
    names.set(new Map());
    failed.set(false);
    try {
      const ids = await teamMemberIds(props.sdk, id);
      if (current !== request || !props.sdk.active()) return;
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
  const agents = computed(() => members()?.map((id) => ({ id, name: names().get(id)?.trim() })) ?? null);
  function select({ id, name }: AgentSuggestion) {
    const roster = agents();
    if (!roster?.some((agent) => agent.id === id)) return;
    const duplicate = name && roster.some((agent) => agent.id !== id
      && (agent.name === name || (agent.id !== "all" && agent.id === name)));
    const display = name && !/[@`\\\r\n]/.test(name) ? name : id;
    const label = /^(all|everyone|user)(?![\w-])/.test(display) && name ? `[${display}]` : display;
    props.select(id, duplicate ? `${label} (${id})` : label);
  }
  return <PanelFloat inset class="max-h-40 gap-1 p-2">
    <If when={failed()}>
      <PanelAction onPress={() => void load(props.team().id)} label={props.t("chat.panel.team_members_load_failed")} />
    </If>
    <If when={!members() && !failed()}><PanelStatus message={props.t("chat.panel.team_members_loading")} /></If>
    <AgentSuggestions kind="team" agents={agents} query={props.query} focused={props.focused} t={props.t}
      dismiss={props.dismiss} select={select} />
  </PanelFloat>;
}

export function createTeamDraftInput() {
  const teamDraft = signal<TeamDraft>({ text: "", mentions: [] });
  const draft = () => teamDraft().text;
  const selection = signal({ start: 0, end: 0 });
  const dismissedMention = signal<string | null>(null);
  let previousSelection = selection();
  type TeamPaste = ReturnType<typeof prepareTeamPaste>;
  let pendingPaste: TeamPaste | undefined;
  let lastPaste: TeamPaste["edit"] | undefined;
  function paste(text: string) {
    const next = prepareTeamPaste(teamDraft(), selection(), text);
    lastPaste = undefined;
    pendingPaste = next;
    // Windows skips ChangeText when replacing a selection with identical text.
    if (next.draft.text === draft()) changeText(draft());
    return next.inserted;
  }
  function cancelPaste() {
    pendingPaste = undefined;
  }
  function selectionChanged(next: { start: number; end: number }) {
    const caret = next.start === next.end ? next.start : undefined;
    if (pendingPaste && caret !== pendingPaste.edit.end) cancelPaste();
    previousSelection = selection();
    selection.set(next);
  }
  function changeText(value: string) {
    const current = selection();
    const pasted = pendingPaste?.draft.text === value ? pendingPaste : undefined;
    if (pasted) {
      lastPaste = value && value !== draft() ? pasted.edit : undefined;
      dismissedMention.set(value);
      teamDraft.set(pasted.draft);
      selection.set({ start: pasted.edit.end, end: pasted.edit.end });
    } else {
      const delta = value.length - draft().length;
      const before = previousSelection.start !== previousSelection.end && current.start === current.end
        && previousSelection.end + delta === current.start ? previousSelection : current;
      if (value !== draft()) dismissedMention.set(null);
      teamDraft.set(editTeamDraft(teamDraft(), value, before, lastPaste));
      lastPaste = undefined;
      if (!value) selection.set({ start: 0, end: 0 });
    }
    cancelPaste();
    previousSelection = selection();
  }
  function choose(match: NonNullable<ReturnType<typeof matchMention>>, id: string, display: string) {
    const result = insertTeamMention(teamDraft(), match, id, display);
    cancelPaste();
    lastPaste = undefined;
    teamDraft.set(result.draft);
    selection.set({ start: result.caret, end: result.caret });
    previousSelection = selection();
    return result;
  }
  function applyMentionCaret(result: ReturnType<typeof choose>, composer: Pick<InputRef, "setSelection"> | undefined) {
    // A selection made before the frame runs takes precedence over caret placement.
    const { start, end } = selection();
    if (teamDraft() === result.draft && start === end) composer?.setSelection(result.caret);
  }
  return { teamDraft, draft, selection, dismissedMention, selectionChanged, changeText, paste, cancelPaste, choose, applyMentionCaret };
}

export function TeamConversationView(props: {
  t: Translator;
  sdk: PanelSdk;
  team: () => TeamConversation;
  windowTop: boolean;
  preferredWorkspaceWidth: number | null;
  onWorkspaceWidth: (width: number | null) => void;
  unreadRevision?: (id: string) => number;
  onHistoryRead?: (id: string, revision: number) => void;
  initialTask?: { runId: string; id: string };
  close(): void;
}) {
  const { sdk } = props;
  const messages = signal<Message[] | null>(null);
  const workspace = signal<"tasks" | "deliverables" | null>(null);
  const tasks = signal<TeamTask[] | null>(null);
  const salientTask = computed(() => mostSalientTask(tasks() ?? []));
  const taskRequest = signal<{ id: string; runId?: string } | null>(null);
  const revision = signal(0);
  const orchestration = signal<string | undefined>(undefined);
  let taskTrigger: ViewRef | undefined;
  function openTask(runId: string, id: string, _team?: TeamConversation, trigger?: ViewRef) {
    taskTrigger = trigger;
    taskRequest.set({ id, runId });
    workspace.set("tasks");
  }
  let workspaceButton: ViewRef | undefined;
  let summaryButton: ViewRef | undefined;
  function closeWorkspace() {
    const trigger = taskTrigger;
    taskTrigger = undefined;
    const fromSummary = taskRequest() !== null;
    workspace.set(null);
    taskRequest.set(null);
    requestAnimationFrame(() => {
      if (active && !workspace()) (trigger ?? (fromSummary && salientTask() ? summaryButton ?? workspaceButton : workspaceButton))?.focus();
    });
  }
  const { teamDraft, draft, selection, dismissedMention, selectionChanged, changeText: changeDraft,
    paste, cancelPaste, choose, applyMentionCaret } = createTeamDraftInput();
  const focused = signal(false);
  const composing = signal(false);
  const mention = () => {
    const { start, end } = selection();
    if (start !== end || draft() === dismissedMention()) return null;
    return matchMention(draft(), start, composing());
  };
  let composer: InputRef | undefined;
  function selectMention(id: string, display: string) {
    const match = mention();
    if (!match) return;
    const result = choose(match, id, display);
    composer?.focus();
    requestAnimationFrame(() => { if (active) applyMentionCaret(result, composer); });
  }
  const pending = signal(false);
  const run = signal<string | null>(null);
  const historyError = signal<string | null>(null);
  const notice = appearanceReceiptSignal(props.t);
  const unknown = signal(false);
  let teamId = "";
  let generation = 0;
  let unknownRequest = "";
  const unknownCommand = signal("");
  let identity: string | undefined;
  let historyTicket = 0;
  let active = true;
  const settled = new Set<string>();
  const current = (id: string) => active && sdk.active() && teamId === id;

  function revokeAccess() {
    ++generation;
    ++historyTicket;
    sdk.rememberTeamCommand(teamId, undefined);
    settled.clear();
    pending.set(false);
    run.set(null);
    messages.set(null);
    taskRequest.set(null);
    tasks.set(null);
    workspace.set(null);
    unknown.set(false);
    unknownCommand.set("");
    unknownRequest = "";
    changeDraft("");
    notice.set("");
    orchestration.set(undefined);
    props.close();
  }

  async function load() {
    const ticket = ++historyTicket;
    const id = teamId;
    if (!id || !current(id)) return;

    const revision = props.unreadRevision?.(id) ?? 0;
    try {
      const reply = await sdk.invokeOnConnection("teams.chat.history", { team_id: id }) as { items: Message[] };
      if (ticket === historyTicket && current(id)) {
        if (!Array.isArray(reply?.items)) throw new Error("Invalid team history.");
        messages.set(reply.items);
        const interrupted = sdk.teamCommand(id);
        if (interrupted && !pending() && !unknown()) {
          unknownRequest = interrupted.request;
          unknownCommand.set(interrupted.body);
          unknown.set(true);
          if (!draft()) changeDraft(interrupted.body);
          void recover(false);
        }
        historyError.set(null);
        props.onHistoryRead?.(id, revision);
      }
    } catch (error) {
      if (ticket === historyTicket && current(id)) {
        if (error instanceof RpcError && (error.code === -32008 || error.code === RESOURCE_NOT_FOUND)) {
          revokeAccess();
          return;
        }
        messages.set(null);
        historyError.set((error as Error).message);
      }
    }
  }

  effect(() => {
    const id = props.team().id;
    const connection = sdk.connection();
    const key = `${id}:${connection.subject}:${connection.state}`;
    if (identity === key) return;
    identity = key;
    ++generation;
    ++historyTicket;
    pending.set(false);
    taskTrigger = undefined;
    teamId = id;
    workspace.set(null);
    taskRequest.set(null);
    tasks.set(null);
    settled.clear();
    changeDraft("");
    run.set(null);
    messages.set(null);
    historyError.set(null);
    notice.set("");
    unknown.set(false);
    orchestration.set(undefined);
    unknownRequest = "";
    unknownCommand.set("");
    if (connection.state === "connected") {
      if (props.initialTask) openTask(props.initialTask.runId, props.initialTask.id);
      void load();
    }
  });
  const off = sdk.on("team.", ({ topic, data }) => {
    if (!current(teamId)) return;
    const prefix = `team.${teamId}.`;
    if (topic === "team.changed" && (data as { team_id?: string })?.team_id === teamId) {
      if ((data as { change?: string }).change === "deleted") return revokeAccess();
      messages.set(null);
      void load();
    } else if (topic === `${prefix}message` || topic === `${prefix}system`) {
      void load();
    } else if (topic === `${prefix}fanout`) {
      const row = data as { run_id?: string; status?: string } | null;
      if (!row?.run_id || row.status !== "settled") return;
      revision.update(n => n + 1);
      if (pending()) settled.add(row.run_id);
      if (run() === row.run_id) run.set(null);
      void load();
    }
  });
  const offConnection = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void load();
  });
  cleanup(() => { active = false; off(); offConnection(); });

  async function checkReceipt(request: string, body: string, version: number) {
    const kind = /^\/(workflow|swarm)\b/.exec(body)?.[1];
    if (!kind) return false;
    try {
      const receipt = await sdk.invokeOnConnection(`${kind}.status`, { team_id: teamId, request_id: request }) as { run_id?: string; request_id?: string };
      if (!active || version !== generation || request !== unknownRequest || !receipt.run_id || receipt.request_id !== request) return false;
      sdk.rememberTeamCommand(teamId, undefined);
      unknown.set(false);
      orchestration.set(receipt.run_id);
      notice.set(`${kind} · ${receipt.run_id}`);
      if (draft().trim() === body) changeDraft("");
      revision.update(n => n + 1);
      void load();
      return true;
    } catch { return false; }
  }
  async function recover(retry: boolean) {
    const command = sdk.teamCommand(teamId);
    if (!command || pending() || !current(teamId)) return;
    const version = generation;
    pending.set(true);
    const resolved = await checkReceipt(command.request, command.body, version);
    if (!current(teamId) || generation !== version) return;
    pending.set(false);
    if (resolved) return;
    if (retry) await send(command);
    else notice.set({ key: "chat.panel.team_run_receipt_not_yet_available", args: undefined });
  }

  async function send(retry?: { body: string; request: string }) {
    const id = teamId;
    const version = generation;
    const valid = () => current(id) && generation === version;
    if (!valid() || composing()) return;
    const input = teamDraft();
    const appearance = dispatchAppearanceCommand(sdk, input.text);
    if (appearance) {
      const result = await appearance;
      if (valid() && teamDraft() === input) {
        changeDraft("");
        notice.set(result);
      }
      return;
    }
    const mentionBody = retry ? retry.body : teamMessage(input);
    if (mentionBody === null) {
      notice.set({ key: "chat_controls.mention_changed", args: undefined });
      return;
    }
    const body = mentionBody.trim();
    if (!body || pending() || (!retry && (unknown() || sdk.teamCommand(id))) || run()) return;
    pending.set(true);
    notice.set("");
    settled.clear();
    const request = retry?.request ?? newIdempotencyKey();
    const command = /^\/(workflow|swarm)\b/.test(body);
    if (command) sdk.rememberTeamCommand(id, { request, body });
    let submitted = false;
    try {
      if (!retry && input.mentions.length) {
        const ids = await teamMemberIds(sdk, id);
        if (!valid() || teamDraft() !== input || composing()) return;
        if (input.mentions.some((member) => !ids.has(member.id))) {
          notice.set({ key: "chat_controls.team_membership_changed", args: undefined });
          return;
        }
      }
      submitted = true;
      const result = await sdk.invokeOnConnection("teams.chat.send", {
        team_id: id, message: body, request_id: request, idempotency_key: request,
      }) as { run_id: string | null; workflow_answer?: { run_id: string; task_id: string }; orchestration?: { kind: string; run_id?: string; pending_id?: string } };
      if (!valid()) return;
      if (command) sdk.rememberTeamCommand(id, undefined);
      unknown.set(false);
      if (teamDraft() === input) changeDraft("");
      if (result.workflow_answer) revision.update(n => n + 1);
      if (result.orchestration) {
        orchestration.set(result.orchestration.run_id ?? result.orchestration.pending_id);
        revision.update(n => n + 1);
      }
      if (result.run_id && !settled.has(result.run_id)) run.set(result.run_id);
      void load();
    } catch (error) {
      if (!valid()) return;
      const rpc = error instanceof RpcError ? error : null;
      if (submitted && (!rpc || rpc.code === HOST_UNAVAILABLE)) {
        unknownRequest = request;
        unknownCommand.set(command ? body : "");
        unknown.set(true);
        if (command && await checkReceipt(request, body, version)) return;
        if (!valid()) return;
        notice.set({ key: "chat.panel.team_send_unknown", args: undefined });
        void load();
      } else {
        // Only the send RPC can reject the command. A status lookup cannot
        // establish whether a previous submission committed.
        if (command && rpc && rpc.code === -32602) {
          sdk.rememberTeamCommand(id, undefined);
          unknownRequest = "";
          unknownCommand.set("");
          unknown.set(false);
        } else if (command && submitted) {
          unknownRequest = request;
          unknownCommand.set(body);
          unknown.set(true);
        }
        notice.set((error as Error).message);
      }
    } finally {
      if (valid()) { pending.set(false); settled.clear(); }
    }
  }

  async function stop() {
    const id = teamId;
    const version = generation;
    const valid = () => current(id) && generation === version;
    const runId = run();
    if (pending() || !runId || !valid()) return;
    pending.set(true);
    notice.set("");
    try {
      await sdk.invokeOnConnection("teams.chat.cancel", { run_id: runId, idempotency_key: newIdempotencyKey() });
      if (valid() && run() === runId) run.set(null);
    } catch (error) {
      if (valid()) notice.set((error as Error).message);
    } finally {
      if (valid()) pending.set(false);
    }
  }

  const workspaceOpen = () => workspace() !== null;
  const workspaceOpenLabel = () => props.t("chat.panel.team_team_tasks");
  const workspaceCloseLabel = () => props.t("chat.panel.team_collapse_team_tasks");
  const workspaceButtonRef = (node: ViewRef) => { workspaceButton = node; };
  const toggleWorkspace = () => {
    if (workspace()) closeWorkspace();
    else workspace.set("tasks");
  };

  return (
    <WorkspacePane windowTop={props.windowTop} open={workspaceOpen()} preferredWidth={props.preferredWorkspaceWidth} onCommitWidth={props.onWorkspaceWidth}
      band={{ unread: () => 0, toggle: toggleWorkspace, buttonRef: workspaceButtonRef,
        openLabel: workspaceOpenLabel(), closeLabel: workspaceCloseLabel() }}
      title={props.t("chat.panel.team_team_workspace")}
      closeLabel={workspace() === "deliverables"
        ? (props.t("chat.panel.team_close_team_deliverables"))
        : (props.t("chat.panel.team_close_team_tasks"))}
      t={props.t} close={closeWorkspace} main={
    <View class="flex-1 min-w-0 gap-2 p-4">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="min-w-0 flex-1 truncate text-foreground font-medium">{props.team().name}</Text>
        <If when={touchLayout()}>
          <WorkspaceToggle buttonRef={workspaceButtonRef} open={workspaceOpen()} t={props.t}
            text={workspaceOpenLabel()} openLabel={workspaceOpenLabel()} closeLabel={workspaceCloseLabel()} onPress={toggleWorkspace} />
        </If>
        <PanelAction disabled={pending()} onPress={props.close} accessibilityLabel={props.t("chat.panel.team_back")}
          label={touchLayout() ? (props.t("chat.panel.directory_back")) : props.t("chat.panel.team_back")} />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={historyError()}>
        {(error) => <View class="gap-2">
          <PanelStatus error message={error()} />
          <PanelAction class="self-start" onPress={() => void load()} label={props.t("chat.panel.team_reload")} />
        </View>}
      </If>
      <If when={messages()} else={<If when={!historyError()}><PanelStatus message={props.t("chat.panel.team_loading")} /></If>}>
        {(rows) => <List class="flex-1" each={rows()} initialScrollAtEnd
          empty={<PanelEmpty text={props.t("chat.panel.team_empty")} />}>
          {(row) => <View class={row().kind === "user" ? "items-end gap-1 p-2" : row().kind === "system" ? "items-center gap-1 p-2" : "gap-1 p-2"}>
            <Text class="text-xs text-muted-foreground">{row().author_display_name || (row().kind === "system" ? props.t("chat.panel.system") : row().from_agent)}</Text>
            <Text class="text-base text-foreground">{row().content}</Text>
          </View>}
        </List>}
      </If>
      <RunActivity t={props.t} sdk={sdk} team={props.team()} session={props.team().id} receipt={orchestration()} revision={revision()} onAnswered={() => void load()} onOpenTask={openTask} />
      <If when={run()}><PanelAction class="self-start" disabled={pending()} onPress={() => void stop()} label={props.t("chat.panel.team_stop")} /></If>
      <If when={unknown()}>
        <If when={unknownCommand()} else={<PanelAction class="self-start" onPress={() => { unknown.set(false); notice.set(""); }} label={props.t("chat.panel.resume_composing")} />}>
          <View class="flex-row flex-wrap gap-2">
            <PanelAction disabled={pending()} label={props.t("chat.panel.team_check_receipt")} onPress={() => void recover(false)} />
            <PanelAction disabled={pending()} label={props.t("chat.panel.team_retry_original_command")} onPress={() => void recover(true)} />
          </View>
        </If>
      </If>
      <If when={mention() !== null}>
        <TeamMentions sdk={sdk} team={props.team} t={props.t} query={() => mention()?.query ?? ""} focused={focused}
          dismiss={() => dismissedMention.set(draft())} select={selectMention} />
      </If>
      <If when={salientTask()}>{(task) =>
        <PanelAction tone="quiet" class="self-start flex-row gap-2 max-w-full"
          ref={(node) => { summaryButton = node; }} expanded={workspace() === "tasks"}
          accessibilityLabel={props.t("chat.panel.team_show_task_status_for_subject", { subject: String(task().subject) })}
          onPress={() => { taskRequest.set({ id: task().id }); workspace.set("tasks"); }}>
          <Text class="min-w-0 truncate text-foreground">{task().subject}</Text>
          <Text class="shrink-0 text-muted-foreground">{taskStatusLabel(task().status, props.t)}</Text>
          <If when={(tasks()?.length ?? 0) > 1}>
            <Text class="shrink-0 text-muted-foreground">+{(tasks()?.length ?? 1) - 1}</Text>
          </If>
        </PanelAction>}
      </If>
      <View class="flex-row gap-2">
        <PanelInput ref={(node) => { composer = node; }} class="flex-1" value={draft()}
          pasteBehavior="report" onPaste={({ text }) => {
            if (text && !composing()) composer?.insertText(paste(text));
          }}
          onChange={({ value }) => changeDraft(value)} onSelectionChange={selectionChanged}
          onFocus={() => focused.set(true)} onBlur={() => { cancelPaste(); focused.set(false); }}
          onCompositionChange={({ composing: active }) => composing.set(active)} submitBehavior="submit"
          accessibilityLabel={props.t("chat.panel.team_message")} placeholder={props.t("chat.panel.team_message")} onSubmit={() => { if (!composing()) void send(); }} />
        <PanelAction tone="primary" disabled={!draft().trim() || (!isAppearanceCommand(draft()) && (pending() || unknown() || Boolean(run())))}
          onPress={() => void send()} label={props.t("chat.panel.team_send")} />
      </View>
    </View>}>
      <View class="min-h-0 flex-1 gap-2">
        <If when={workspace()}>{(page) =>
          <PanelTabs<"tasks" | "deliverables"> label={props.t("chat.panel.team_team_workspace_views")}
            selected={page()} select={(next) => { taskRequest.set(null); workspace.set(next); }} items={[
              { key: "tasks", label: props.t("chat.panel.team_tasks"), accessibilityLabel: props.t("chat.panel.team_tasks") },
              { key: "deliverables", label: props.t("chat.panel.team_deliverables"), accessibilityLabel: props.t("chat.panel.team_deliverables") },
            ]} />
        }</If>
        <Each of={[props.team()]} key={(team) => team.id}>{(team) => <>
          <Teams sdk={sdk} t={props.t} scopedTeam={team()}
            visible={workspace() === "tasks"} onTasks={tasks.set} taskRequest={taskRequest()} runId={taskRequest()?.runId} taskId={taskRequest()?.id} />
          <If when={workspace() === "deliverables"}><TeamDeliverables onOpenTask={openTask} sdk={sdk} teamId={team().id} t={props.t} /></If>
        </>}</Each>
      </View>
    </WorkspacePane>
  );
}
