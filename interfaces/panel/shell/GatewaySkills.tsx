import { cleanup, computed, effect, openUrl, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PANEL_CONTROL, PANEL_FIELD, PANEL_HEADING } from "./panelLook";
import type { PanelSdk } from "./sdk";
import {
  createSkillSettings, projectSkills, skillRequirements, skillTabs,
  type SkillReadiness, type SkillScope, type SkillStatus, type SkillTab,
} from "./skillSettings";

const scopes: readonly SkillScope[] = ["system", "tool", "standalone", "disabled"];
const scopeNames = { system: "系统", tool: "工具", standalone: "独立", disabled: "禁用" };
const tabNames = {
  all: ["All", "全部"], ready: ["Ready", "就绪"], setup: ["Needs Setup", "待设置"], disabled: ["Disabled", "已禁用"],
} as const;
const sourceNames: Record<string, string> = { Official: "官方", Workspace: "工作区" };
const requirementNames = {
  bins: ["Missing commands", "缺少命令"], env: ["Missing environment variables", "缺少环境变量"],
  config: ["Missing configuration", "缺少配置"], os: ["Supported operating systems", "支持的系统"],
} as const;
const catalogNotices: Record<string, readonly [string, string]> = {
  dormant: ["The Skills provider is dormant. Refresh to start it.", "技能提供程序处于休眠状态。刷新即可启动。"],
  disabled: ["The Skills provider is disabled.", "技能提供程序已禁用。"],
  unavailable: ["The Skills provider is unavailable. Check the selected provider revision and try refreshing.", "技能提供程序不可用。请检查所选版本，然后重试刷新。"],
};
const knownErrors: Record<string, string> = {
  "Skills require administrator permission.": "管理技能需要管理员权限。",
  "Skill status is unavailable.": "无法读取技能状态。",
  "This setting changed. Review its current value and try again.": "此设置已变更。请确认当前值后重试。",
  "This skill has no editable activation setting.": "此技能的启用状态不可编辑。",
  "The Gateway did not confirm the requested skill setting.": "Gateway 未确认所请求的技能设置。",
  "The Gateway did not confirm an installed skill.": "Gateway 未确认技能已安装。",
  "The Gateway did not confirm skill removal.": "Gateway 未确认技能已移除。",
  "The Gateway did not confirm the dependency installation.": "Gateway 未确认依赖已安装。",
  "API key cannot be empty.": "API 密钥不能为空。",
  "Gateway returned an unreadable capability receipt.": "Gateway 返回了无法读取的能力设置回执。",
  "Saved. Restart the Gateway to apply this change.": "已保存。重启 Gateway 后生效。",
  "Saved. The Gateway could not apply this change.": "已保存。Gateway 无法应用此更改。",
};
const card = "gap-3 rounded-(--radius) border border-border bg-card p-3";
const primary = `${PANEL_CONTROL} bg-primary hover:bg-primary disabled:opacity-40`;

function Readiness(props: { state: SkillReadiness; label: string }) {
  return <Text class={`self-start rounded-(--radius) px-2 py-1 text-xs ${props.state === "ready"
    ? "bg-accent text-accent-foreground" : "bg-muted text-muted-foreground"}`}>{props.label}</Text>;
}

