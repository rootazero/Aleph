import { type Translator, MessageError, messageSignal } from "../i18n";
import { cleanup, signal, View } from "nsh";
import { PanelAction, PanelHeading, PanelSelect, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type Agent = { id: string; name: string | null };

export function ChannelAgentBinding(props: { sdk: PanelSdk; channelId: string; t: Translator }) {
  const { t } = props;
  const agents = signal<Agent[] | null>(null);
  const current = signal<string | null>(null);
  const busy = signal(false);
  const message = messageSignal(t);
  const failed = signal(false);
  let alive = true;
  cleanup(() => { alive = false; });
  const none = "__use_default__";
  const label = () => t("channels.panel.editor_channel_agent");
  const choices = () => [{ value: none, title: t("channels.panel.editor_use_default_agent") },
    ...(agents() ?? []).map(agent => ({ value: agent.id, title: agent.name || agent.id }))];

  async function readBinding() {
    const value = await props.sdk.invoke("agents.bindings") as { bindings?: Record<string, string[]> } | null;
    if (!value?.bindings || typeof value.bindings !== "object" || Array.isArray(value.bindings)) {
      throw new MessageError(t, { key: "channels.panel.editor_invalid_agent_bindings_from_core", args: undefined });
    }
    if (alive) current.set(Object.entries(value.bindings).find(([, channels]) => channels.includes(props.channelId))?.[0] ?? none);
  }

  async function refresh() {
    const value = await props.sdk.invoke("agents.list") as { agents?: Agent[] } | null;
    if (!Array.isArray(value?.agents)) throw new MessageError(t, { key: "channels.panel.editor_invalid_agent_roster_from_core", args: undefined });
    if (alive) agents.set(value.agents);
  }

  async function run(next?: string) {
    if (busy() || !alive) return;
    busy.set(true);
    message.set("");
    failed.set(false);
    try {
      if (next === undefined) await Promise.all([refresh(), readBinding()]);
      else {
        await props.sdk.invoke("channels.set_agent", {
          channel_id: props.channelId, ...(next === none ? {} : { agent_id: next }), idempotency_key: newIdempotencyKey(),
        });
        if (!alive) return;
        await readBinding();
        if (alive) message.set({ key: "channels.panel.editor_channel_agent_confirmed", args: undefined });
      }
    } catch (error) {
      if (alive) {
        message.set((error instanceof MessageError ? error.ref : String(error)));
        failed.set(true);
      }
    }
    finally { if (alive) busy.set(false); }
  }

  return <View class="gap-2">
    <PanelHeading level={2}>{label()}</PanelHeading>
    <If when={agents() === null || current() === null}>
      <PanelAction class="self-start" disabled={busy()} onPress={() => void run()} label={t("channels.panel.editor_load_channel_agents")} />
    </If>
    <If when={agents() !== null && current() !== null}>
      <PanelSelect label={label()} disabled={busy()} value={current()} items={choices()} onChange={value => {
        if (value && value !== current()) void run(value);
      }} />
    </If>
    <If when={message()}><PanelStatus message={message()} error={failed()} /></If>
  </View>;
}
