import { cleanup, effect, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { Checkbox, Popover } from "nsh/base";
import { NavigationRow } from "../../shell/PanelChrome";
import { PANEL_POPOVER, PanelAction, PanelInput } from "../../shell/panelLook";
import type { Density } from "../../shell/prefs";
import type { PanelSdk } from "../../shell/sdk";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { newIdempotencyKey } from "../chatIdempotency";
import type { TeamConversation } from "./TeamConversation";

type RosterAgent = { id: string; name?: string | null };

export function TeamRosterPopover(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  leader: () => string | null;
  conversation: () => string | null;
  disabled: () => boolean;
  density?: Density;
  onCreated: (team: TeamConversation) => void;
}) {
  const label = (en: string, zh: string) => props.chinese() ? zh : en;
  const open = signal(false);
  const roster = signal<{ agents: RosterAgent[]; default_id?: string | null } | null>(null);
  const leaderId = () => props.leader() ?? roster()?.default_id ?? null;
  const selected = signal<string[]>([]);
  const name = signal("");
  const saving = signal(false);
  const error = signal<string | null>(null);
  let trigger: ViewRef | undefined;
  let request = 0;
  let disposed = false;
  let attempt: { payload: string; key: string } | undefined;
  cleanup(() => { disposed = true; });

  effect(() => {
    props.leader();
    props.conversation();
    ++request;
    open.set(false);
    roster.set(null);
    selected.set([]);
    name.set("");
    error.set(null);
    saving.set(false);
    attempt = undefined;
  });

  const current = (version: number) => !disposed && props.sdk.active() && version === request;

  async function load() {
    const version = ++request;
    roster.set(null);
    error.set(null);
    try {
      const reply = await props.sdk.invoke("agents.list", { runnable_only: true }) as { agents?: RosterAgent[]; default_id?: string | null } | null;
      if (!current(version)) return;
      if (!Array.isArray(reply?.agents)) throw new Error(label("Invalid agent roster.", "智能体名册格式错误。"));
      const leader = props.leader() ?? reply.default_id;
      const allowed = new Set(reply.agents.map(agent => agent.id));
      selected.update(ids => ids.filter(id => allowed.has(id) && id !== leader));
      roster.set({ agents: reply.agents, default_id: reply.default_id });
    } catch (failure) {
      if (current(version)) error.set((failure as Error).message);
    }
  }

  async function create() {
    const leader = leaderId();
    const memberIds = [...selected()].sort();
    if (!leader || !memberIds.length || saving() || props.disabled() || !props.sdk.active()) return;
    const version = request;
    const teamName = name().trim();
    const params = { leader_id: leader, member_ids: memberIds, ...(teamName ? { team_name: teamName } : {}) };
    const payload = JSON.stringify(params);
    if (attempt?.payload !== payload) attempt = { payload, key: newIdempotencyKey() };
    saving.set(true);
    error.set(null);
    try {
      const result = await props.sdk.invoke("teams.create_from_roster", { ...params, idempotency_key: attempt.key }) as { team_id?: string } | null;
      if (!current(version)) return;
      if (typeof result?.team_id !== "string" || !result.team_id) throw new Error(label("Unable to confirm team creation.", "无法确认群聊已创建。"));
      open.set(false);
      selected.set([]);
      name.set("");
      attempt = undefined;
      props.onCreated({ id: result.team_id, name: teamName || label("Group chat", "群聊") });
    } catch (failure) {
      if (current(version)) error.set((failure as Error).message);
    } finally {
      if (current(version)) saving.set(false);
    }
  }

  const candidates = () => roster()?.agents.filter(agent => agent.id !== leaderId()) ?? [];
  const leaderAvailable = () => roster()?.agents.some(agent => agent.id === leaderId()) === true;
  const title = () => label("Team chats", "团队群聊");
  return <Popover open={open()} onOpenChange={({ open: next, reason }) => {
    if (saving()) return;
    open.set(next);
    if (next) void load();
    else if (reason === "cancel") requestAnimationFrame(() => trigger?.focus());
  }} placement="right" align="start" offset={6} margin={8} popupClass={`${PANEL_POPOVER} w-64 p-3`}
  trigger={<NavigationRow label={title()} density={props.density} expanded={open()}
    disabled={props.disabled()} buttonRef={ref => { trigger = ref; }}>
    <WorkbenchIcon name="teams" color="muted-foreground" />
    <Text class="text-sm text-sidebar-foreground">{title()}</Text>
  </NavigationRow>}>
    <View class="gap-2">
      <PanelInput value={name()} disabled={saving()} onChange={({ value }) => name.set(value)}
        accessibilityLabel={label("Group name (optional)", "群聊名称（可选）")} placeholder={label("Group name (optional)", "群聊名称（可选）")} />
      <If when={roster() === null && error() === null}>
        <Text class="text-sm text-muted-foreground">{label("Loading agents…", "正在加载智能体…")}</Text>
      </If>
      <If when={roster() !== null}>
        <Text class="text-sm text-muted-foreground">{label("Leader", "组长")} · {roster()?.agents.find(agent => agent.id === leaderId())?.name || leaderId()}</Text>
        <If when={!leaderAvailable()}>
          <Text class="text-sm text-destructive">{label("The current agent is unavailable for this team.", "当前智能体无法加入此群聊。")}</Text>
        </If>
        <If when={candidates().length === 0}>
          <Text class="text-sm text-muted-foreground">{label("No other agents available.", "暂无其他可用智能体。")}</Text>
        </If>
        <If when={candidates().length > 0}>
          <Scroll class="max-h-44">
            <Each of={candidates()} key={agent => agent.id}>{agent => <Checkbox class="flex-row items-center gap-2 rounded-(--radius) px-2 py-1.5 hover:bg-muted"
              checked={selected().includes(agent().id)} disabled={saving()} onChange={({ checked }) => {
                const id = agent().id;
                selected.update(ids => checked ? [...ids, id] : ids.filter(item => item !== id));
              }} accessibilityLabel={agent().name || agent().id}>
              <Text class="text-sm text-foreground">{selected().includes(agent().id) ? "✓" : "○"}</Text>
              <Text class="text-sm text-foreground">{agent().name || agent().id}</Text>
            </Checkbox>}</Each>
          </Scroll>
        </If>
      </If>
      <If when={error()}>{message => <Text class="text-sm text-destructive">{message()}</Text>}</If>
      <If when={error() && roster() === null} else={<PanelAction tone="primary"
        disabled={saving() || props.disabled() || !leaderAvailable() || !selected().length}
        onPress={() => void create()}><Text>{label("Create group chat", "创建群聊")}</Text></PanelAction>}>
        <PanelAction onPress={() => void load()}><Text>{label("Retry agent list", "重试加载智能体")}</Text></PanelAction>
      </If>
    </View>
  </Popover>;
}
