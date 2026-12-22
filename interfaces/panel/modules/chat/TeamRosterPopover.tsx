import { messageSignal, MessageError, type Translator } from "../../i18n";
import { cleanup, effect, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { NavigationRow, PanelAction, PanelCheck, PanelInput, PanelPopover, PanelStatus } from "../../ui";
import type { Density } from "../../shell/prefs";
import type { PanelSdk } from "../../shell/sdk";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { newIdempotencyKey } from "../chatIdempotency";
import type { TeamConversation } from "./TeamConversation";

type RosterAgent = { id: string; name?: string | null };

export function TeamRosterPopover(props: {
  sdk: PanelSdk;
  t: Translator;
  leader: () => string | null;
  conversation: () => string | null;
  disabled: () => boolean;
  density?: Density;
  onCreated: (team: TeamConversation) => void;
}) {
  const open = signal(false);
  const roster = signal<{ agents: RosterAgent[]; default_id?: string | null } | null>(null);
  const leaderId = () => props.leader() ?? roster()?.default_id ?? null;
  const selected = signal<string[]>([]);
  const name = signal("");
  const saving = signal(false);
  const error = messageSignal(props.t);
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
    error.set("");
    saving.set(false);
    attempt = undefined;
  });

  const current = (version: number) => !disposed && props.sdk.active() && version === request;

  async function load() {
    const version = ++request;
    roster.set(null);
    error.set("");
    try {
      const reply = await props.sdk.invoke("agents.list", { runnable_only: true }) as { agents?: RosterAgent[]; default_id?: string | null } | null;
      if (!current(version)) return;
      if (!Array.isArray(reply?.agents)) throw new MessageError(props.t, { key: "teams.panel.roster_popover_invalid_agent_roster", args: undefined });
      const leader = props.leader() ?? reply.default_id;
      const allowed = new Set(reply.agents.map(agent => agent.id));
      selected.update(ids => ids.filter(id => allowed.has(id) && id !== leader));
      roster.set({ agents: reply.agents, default_id: reply.default_id });
    } catch (failure) {
      if (current(version)) error.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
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
    error.set("");
    try {
      const result = await props.sdk.invoke("teams.create_from_roster", { ...params, idempotency_key: attempt.key }) as { team_id?: string } | null;
      if (!current(version)) return;
      if (typeof result?.team_id !== "string" || !result.team_id) throw new MessageError(props.t, { key: "teams.panel.roster_popover_unable_to_confirm_team_creation", args: undefined });
      open.set(false);
      selected.set([]);
      name.set("");
      attempt = undefined;
      props.onCreated({ id: result.team_id, name: teamName || props.t("teams.panel.roster_popover_group_chat") });
    } catch (failure) {
      if (current(version)) error.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (current(version)) saving.set(false);
    }
  }

  const candidates = () => roster()?.agents.filter(agent => agent.id !== leaderId()) ?? [];
  const leaderAvailable = () => roster()?.agents.some(agent => agent.id === leaderId()) === true;
  const title = () => props.t("teams.panel.roster_popover_team_chats");
  return <PanelPopover open={open()} setOpen={next => {
    if (saving()) return;
    open.set(next);
    if (next) void load();
  }} returnFocus={() => trigger} placement="right" align="start" class="w-64 p-3"
  trigger={<NavigationRow label={title()} density={props.density} expanded={open()}
    disabled={props.disabled()} buttonRef={ref => { trigger = ref; }}>
    <WorkbenchIcon name="teams" color="muted-foreground" />
    <Text class="text-sm text-sidebar-foreground">{title()}</Text>
  </NavigationRow>}>
    <View class="gap-2">
      <PanelInput value={name()} disabled={saving()} onChange={({ value }) => name.set(value)}
        accessibilityLabel={props.t("teams.panel.roster_popover_group_name_optional")} placeholder={props.t("teams.panel.roster_popover_group_name_optional")} />
      <If when={roster() === null && error() === null}>
        <Text class="text-sm text-muted-foreground">{props.t("teams.panel.roster_popover_loading_agents")}</Text>
      </If>
      <If when={roster() !== null}>
        <Text class="text-sm text-muted-foreground">{props.t("teams.panel.roster_popover_leader")} · {roster()?.agents.find(agent => agent.id === leaderId())?.name || leaderId()}</Text>
        <If when={!leaderAvailable()}>
          <Text class="text-sm text-destructive">{props.t("teams.panel.roster_popover_the_current_agent_is_unavailable_for_this")}</Text>
        </If>
        <If when={candidates().length === 0}>
          <Text class="text-sm text-muted-foreground">{props.t("teams.panel.roster_popover_no_other_agents_available")}</Text>
        </If>
        <If when={candidates().length > 0}>
          <Scroll class="max-h-44">
            <Each of={candidates()} key={agent => agent.id}>{agent => <PanelCheck class="rounded-(--radius) px-2 hover:bg-muted"
              label={agent().name || agent().id} checked={selected().includes(agent().id)} disabled={saving()}
              change={checked => {
                const id = agent().id;
                selected.update(ids => checked ? [...ids, id] : ids.filter(item => item !== id));
              }} />}</Each>
          </Scroll>
        </If>
      </If>
      <If when={error()}>{message => <PanelStatus error message={message()} />}</If>
      <If when={error() && roster() === null} else={<PanelAction tone="primary"
        disabled={saving() || props.disabled() || !leaderAvailable() || !selected().length}
        onPress={() => void create()} label={props.t("teams.panel.roster_popover_create_group_chat")} />}>
        <PanelAction onPress={() => void load()} label={props.t("teams.panel.roster_popover_retry_agent_list")} />
      </If>
    </View>
  </PanelPopover>;
}
