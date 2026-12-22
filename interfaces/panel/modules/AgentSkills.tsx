import { messageSignal, type Translator, type MessageRef } from "../i18n";
import { cleanup, List, signal, View } from "nsh";
import { ListFilter } from "../shell/ListFilter";
import { PanelAction, PanelBadge, PanelCheck, PanelEmpty, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Skill = { id: string; name: string; description: string };
type Catalogue = { skills: Skill[]; catalog?: "ready" | "dormant" | "disabled" | "unavailable" };

export function AgentSkills(props: { sdk: PanelSdk; agentId: string; t: Translator }) {
  const { sdk, agentId } = props;
  const catalogueStatus = {
    dormant: (): MessageRef => ({ key: "agents.panel.skills_the_skills_provider_is_dormant_refresh", args: undefined }),
    disabled: (): MessageRef => ({ key: "agents.panel.skills_the_skills_provider_is_disabled", args: undefined }),
    unavailable: (): MessageRef => ({ key: "agents.panel.skills_the_skills_provider_is_unavailable", args: undefined }),
  };
  const skills = signal<Skill[] | null>(null);
  const baseline = signal<string[]>([]);
  const disabled = signal<string[]>([]);
  const filter = signal("");
  const busy = signal(false);
  const error = messageSignal(props.t);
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

  function showError(cause: unknown, fallback: MessageRef) {
    error.set(cause instanceof RpcError && cause.code === -32000
      ? { key: "agents.panel.skills_agent_skill_configuration_requires_administrator_permission", args: undefined }
      : fallback);
  }

  async function load(refresh = false) {
    const current = ++operation;
    skills.set(null);
    busy.set(true);
    error.set("");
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
      if (current === operation && sdk.active()) showError(cause, { key: "agents.panel.skills_could_not_load_agent_skills", args: undefined });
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
    error.set("");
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
      if (!saved()) error.set({ key: "agents.panel.skills_reloaded_the_current_agent_configuration", args: undefined });
    } catch (cause) {
      if (current === operation && sdk.active()) showError(cause, { key: "agents.panel.skills_could_not_confirm_the_saved_skill", args: undefined });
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
    <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
    <If when={skills() !== null} else={<If when={busy()} else={
      <PanelAction class="self-start" onPress={() => void load(true)} label={props.t("agents.panel.skills_refresh_skills")} />
    }><PanelStatus message={props.t("agents.panel.skills_loading_agent_skills")} /></If>}>
      <View class="flex-row items-center gap-2">
        <ListFilter class="flex-1" label={props.t("agents.panel.skills_find_agent_skills")} value={filter} onChange={filter.set} />
        <PanelAction disabled={busy() || changed()} onPress={() => void load(true)} label={props.t("agents.panel.skills_refresh_skills")} />
      </View>
      <List each={visibleSkills()} class="flex-1" keyExtractor={(skill) => skill.id}
        empty={<PanelEmpty text={filter().trim()
          ? props.t("agents.panel.skills_no_matching_skills") : props.t("agents.panel.skills_no_skills_to_configure")} />}>
        {(skill) => {
          const name = () => skill().name || skill().id;
          const denied = () => disabled().includes(skill().id);
          return <PanelCheck class="mb-1" label={name()} description={skill().description}
            checked={!denied()} disabled={busy()} change={() => toggle(skill().id)}
            accessibilityLabel={denied() ? props.t("agents.panel.skills_allow_name", { name: String(name()) }) : props.t("agents.panel.skills_disable_name", { name: String(name()) })}
            trailing={<PanelBadge label={denied() ? props.t("agents.panel.skills_disabled") : props.t("agents.panel.skills_allowed")}
              tone={denied() ? undefined : "positive"} />} />;
        }}
      </List>
      <If when={saved()}><PanelStatus message={props.t("agents.panel.skills_agent_skill_configuration_saved")} /></If>
      <View class="flex-row justify-end gap-2 border-t border-border pt-3">
        <PanelAction tone="primary" busy={busy()} disabled={busy() || !changed()} onPress={() => void save()}
          label={busy() ? props.t("agents.panel.files_saving") : props.t("agents.panel.skills_save_skills")} />
      </View>
    </If>
  </View>;
}
