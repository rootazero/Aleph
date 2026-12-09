import { cleanup, signal, View } from "nsh";
import { PanelAction, PanelHeading, PanelSelect, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type Agent = { id: string; name: string | null };

export function ChannelAgentBinding(props: { sdk: PanelSdk; channelId: string; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const agents = signal<Agent[] | null>(null);
  const current = signal<string | null>(null);
  const busy = signal(false);
  const message = signal("");
  const failed = signal(false);
  let alive = true;
  cleanup(() => { alive = false; });
  const none = "__use_default__";
  const label = () => t("Channel agent", "频道代理");
  const choices = () => [{ value: none, title: t("Use default agent", "使用默认代理") },
    ...(agents() ?? []).map(agent => ({ value: agent.id, title: agent.name || agent.id }))];

  async function readBinding() {
    const value = await props.sdk.invoke("agents.bindings") as { bindings?: Record<string, string[]> } | null;
    if (!value?.bindings || typeof value.bindings !== "object" || Array.isArray(value.bindings)) {
      throw new Error(t("Invalid agent bindings from Core.", "Core 返回的代理绑定无效。"));
    }
    if (alive) current.set(Object.entries(value.bindings).find(([, channels]) => channels.includes(props.channelId))?.[0] ?? none);
  }

  async function refresh() {
    const value = await props.sdk.invoke("agents.list") as { agents?: Agent[] } | null;
    if (!Array.isArray(value?.agents)) throw new Error(t("Invalid agent roster from Core.", "Core 返回的代理列表无效。"));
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
        if (alive) message.set(t("Channel agent confirmed.", "频道代理已确认。"));
      }
    } catch (error) {
      if (alive) {
        message.set(String(error));
        failed.set(true);
      }
    }
    finally { if (alive) busy.set(false); }
  }

  return <View class="gap-2">
    <PanelHeading level={2}>{label()}</PanelHeading>
    <If when={agents() === null || current() === null}>
      <PanelAction class="self-start" disabled={busy()} onPress={() => void run()} label={t("Load channel agents", "加载频道代理")} />
    </If>
    <If when={agents() !== null && current() !== null}>
      <PanelSelect label={label()} disabled={busy()} value={current()} items={choices()} onChange={value => {
        if (value && value !== current()) void run(value);
      }} />
    </If>
    <If when={message()}><PanelStatus message={message()} error={failed()} /></If>
  </View>;
}