export function GatewaySkills(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const model = createSkillSettings(props.sdk);
  cleanup(() => model.dispose());
  const tab = signal<SkillTab>("all");
  const selectedId = signal<string | null>(null);
  const adding = signal(false);
  const source = signal("");
  const credential = signal("");
  const removePending = signal(false);
  const confirmation = signal("");
  const linkFailed = signal(false);
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const translated = (copy: readonly [string, string]) => copy[props.chinese() ? 1 : 0];
  const scopeName = (scope: SkillScope) => t(scope, scopeNames[scope]);
  const sourceName = (label: string) => t(label, sourceNames[label] ?? label);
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

  async function perform(action: () => Promise<boolean>, message: readonly [string, string]) {
    confirmation.set("");
    if (!await action()) return false;
    confirmation.set(translated(message));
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
    const caption = () => enabled() ? t("Disable skill", "禁用技能") : t("Enable skill", "启用技能");
    return <If when={editable()} else={detail && !model.activation.loading() &&
      <Text class="text-sm text-muted-foreground">{t("This skill has no editable activation setting.", "此技能的启用状态不可编辑。")}</Text>}>
      <Button class={PANEL_CONTROL} accessibilityLabel={detail ? caption() : `${caption()}: ${skill().name}`}
        disabled={model.busy() || model.activation.writing() !== null}
        onPress={() => void perform(() => model.setEnabled(skill(), !enabled()), ["Skill settings confirmed.", "已确认技能设置。"])}>
        <Text class="text-sm text-foreground">{caption()}</Text>
      </Button>
    </If>;
  }

  return <View class="w-full max-w-3xl gap-4">
    <View class="flex-row flex-wrap items-start justify-between gap-3">
      <View class="min-w-0 gap-1">
        <Text class={PANEL_HEADING}>{t("Skills", "技能")}</Text>
        <Text class="text-sm text-muted-foreground">{t("Manage installed skills and their requirements.", "管理已安装的技能及其运行条件。")}</Text>
      </View>
      <View class="flex-row flex-wrap gap-2">
        <Button class={PANEL_CONTROL} accessibilityLabel={t("Refresh skill status", "刷新技能状态")} disabled={model.busy()}
          onPress={() => { confirmation.set(""); void model.refresh(); }}>
          <Text class="text-sm text-foreground">{t("Refresh", "刷新")}</Text>
        </Button>
        <Button class={primary} disabled={model.busy()} onPress={() => {
          clearDetail(); confirmation.set(""); source.set(""); adding.set(true);
        }}><Text class="text-sm font-semibold text-primary-foreground">{t("Add Skill", "添加技能")}</Text></Button>
      </View>
    </View>
    <If when={model.busy()}><Text class="text-sm text-muted-foreground">{t("Loading skill status…", "正在读取技能状态…")}</Text></If>
    <If when={failure()}>{(error) => <Text accessibilityLiveRegion="polite" class="text-sm text-destructive">{t(error(), knownErrors[error()] ?? error())}</Text>}</If>
    <If when={confirmation() && !failure()}><Text accessibilityLiveRegion="polite" class="text-sm text-muted-foreground">{confirmation()}</Text></If>
    <If when={adding()} else={
      <If when={selected()} else={
        <View class="gap-4">
          <View class="flex-row flex-wrap gap-2">
            <Each of={skillTabs} key={(value) => value}>{(value) => (
              <Button class={`${PANEL_CONTROL} ${tab() === value() ? "border-ring bg-accent" : ""}`}
                accessibilityState={{ selected: tab() === value() }} onPress={() => tab.set(value())}>
                <Text class="text-sm text-foreground">{`${translated(tabNames[value()])} (${projection().counts[value()]})`}</Text>
              </Button>
            )}</Each>
          </View>
          <If when={catalogNotice()}>{(notice) => <View class={card}><Text class="text-sm text-muted-foreground">{translated(notice())}</Text></View>}</If>
          <If when={model.catalog() === "ready" && !groups().length}>
            <View class="gap-2 rounded-(--radius) border border-dashed border-border p-4">
              <Text class="text-sm text-muted-foreground">{projection().counts.all
                ? t("No skills match this filter.", "没有符合此筛选条件的技能。")
                : t("No skills are installed.", "尚未安装技能。")}</Text>
            </View>
          </If>
          <Each of={groups()} key={(group) => group.source}>{(group) => <View class="gap-2">
            <Text class="text-sm font-semibold text-muted-foreground">{sourceName(group().source)}</Text>
            <Each of={group().rows} key={(row) => row.skill.id}>{(row) => (
              <View class={`${card} flex-row flex-wrap items-center justify-between`}>
                <Button class="min-w-0 flex-1 items-start gap-1 rounded-(--radius) p-1 hover:bg-accent focus-visible:border-ring"
                  accessibilityLabel={t(`Open skill ${row().skill.id}`, `打开技能 ${row().skill.id}`)} disabled={model.busy()}
                  onPress={() => showSkill(row().skill)}>
                  <View class="flex-row items-center gap-2">
                    <Text class="text-muted-foreground" accessibilityElementsHidden>{row().skill.emoji || "◇"}</Text>
                    <Text class="font-semibold text-foreground">{row().skill.name}</Text>
                  </View>
                  <If when={row().skill.description}><Text class="text-sm text-muted-foreground">{row().skill.description}</Text></If>
                </Button>
                <Readiness state={row().readiness} label={translated(tabNames[row().readiness])} />
                {activationControl(() => row().skill)}
              </View>
            )}</Each>
          </View>}</Each>
        </View>
      }>{(skill) => <View class="gap-3">
        <Button class={`${PANEL_CONTROL} self-start`} onPress={() => { clearDetail(); confirmation.set(""); }}>
          <Text class="text-sm text-foreground">{t("Back to skills", "返回技能列表")}</Text>
        </Button>
        <View class={card}>
          <Text class="text-xl font-semibold text-foreground">{skill().name}</Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-sm text-muted-foreground">{sourceName(skill().source_label)}</Text>
            <Readiness state={selectedState()} label={translated(tabNames[selectedState()])} />
          </View>
          <If when={skill().description}><Text class="text-sm text-foreground">{skill().description}</Text></If>
          <If when={skill().user_invocable && !skill().disabled && skill().scope !== "disabled"}>
            <Text class="text-sm text-muted-foreground">{t(`In chat, use /${skill().id}`, `在会话中使用 /${skill().id}`)}</Text>
          </If>
          <If when={homepage()}>{(url) => <Button class={`${PANEL_CONTROL} self-start`} onPress={() => void openUrl(url()).then(
            (result) => linkFailed.set(!result.opened), () => linkFailed.set(true),
          )}><Text class="text-sm text-foreground">{t("Open homepage", "打开主页")}</Text></Button>}</If>
          <If when={linkFailed()}><Text class="text-sm text-destructive">{t("Could not open the homepage.", "无法打开主页。")}</Text></If>
        </View>
        <View class={card}>
          <Text class="font-semibold text-foreground">{t("Requirements", "运行条件")}</Text>
          <Each of={skillRequirements} key={(key) => key}>{(key) => <If when={skill().missing?.[key()]?.length}>
            <Text class="text-sm text-muted-foreground">{`${translated(requirementNames[key()])}: ${skill().missing?.[key()]?.join(", ")}`}</Text>
          </If>}</Each>
          <If when={skill().eligible && !skillRequirements.some((key) => skill().missing?.[key]?.length)}>
            <Text class="text-sm text-muted-foreground">{t("Requirements met.", "已满足运行条件。")}</Text>
          </If>
          <Each of={(skill().install_options ?? []).filter((option) => !option.bins?.length ||
            option.bins.some((bin) => skill().missing?.bins?.includes(bin)))} key={(option) => option.id}>{(option) => (
            <Button class={`${PANEL_CONTROL} self-start`} disabled={model.busy()} onPress={() => void perform(
              () => model.installDependency(skill().id, option().id), ["Skill dependency installed and status refreshed.", "已安装依赖并确认技能状态。"],
            )}><Text class="text-sm text-foreground">{t(`Install dependency: ${option().label}`, `安装依赖：${option().label}`)}</Text></Button>
          )}</Each>
        </View>
        <If when={skill().primary_env}>{(env) => <View class={card}>
          <Text class="font-semibold text-foreground">{t("API key", "API 密钥")} · {env()}</Text>
          <Text class="text-sm text-muted-foreground">{skill().api_key_set ? t("Key saved in Vault.", "密钥已保存到 Vault。") : t("No key saved.", "尚未保存密钥。")}</Text>
          <Input class={PANEL_FIELD} accessibilityLabel={t("Skill API key", "技能 API 密钥")} placeholder={t("Enter API key", "输入 API 密钥")}
            value={credential()} masked autoCorrect={false} disabled={model.busy()} onChange={({ value }) => credential.set(value)} />
          <Button class={`${PANEL_CONTROL} self-start`} disabled={model.busy() || !credential().trim()} onPress={() => void (async () => {
            if (await perform(() => model.saveApiKey(skill().id, credential().trim()), ["API key saved.", "已保存 API 密钥。"])) credential.set("");
          })()}><Text class="text-sm text-foreground">{t("Save API key", "保存 API 密钥")}</Text></Button>
        </View>}</If>
        <View class={card}>
          <Text class="font-semibold text-foreground">{t("Activation", "启用设置")}</Text>
          <View class="flex-row flex-wrap gap-2">{activationControl(skill, true)}</View>
          <Text class="text-sm text-muted-foreground">{t(`Scope: ${skill().scope}`, `作用域：${scopeName(skill().scope)}`)}</Text>
          <View class="flex-row flex-wrap gap-2">
            <Each of={scopes} key={(scope) => scope}>{(scope) => (
              <Button class={PANEL_CONTROL} accessibilityLabel={t(`Set skill scope ${scope()}`, `设置技能作用域：${scopeName(scope())}`)}
                disabled={model.busy() || skill().scope === scope()} onPress={() => void perform(
                  () => model.setScope(skill().id, scope()), ["Skill settings confirmed.", "已确认技能设置。"],
                )}><Text class="text-sm text-foreground">{scopeName(scope())}</Text></Button>
            )}</Each>
          </View>
        </View>
        <If when={removable()}>
          <If when={removePending()} else={
            <Button class={`${PANEL_CONTROL} self-start`} disabled={model.busy()} onPress={() => removePending.set(true)}>
              <Text class="text-sm text-destructive">{t("Remove skill", "移除技能")}</Text>
            </Button>
          }>
            <View class={card}>
              <Text class="text-foreground">{t(`Remove ${skill().name}?`, `移除 ${skill().name}？`)}</Text>
              <View class="flex-row flex-wrap gap-2">
                <Button class={PANEL_CONTROL} disabled={model.busy()} onPress={() => void (async () => {
                  if (await perform(() => model.remove(skill().id), ["Skill removed and refreshed.", "已移除技能并刷新目录。"])) clearDetail();
                })()}><Text class="text-sm text-destructive">{t("Confirm skill removal", "确认移除技能")}</Text></Button>
                <Button class={PANEL_CONTROL} disabled={model.busy()} onPress={() => removePending.set(false)}>
                  <Text class="text-sm text-foreground">{t("Cancel skill removal", "取消移除技能")}</Text>
                </Button>
              </View>
            </View>
          </If>
        </If>
      </View>}</If>
    }>
      <View class={card}>
        <Text class="font-semibold text-foreground">{t("Add Skill", "添加技能")}</Text>
        <Input class={PANEL_FIELD} accessibilityLabel={t("Skill source URL or path", "技能来源网址或路径")}
          placeholder={t("Git URL, ZIP URL, or local path", "Git 网址、ZIP 网址或本地路径")}
          value={source()} disabled={model.busy()} autoCorrect={false} onChange={({ value }) => source.set(value)} />
        <View class="flex-row flex-wrap gap-2">
          <Button class={primary} disabled={model.busy() || !source().trim()} onPress={() => void (async () => {
            if (await perform(() => model.install(source().trim()), ["Skills installed and refreshed.", "已安装技能并刷新目录。"])) {
              source.set(""); adding.set(false); tab.set("all");
            }
          })()}><Text class="text-sm font-semibold text-primary-foreground">{t("Install skills", "安装技能")}</Text></Button>
          <Button class={PANEL_CONTROL} disabled={model.busy()} onPress={() => { source.set(""); adding.set(false); }}>
            <Text class="text-sm text-foreground">{t("Cancel", "取消")}</Text>
          </Button>
        </View>
      </View>
    </If>
  </View>;
}
