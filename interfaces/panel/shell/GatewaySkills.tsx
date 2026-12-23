import { type MessageRef, type Translator, messageSignal } from "../i18n";
import { cleanup, computed, effect, openUrl, signal, Text, View } from "nsh";
import {
  PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelRow, PanelSection, PanelStatus, touchLayout,
} from "../ui";
import type { PanelSdk } from "./sdk";
import {
  createSkillSettings, projectSkills, skillRequirements, skillTabs,
  type SkillReadiness, type SkillScope, type SkillStatus, type SkillTab,
} from "./skillSettings";

const scopes: readonly SkillScope[] = ["system", "tool", "standalone", "disabled"];
const scopeNames = { system: (t: Translator) => t("extensions.panel.scope_system"), tool: (t: Translator) => t("extensions.panel.scope_tool"), standalone: (t: Translator) => t("extensions.panel.scope_standalone"), disabled: (t: Translator) => t("extensions.panel.scope_disabled") };
const tabNames = {
  all: ({ key: "extensions.panel.all", args: undefined } as const), ready: ({ key: "extensions.panel.ready", args: undefined } as const), setup: ({ key: "extensions.panel.needs_setup", args: undefined } as const), disabled: ({ key: "extensions.panel.disabled", args: undefined } as const),
} as const;
const sourceNames: Record<string, (t: Translator) => string> = { Official: t => t("extensions.panel.official"), Workspace: t => t("extensions.panel.workspace") };
const requirementNames = {
  bins: ({ key: "extensions.panel.missing_commands", args: undefined } as const), env: ({ key: "extensions.panel.missing_environment_variables", args: undefined } as const),
  config: ({ key: "extensions.panel.missing_configuration", args: undefined } as const), os: ({ key: "extensions.panel.supported_operating_systems", args: undefined } as const),
} as const;
const catalogNotices: Record<string, MessageRef> = {
  dormant: ({ key: "extensions.panel.the_skills_provider_is_dormant_refresh_to_start_it", args: undefined } as const),
  disabled: ({ key: "extensions.panel.the_skills_provider_is_disabled", args: undefined } as const),
  unavailable: ({ key: "extensions.panel.the_skills_provider_is_unavailable_check_the_selected_provider", args: undefined } as const),
};

function Readiness(props: { state: SkillReadiness; label: string }) {
  return <Text class={`self-start rounded-(--radius) px-2 py-1 text-xs ${props.state === "ready"
    ? "bg-accent text-accent-foreground" : "bg-muted text-muted-foreground"}`}>{props.label}</Text>;
}

