import { cleanup, List, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { ListFilter } from "../shell/ListFilter";
import { modelSettingsCheck, modelSettingsIndicator } from "../shell/ModelSettingsLayout";
import { PanelAction } from "../shell/panelLook";
import { SettingsBadge } from "../shell/SettingsRows";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Skill = { id: string; name: string; description: string };
type Catalogue = { skills: Skill[]; catalog?: "ready" | "dormant" | "disabled" | "unavailable" };

export function AgentSkills(props: { sdk: PanelSdk; agentId: string; chinese: () => boolean }) {
  const { sdk, agentId } = props;
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const catalogueStatus = {
    dormant: () => label("技能服务处于休眠。刷新可启动服务。", "The Skills provider is dormant. Refresh to start it."),
    disabled: () => label("技能服务已禁用。", "The Skills provider is disabled."),
    unavailable: () => label("技能服务不可用。", "The Skills provider is unavailable."),
  };
  const skills = signal<Skill[] | null>(null);
  const baseline = signal<string[]>([]);
  const disabled = signal<string[]>([]);
  const filter = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const saved = signal(false);
  let operation = 0;
  cleanup(() => { operation++; });

  async function readBlacklist() {
    const detail = (await sdk.invoke("agents.get", { id: agentId })) as {
      definition: { id: string; skills_blacklist?: string[] };
    };
    if (detail.definition.id !== agentId) throw new Error("Agent mismatch");
    const value = detail.definition.skills_blacklist ?? [];
    if (!Array.isArray(value) || value.some((id) => typeof id !== "string")) throw new Error("Invalid skills blacklist");
    return value;
  }

  function showError(cause: unknown, fallback: string) {
    error.set(cause instanceof RpcError && cause.code === -32000
      ? label("需要管理员权限才能配置智能体技能。", "Agent skill configuration requires administrator permission.")
      : fallback);
  }

  async function load(refresh = false) {
    const current = ++operation;
    skills.set(null);
    busy.set(true);
    error.set(null);
    saved.set(false);
    try {
      const query = refresh ? sdk.invoke("skills.refresh", { idempotency_key: newIdempotencyKey() }) : sdk.invoke("skills.status");
      const [catalog, blacklist] = await Promise.all([query as Promise<Catalogue>, readBlacklist()]);
      if (current !== operation || !sdk.active()) return;
      if (catalog.catalog && catalog.catalog !== "ready") {
        error.set(catalogueStatus[catalog.catalog]());
        return;
      }
      if (!Array.isArray(catalog.skills)) throw new Error("Invalid skills catalogue");
      baseline.set(blacklist);
      disabled.set(blacklist);
      skills.set(catalog.skills);
    } catch (cause) {
      if (current === operation && sdk.active()) showError(cause, label("无法加载智能体技能。", "Could not load Agent skills."));
    } finally {
      if (current === operation && sdk.active()) busy.set(false);
    }
  }

  function changed() {
    return disabled().length !== baseline().length || disabled().some((id) => !baseline().includes(id));
  }

  function toggle(id: string) {
    if (busy()) return;
    disabled.set(disabled().includes(id) ? disabled().filter((other) => other !== id) : [...disabled(), id]);
    saved.set(false);
  }

  async function save() {
    if (busy() || !changed()) return;
    const current = ++operation;
    const draft = disabled();
    busy.set(true);
    error.set(null);
    saved.set(false);
    try {
      const result = (await sdk.invoke("agents.update", { id: agentId, patch: { skills_blacklist: draft } })) as { success: boolean };
      if (result.success !== true) throw new Error("Save unconfirmed");
      if (current !== operation || !sdk.active()) return;
      const stored = await readBlacklist();
      if (current !== operation || !sdk.active()) return;
      baseline.set(stored);
      disabled.set(stored);
      saved.set(stored.length === draft.length && draft.every((id) => stored.includes(id)));
      if (!saved()) error.set(label("已重新加载当前智能体配置。", "Reloaded the current Agent configuration."));
    } catch (cause) {
      if (current === operation && sdk.active()) showError(cause, label("未能确认技能配置已保存。", "Could not confirm the saved skill configuration."));
    } finally {
      if (current === operation && sdk.active()) busy.set(false);
    }
  }

  function visibleSkills() {
    const term = filter().trim().toLowerCase();
    return (skills() ?? []).filter((skill) => !term || `${skill.name} ${skill.id}`.toLowerCase().includes(term));
  }

  void load();
  return <View class="flex-1 min-h-0 gap-2">
    <If when={error()}><Text class="text-destructive">{error()}</Text></If>
    <If when={skills() !== null} else={<If when={busy()} else={
      <PanelAction class="self-start" onPress={() => void load(true)}><Text>{label("刷新技能", "Refresh skills")}</Text></PanelAction>
    }><Text class="text-muted-foreground">{label("正在加载智能体技能…", "Loading Agent skills…")}</Text></If>}>
      <View class="flex-row items-center gap-2">
        <ListFilter class="flex-1" label={label("搜索智能体技能", "Find Agent skills")} value={filter} onChange={filter.set} />
        <PanelAction disabled={busy() || changed()} onPress={() => void load(true)}><Text>{label("刷新技能", "Refresh skills")}</Text></PanelAction>
      </View>
      <List each={visibleSkills()} class="flex-1" keyExtractor={(skill) => skill.id}
        empty={<Text class="text-muted-foreground">{filter().trim()
          ? label("没有匹配的技能", "No matching skills") : label("没有可配置的技能", "No skills to configure")}</Text>}>
        {(skill) => {
          const name = () => skill().name || skill().id;
          const denied = () => disabled().includes(skill().id);
          return <Checkbox class={`${modelSettingsCheck} mb-1`} indicatorClass={modelSettingsIndicator}
            checked={!denied()} disabled={busy()} onChange={() => toggle(skill().id)}
            accessibilityLabel={denied() ? label(`允许 ${name()}`, `Allow ${name()}`) : label(`禁用 ${name()}`, `Disable ${name()}`)}>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="font-semibold text-foreground">{name()}</Text>
              <If when={skill().description}><Text class="text-sm text-muted-foreground">{skill().description}</Text></If>
            </View>
            <SettingsBadge label={denied() ? label("已禁用", "Disabled") : label("允许", "Allowed")} tone={denied() ? undefined : "positive"} />
          </Checkbox>;
        }}
      </List>
      <If when={saved()}><Text class="text-primary">{label("已保存智能体技能配置。", "Agent skill configuration saved.")}</Text></If>
      <View class="flex-row justify-end gap-2 border-t border-border pt-3">
        <PanelAction tone="primary" busy={busy()} disabled={busy() || !changed()} onPress={() => void save()}>
          <Text class="text-primary-foreground">{busy() ? label("正在保存…", "Saving…") : label("保存技能", "Save skills")}</Text>
        </PanelAction>
      </View>
    </If>
  </View>;
}
