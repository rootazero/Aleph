import { cleanup, effect, List, signal, Text, View, type InputRef, type ViewRef } from "nsh";
import { Button, Input } from "nsh/base";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { Teams } from "../Teams";
import { WorkspacePane } from "../../shell/WorkspacePane";

export type TeamConversation = { id: string; name: string; description?: string };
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
  select(id: string): void;
}) {
  const members = signal<string[] | null>(null);
  const failed = signal(false);
  let request = 0;
  async function load(id: string) {
    const current = ++request;
    members.set(null);
    failed.set(false);
    try {
      const result = await props.sdk.invoke("teams.get", { team_id: id, include_tasks: false }) as {
        team?: { id: string };
        members?: { agent_id: string }[];
      };
      if (result.team?.id !== id || !Array.isArray(result.members)) throw new Error("Invalid team details");
      if (current === request && props.sdk.active()) {
        const ids = result.members.map((member) => member.agent_id);
        members.set([...new Set(ids.filter((agent) => typeof agent === "string" && /^[\w-]+$/.test(agent)))]);
      }
    } catch {
      if (current === request && props.sdk.active()) failed.set(true);
    }
  }
  effect(() => void load(props.team().id));
  const unsubscribe = props.sdk.on("team.changed", ({ data }) => {
    const id = props.team().id;
    if ((data as { team_id?: string } | null)?.team_id === id) void load(id);
  });
  cleanup(() => { request++; unsubscribe(); });
  const matches = () => {
    const roster = members() ?? [];
    return (roster.length ? ["all", ...roster.filter((agent) => agent !== "all")] : roster)
      .filter((id) => id.toLowerCase().startsWith(props.query().toLowerCase()));
  };
  return <View class="max-h-40 gap-1 rounded-md border border-input bg-sidebar p-2">
    <If when={failed()}>
      <Button onPress={() => void load(props.team().id)}><Text>Couldn’t load team members. Retry</Text></Button>
    </If>
    <If when={members()} else={<If when={!failed()}><Text>Loading team members…</Text></If>}>
      <List each={matches()} keyExtractor={(id) => id} style={{ height: Math.max(1, Math.min(4, matches().length)) * 30 }}
        empty={<Text>No matching team members</Text>}>
        {(id) => <Button class="h-[30px] items-start px-2" onPress={() => props.select(id())}>
          <Text>{`@${id()}`}</Text>
        </Button>}
      </List>
    </If>
  </View>;
}

export function TeamConversationView(props: {
  sdk: PanelSdk;
  team: () => TeamConversation;
  chinese: () => boolean;
  preferredWorkspaceWidth: number | null;
  onWorkspaceWidth: (width: number | null) => void;
  close(): void;
}) {
  const { sdk } = props;
  const messages = signal<Message[] | null>(null);
  const showTasks = signal(false);
  let tasksButton: ViewRef | undefined;
  function closeTasks() {
    showTasks.set(false);
    requestAnimationFrame(() => { if (active) tasksButton?.focus(); });
  }
  const draft = signal("");
  const dismissedMention = signal<string | null>(null);
  const mention = () => /(?:^|\s)@([\w-]*)$/.exec(draft());
  let composer: InputRef | undefined;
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
    try {
      const reply = await sdk.invoke("teams.chat.history", { team_id: id }) as { items: Message[] };
      if (current(id)) {
        messages.set(reply.items);
        historyError.set(null);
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
    showTasks.set(false);
    settled.clear();
    draft.set("");
    dismissedMention.set(null);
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
    const body = draft().trim();
    if (!body || pending() || unknown() || run() || !current(id)) return;
    pending.set(true);
    notice.set(null);
    settled.clear();
    try {
      const result = await sdk.invoke("teams.chat.send", {
        team_id: id, message: body, idempotency_key: newIdempotencyKey(),
      }) as { run_id: string | null };
      if (!current(id)) return;
      draft.set("");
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

  return (
    <WorkspacePane open={showTasks()} preferredWidth={props.preferredWorkspaceWidth} onCommitWidth={props.onWorkspaceWidth}
      title={props.chinese() ? "团队任务" : "Team tasks"} closeLabel={props.chinese() ? "关闭团队任务" : "Close team tasks"}
      chinese={props.chinese()} close={closeTasks} main={
    <View class="flex-1 min-w-0 gap-2 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-foreground font-medium">{props.team().name}</Text>
        <Button ref={(node) => { tasksButton = node; }} expanded={showTasks()} onPress={() => showTasks.set(true)}>
          <Text>{props.chinese() ? "团队任务" : "Team tasks"}</Text>
        </Button>
        <Button disabled={pending()} onPress={props.close}><Text>Back to conversation</Text></Button>
      </View>
      <If when={notice()}>{(text) => <Text accessibilityLiveRegion="polite">{text()}</Text>}</If>
      <If when={historyError()}>
        {(error) => <View class="gap-2">
          <Text accessibilityLiveRegion="polite">{error()}</Text>
          <Button onPress={() => void load()}><Text>Reload team history</Text></Button>
        </View>}
      </If>
      <If when={messages()} else={<If when={!historyError()}><Text>Loading team conversation…</Text></If>}>
        {(rows) => <List class="flex-1" each={rows()} initialScrollAtEnd
          empty={<Text class="text-muted-foreground">No team messages yet</Text>}>
          {(row) => <View class={row().kind === "user" ? "items-end gap-1 p-2" : row().kind === "system" ? "items-center gap-1 p-2" : "gap-1 p-2"}>
            <Text class="text-muted-foreground">{row().author_display_name || (row().kind === "system" ? "System" : row().from_agent)}</Text>
            <Text class="text-foreground">{row().content}</Text>
          </View>}
        </List>}
      </If>
      <If when={run()}><Button disabled={pending()} onPress={() => void stop()}><Text>Stop team reply</Text></Button></If>
      <If when={unknown()}>
        <Button onPress={() => { unknown.set(false); notice.set(null); }}><Text>Resume composing</Text></Button>
      </If>
      <If when={draft() !== dismissedMention() && mention() !== null}>
        <TeamMentions sdk={sdk} team={props.team} query={() => mention()?.[1] ?? ""} select={(id) => {
          draft.update((value) => value.replace(/@[\w-]*$/, `@${id} `));
          composer?.focus();
        }} />
      </If>
      <View class="flex-row gap-2">
        <Input ref={(node) => { composer = node; }} class="flex-1" value={draft()}
          onChange={({ value }) => { draft.set(value); dismissedMention.set(null); }}
          onKeyDown={({ key }) => { if (key === "Escape") dismissedMention.set(draft()); }}
          accessibilityLabel="Message team" placeholder="Message team" onSubmit={() => void send()} />
        <Button disabled={pending() || unknown() || Boolean(run()) || !draft().trim()}
          onPress={() => void send()}><Text>Send to team</Text></Button>
      </View>
    </View>}>
      <Each of={showTasks() ? [props.team()] : []} key={(team) => team.id}>
        {(team) => <Teams sdk={sdk} chinese={props.chinese} scopedTeam={team()} />}
      </Each>
    </WorkspacePane>
  );
}