export function GatewaySkills(props: { sdk: PanelSdk; t: Translator }) {
  const model = createSkillSettings(props.sdk, props.t);
  cleanup(() => model.dispose());
  const tab = signal<SkillTab>("all");
  const selectedId = signal<string | null>(null);
  const adding = signal(false);
  const source = signal("");
  const credential = signal("");
  const removePending = signal(false);
  const confirmation = messageSignal(props.t);
  const linkFailed = signal(false);
  const scopeName = (scope: SkillScope) => scopeNames[scope](props.t);
  const sourceName = (label: string) => Object.hasOwn(sourceNames, label) ? sourceNames[label](props.t) : label;
  const projection = computed(() => projectSkills(model.skills()));
  const groups = computed(() => {
    const filter = tab();
    if (filter === "all") return projection().groups;
    return projection().groups.flatMap((group) => {
      const rows = group.rows.filter((row) => row.readiness === filter);
      return rows.length ? [{ source: group.source, rows }] : [];
    });
  });
  const selected = () => model.skills().find((skill) => skill.id === selectedId());
  const selectedState = () => projection().byId.get(selectedId() ?? "") ?? "setup";
  const catalogNotice = () => catalogNotices[model.catalog() ?? ""];
  const failure = () => model.issue() || (!model.activation.unsupported() && model.activation.loadError()) || "";
  const activation = (skill: SkillStatus) => model.activation.items().find((entry) => entry.id === `skill:${skill.id}`);
  const removable = () => ["global", "workspace"].includes(selected()?.source?.type ?? "");
  const homepage = () => {
    const url = selected()?.homepage;
    return url && /^https?:\/\/[^\s\\/?#]+(?:[/?#][^\s\\]*)?$/i.test(url) ? url : null;
  };

  function clearDetail() {
    selectedId.set(null);
    credential.set("");
    removePending.set(false);
    linkFailed.set(false);
  }

  effect(() => {
    if (selectedId() && !selected()) clearDetail();
  });

  async function perform(action: () => Promise<boolean>, message: MessageRef) {
    confirmation.set("");
    if (!await action()) return false;
    confirmation.set(message);
    return true;
  }

  function showSkill(skill: SkillStatus) {
    clearDetail();
    confirmation.set("");
    selectedId.set(skill.id);
  }

  function activationControl(skill: () => SkillStatus, detail = false) {
    const enabled = () => activation(skill())?.configured_enabled ?? !skill().disabled;
    const editable = () => model.activation.unsupported() || activation(skill())?.editable === true;
    const caption = () => enabled() ? props.t("extensions.panel.disable_skill") : props.t("extensions.panel.enable_skill");
    return <If when={editable()} else={detail && !model.activation.loading() &&
      <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.this_skill_has_no_editable_activation_setting")}</Text>}>
      <PanelAction label={caption()} accessibilityLabel={detail ? caption() : `${caption()}: ${skill().name}`}
        disabled={model.busy() || model.activation.writing() !== null}
        onPress={() => void perform(() => model.setEnabled(skill(), !enabled()), ({ key: "extensions.panel.skill_settings_confirmed", args: undefined } as const))} />
    </If>;
  }

  return <View class="w-full max-w-3xl gap-4">
    <View class="flex-row flex-wrap items-start justify-between gap-3">
      <View class="min-w-0 gap-1">
        <If when={touchLayout()}><PanelHeading level={1}>{props.t("extensions.panel.skills")}</PanelHeading></If>
        <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.manage_installed_skills_and_their_requirements")}</Text>
      </View>
      <PanelRow>
        <PanelAction label={props.t("extensions.panel.refresh")} accessibilityLabel={props.t("extensions.panel.refresh_skill_status")} disabled={model.busy()}
          onPress={() => { confirmation.set(""); void model.refresh(); }} />
        <PanelAction tone="primary" label={props.t("extensions.panel.add_skill")} disabled={model.busy()} onPress={() => {
          clearDetail(); confirmation.set(""); source.set(""); adding.set(true);
        }} />
      </PanelRow>
    </View>
    <If when={model.busy()}><PanelStatus message={props.t("extensions.panel.loading_skill_status")} /></If>
    <If when={failure()}>{(error) => <PanelStatus error message={error()} />}</If>
    <If when={confirmation() && !failure()}><PanelStatus message={confirmation()} /></If>
    <If when={adding()} else={
      <If when={selected()} else={
        <View class="gap-4">
          <PanelRow>
            <Each of={skillTabs} key={(value) => value}>{(value) => (
              <PanelAction tone="quiet" selected={tab() === value()} accessibilityState={{ selected: tab() === value() }}
                class="border-border selected:border-primary selected:bg-(--pane-raised)"
                label={`${props.t(tabNames[value()])} (${projection().counts[value()]})`} onPress={() => tab.set(value())} />
            )}</Each>
          </PanelRow>
          <If when={catalogNotice()}>{(notice) => <PanelSection>
            <Text class="text-sm text-muted-foreground">{props.t(notice())}</Text>
          </PanelSection>}</If>
          <If when={model.catalog() === "ready" && !groups().length}>
            <PanelEmpty text={projection().counts.all
              ? props.t("extensions.panel.no_skills_match_this_filter")
              : props.t("extensions.panel.no_skills_are_installed")} />
          </If>
          <Each of={groups()} key={(group) => group.source}>{(group) => <View class="gap-2">
            <PanelHeading level={2}>{sourceName(group().source)}</PanelHeading>
            <Each of={group().rows} key={(row) => row.skill.id}>{(row) => (
              <PanelSection>
                <View class="flex-row flex-wrap items-center justify-between gap-3">
                  <PanelAction tone="quiet" class="min-w-0 flex-1 flex-col items-start justify-start gap-1 p-1"
                    accessibilityLabel={props.t("extensions.panel.open_skill_id", { id: String(row().skill.id) })} disabled={model.busy()}
                    onPress={() => showSkill(row().skill)}>
                    <View class="flex-row items-center gap-2">
                      <Text class="text-sm text-muted-foreground" accessibilityElementsHidden>{row().skill.emoji || "◇"}</Text>
                      <Text class="text-sm font-semibold text-foreground">{row().skill.name}</Text>
                    </View>
                    <If when={row().skill.description}><Text class="text-sm text-muted-foreground">{row().skill.description}</Text></If>
                  </PanelAction>
                  <Readiness state={row().readiness} label={props.t(tabNames[row().readiness])} />
                  {activationControl(() => row().skill)}
                </View>
              </PanelSection>
            )}</Each>
          </View>}</Each>
        </View>
      }>{(skill) => <View class="gap-3">
        <PanelAction class="self-start" label={props.t("extensions.panel.back_to_skills")} onPress={() => { clearDetail(); confirmation.set(""); }} />
        <PanelSection gap="gap-3">
          <Text class="text-xl font-semibold text-foreground">{skill().name}</Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-sm text-muted-foreground">{sourceName(skill().source_label)}</Text>
            <Readiness state={selectedState()} label={props.t(tabNames[selectedState()])} />
          </View>
          <If when={skill().description}><Text class="text-sm text-foreground">{skill().description}</Text></If>
          <If when={skill().user_invocable && !skill().disabled && skill().scope !== "disabled"}>
            <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.in_chat_use_id", { id: String(skill().id) })}</Text>
          </If>
          <If when={homepage()}>{(url) => <PanelAction class="self-start" label={props.t("extensions.panel.open_homepage")}
            onPress={() => void openUrl(url()).then((result) => linkFailed.set(!result.opened), () => linkFailed.set(true))} />}</If>
          <If when={linkFailed()}><PanelStatus error message={props.t("extensions.panel.could_not_open_the_homepage")} /></If>
        </PanelSection>
        <PanelSection gap="gap-3" title={props.t("extensions.panel.requirements")}>
          <Each of={skillRequirements} key={(key) => key}>{(key) => <If when={skill().missing?.[key()]?.length}>
            <Text class="text-sm text-muted-foreground">{`${props.t(requirementNames[key()])}: ${skill().missing?.[key()]?.join(", ")}`}</Text>
          </If>}</Each>
          <If when={skill().eligible && !skillRequirements.some((key) => skill().missing?.[key]?.length)}>
            <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.requirements_met")}</Text>
          </If>
          <Each of={(skill().install_options ?? []).filter((option) => !option.bins?.length ||
            option.bins.some((bin) => skill().missing?.bins?.includes(bin)))} key={(option) => option.id}>{(option) => (
            <PanelAction class="self-start" label={props.t("extensions.panel.install_dependency_label", { label: String(option().label) })}
              disabled={model.busy()} onPress={() => void perform(
                () => model.installDependency(skill().id, option().id), ({ key: "extensions.panel.skill_dependency_installed_and_status_refreshed", args: undefined } as const),
              )} />
          )}</Each>
        </PanelSection>
        <If when={skill().primary_env}>{(env) => <PanelSection gap="gap-3" title={`${props.t("extensions.panel.api_key")} · ${env()}`}>
          <Text class="text-sm text-muted-foreground">{skill().api_key_set ? props.t("extensions.panel.key_saved_in_vault") : props.t("extensions.panel.no_key_saved")}</Text>
          <PanelInput accessibilityLabel={props.t("extensions.panel.skill_api_key")} placeholder={props.t("extensions.panel.enter_api_key")}
            value={credential()} masked autoCorrect={false} disabled={model.busy()} onChange={({ value }) => credential.set(value)} />
          <PanelAction class="self-start" label={props.t("extensions.panel.save_api_key")} disabled={model.busy() || !credential().trim()}
            onPress={() => void (async () => {
              if (await perform(() => model.saveApiKey(skill().id, credential().trim()), ({ key: "extensions.panel.api_key_saved", args: undefined } as const))) credential.set("");
            })()} />
        </PanelSection>}</If>
        <PanelSection gap="gap-3" title={props.t("extensions.panel.activation")}>
          <PanelRow>{activationControl(skill, true)}</PanelRow>
          <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.scope_scope", { scope: String(scopeName(skill().scope)) })}</Text>
          <PanelRow>
            <Each of={scopes} key={(scope) => scope}>{(scope) => (
              <PanelAction label={scopeName(scope())} accessibilityLabel={props.t("extensions.panel.set_skill_scope_scope", { scope: String(scopeName(scope())) })}
                disabled={model.busy() || skill().scope === scope()} onPress={() => void perform(
                  () => model.setScope(skill().id, scope()), ({ key: "extensions.panel.skill_settings_confirmed", args: undefined } as const),
                )} />
            )}</Each>
          </PanelRow>
        </PanelSection>
        <If when={removable()}>
          <PanelAction tone="danger" class="self-start" label={props.t("extensions.panel.remove_skill")} disabled={model.busy()}
            onPress={() => removePending.set(true)} />
          <If when={removePending()}>
            {/* A refused removal closes the dialog, so its error line is not hidden behind it. */}
            <PanelDialog title={props.t("extensions.panel.confirm_remove_name", { name: String(skill().name) })}
              cancel={{ label: props.t("extensions.panel.cancel_skill_removal"), run: () => removePending.set(false) }}
              confirm={{ label: props.t("extensions.panel.confirm_skill_removal"), tone: "danger", disabled: model.busy(), run: async () => {
                const removed = await perform(() => model.remove(skill().id), ({ key: "extensions.panel.skill_removed_and_refreshed", args: undefined } as const));
                removePending.set(false);
                if (removed) clearDetail();
              } }} />
          </If>
        </If>
      </View>}</If>
    }>
      <PanelSection gap="gap-3" title={props.t("extensions.panel.add_skill")}>
        <PanelInput accessibilityLabel={props.t("extensions.panel.skill_source_url_or_path")}
          placeholder={props.t("extensions.panel.git_url_zip_url_or_local_path")}
          value={source()} disabled={model.busy()} autoCorrect={false} onChange={({ value }) => source.set(value)} />
        <PanelRow>
          <PanelAction tone="primary" label={props.t("extensions.panel.install_skills")} disabled={model.busy() || !source().trim()}
            onPress={() => void (async () => {
              if (await perform(() => model.install(source().trim()), ({ key: "extensions.panel.skills_installed_and_refreshed", args: undefined } as const))) {
                source.set(""); adding.set(false); tab.set("all");
              }
            })()} />
          <PanelAction label={props.t("common.cancel")} disabled={model.busy()} onPress={() => { source.set(""); adding.set(false); }} />
        </PanelRow>
      </PanelSection>
    </If>
  </View>;
}
