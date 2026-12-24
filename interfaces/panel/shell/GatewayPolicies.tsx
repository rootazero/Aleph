import { MessageError, messageSignal, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelRow, PanelSection, PanelStatus, touchLayout } from "../ui";
import { TerminalSettings } from "./TerminalSettings";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const permissionChoices = ["allow", "ask", "deny"] as const;
type Permission = typeof permissionChoices[number];
type Preset = { id: string };
type PresetCopy = { title: (t: Translator) => string; description: (t: Translator) => string };
const tierCopy: Record<string, PresetCopy> = {
  ask: { title: (t: Translator) => t("policies.panel.ask"), description: (t: Translator) => t("policies.panel.ask_before_tools_change_files_or_perform_other_actions") },
  auto: { title: (t: Translator) => t("policies.panel.auto"), description: (t: Translator) => t("policies.panel.run_routine_actions_automatically_and_ask_before_destructive_actions") },
  full: { title: (t: Translator) => t("policies.panel.full_access"), description: (t: Translator) => t("policies.panel.skip_tier_level_approval_prompts_mandatory_confirmations_and_sandbox") },
};
const modeCopy: Record<string, PresetCopy> = {
  auto: { title: (t: Translator) => t("policies.panel.auto"), description: (t: Translator) => t("policies.panel.choose_a_mode_for_each_turn_based_on_the") },
  chat: { title: (t: Translator) => t("policies.panel.chat"), description: (t: Translator) => t("policies.panel.prioritize_conversation_tools_and_load_specialized_tools_on_demand") },
  work: { title: (t: Translator) => t("policies.panel.work"), description: (t: Translator) => t("policies.panel.use_the_standard_tool_set_for_general_tasks") },
  code: { title: (t: Translator) => t("policies.panel.code"), description: (t: Translator) => t("policies.panel.keep_code_editing_inspection_and_verification_tools_ready") },
  design: { title: (t: Translator) => t("policies.panel.design"), description: (t: Translator) => t("policies.panel.keep_canvas_browser_preview_and_artifact_tools_ready") },
};
const permissionTitle: Record<Permission, (t: Translator) => string> = { allow: (t: Translator) => t("policies.panel.allow"), ask: (t: Translator) => t("policies.panel.ask"), deny: (t: Translator) => t("policies.panel.deny") };
type Ingress = "desktop_ipc" | "gateway_panel";
type Scope = "global" | Ingress;
type ToolPolicy = { default: Permission; overrides: Record<string, Permission> };
type IngressPolicy = {
  configured: ToolPolicy | null;
  effective: ToolPolicy;
  source: "configured" | "inherited";
  agent_id: string | null;
};
type Policies = {
  panel_ingress?: Record<Ingress, IngressPolicy>;
  exec_tier: string;
  tiers: Preset[];
  mode: string;
  modes: Preset[];
  default?: Permission;
  overrides?: Record<string, Permission>;
};
type Group = { name: string; tools: { name: string; description: string }[] };
type Grant = {
  fingerprint: string;
  tool: string;
  summary: string;
  scope: "session" | "always";
  granted_at_ms: number;
  granted_by?: string;
  session_key?: string;
};
type Patch = Partial<Pick<Policies, "exec_tier" | "mode" | "default" | "overrides">> & {
  panel_ingress?: Partial<Record<Ingress, ToolPolicy | null>>;
};

function PresetOptions(props: {
  t: Translator;
  title: string;
  label: string;
  copy: Record<string, PresetCopy>;
  presets: Preset[];
  current: string;
  canEdit: boolean;
  disabled: boolean;
  choose: (preset: Preset) => void;
}) {
  return <PanelSection title={props.title}>
    <Each of={props.presets} key={(preset) => preset.id}>{preset => {
      const copy = () => Object.hasOwn(props.copy, preset().id) ? props.copy[preset().id] : { title: () => preset().id, description: () => "" };
      const current = () => props.current === preset().id;
      const title = () => current() ? props.t("policies.panel.current_preset", { title: copy().title(props.t) }) : copy().title(props.t);
      return <PanelRow>
        <If when={props.canEdit} else={<Text class="text-sm text-foreground">{title()}</Text>}>
          <PanelAction label={title()} accessibilityLabel={`${props.label} ${copy().title(props.t)}`}
            selected={current()} disabled={props.disabled || current()} onPress={() => props.choose(preset())} />
        </If>
        <If when={!!copy().description(props.t)}><Text class="text-sm text-muted-foreground">{copy().description(props.t)}</Text></If>
      </PanelRow>;
    }}</Each>
  </PanelSection>;
}

export function GatewayPolicies({ sdk, t }: { sdk: PanelSdk; t: Translator }) {
  const policies = signal<Policies | null>(null);
  const groups = signal<Group[]>([]);
  const scope = signal<Scope>("global");
  const drafts = signal<Partial<Record<Scope, ToolPolicy | null>>>({});
  const pending = signal(false);
  const needsRefresh = signal(false);
  const tierConfirmation = signal<Preset | null>(null);
  const grants = signal<Grant[] | null>(null);
  const grantConfirmation = signal<Grant | null>(null);
  const grantsPending = signal(false);
  const grantsStatus = messageSignal(t);
  const status = messageSignal(t);
  let mounted = true;
  let permissionWrite: { payload: string; key: string } | null = null;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const canEdit = () => policies()?.default !== undefined;
  const editable = () => canEdit() && !pending() && !needsRefresh();
  const ingress = () => {
    const key = scope();
    return key === "global" ? undefined : policies()?.panel_ingress?.[key];
  };
  const saved = (): ToolPolicy | null => {
    const snapshot = policies();
    if (scope() !== "global") return ingress()?.configured ?? null;
    return snapshot?.default ? { default: snapshot.default, overrides: snapshot.overrides ?? {} } : null;
  };
  const draft = () => Object.hasOwn(drafts(), scope()) ? drafts()[scope()] ?? null : saved();
  const overrides = () => draft()?.overrides ?? {};
  const defaultPermission = () => draft()?.default ?? null;
  const dirty = () => {
    const stored = saved();
    const current = draft();
    if (!stored || !current) return stored !== current;
    const entries = Object.entries(current.overrides);
    return stored.default !== current.default || entries.length !== Object.keys(stored.overrides).length
      || entries.some(([tool, permission]) => stored.overrides[tool] !== permission);
  };

  function setDraft(policy: ToolPolicy | null) {
    if (editable()) drafts.set({ ...drafts(), [scope()]: policy });
  }

  function resetDraft() {
    const remaining = { ...drafts() };
    delete remaining[scope()];
    drafts.set(remaining);
  }

  function show(reply: Policies) {
    policies.set(reply);
    if (!canEdit() || !reply.panel_ingress) {
      scope.set("global");
      drafts.set(canEdit() && drafts().global ? { global: drafts().global } : {});
    }
    needsRefresh.set(false);
  }

  function saveDraft() {
    if (!dirty()) return;
    const key = scope();
    const policy = draft();
    if (key !== "global") void perform({ panel_ingress: { [key]: policy } });
    else if (policy) void perform(policy);
  }

  async function refreshGrants() {
    if (!active() || grantsPending()) return;
    grantsPending.set(true);
    grantsStatus.set("");
    try {
      const reply = await sdk.invoke("exec.grants.list") as { grants?: unknown };
      if (!Array.isArray(reply?.grants) || !reply.grants.every((row) => row && typeof row === "object"
        && typeof (row as Grant).fingerprint === "string" && typeof (row as Grant).tool === "string"
        && typeof (row as Grant).summary === "string" && ((row as Grant).scope === "session" || (row as Grant).scope === "always"))) {
        throw new MessageError(t, { key: "policies.panel.the_gateway_returned_an_unreadable_standing_grant_list", args: undefined });
      }
      if (active()) grants.set(reply.grants as Grant[]);
    } catch (failure) {
      if (active()) grantsStatus.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (active()) grantsPending.set(false);
    }
  }

  async function revokeGrant(grant: Grant) {
    if (!active() || grantsPending()) return;
    grantsPending.set(true);
    grantsStatus.set("");
    grantConfirmation.set(null);
    const params: Record<string, unknown> = { fingerprint: grant.fingerprint, scope: grant.scope };
    if (grant.scope === "session" && grant.session_key) params.session_key = grant.session_key;
    try {
      const result = await sdk.invoke("exec.grant.revoke", params) as { ok?: unknown };
      if (result?.ok !== true) throw new MessageError(t, { key: "policies.panel.the_gateway_did_not_confirm_grant_revocation", args: undefined });
      const reply = await sdk.invoke("exec.grants.list") as { grants?: unknown };
      if (!Array.isArray(reply?.grants)) throw new MessageError(t, { key: "policies.panel.grant_was_revoked_but_the_gateway_did_not_confirm", args: undefined });
      if (!active()) return;
      const remaining = reply.grants as Grant[];
      grants.set(remaining);
      if (remaining.some((row) => row.fingerprint === grant.fingerprint && row.scope === grant.scope
        && (grant.scope === "always" || row.session_key === grant.session_key))) {
        grantsStatus.set({ key: "policies.panel.revocation_unknown", args: undefined });
      } else {
        grantsStatus.set({ key: "policies.panel.standing_grant_revoked", args: undefined });
      }
    } catch (failure) {
      if (active()) grantsStatus.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
    } finally {
      if (active()) grantsPending.set(false);
    }
  }

  async function perform(patch?: Patch) {
    if (!active() || pending() || (patch && !editable())) return;
    pending.set(true);
    status.set("");
    try {
      if (patch) {
        const payload = JSON.stringify(patch);
        if (permissionWrite?.payload !== payload) {
          permissionWrite = { payload, key: newIdempotencyKey() };
        }
        const reply = await sdk.invoke("config.update_tool_permissions", {
          ...patch, idempotency_key: permissionWrite.key,
        }) as Policies;
        if (active()) {
          if (patch.default || patch.panel_ingress) resetDraft();
          show(reply);
          permissionWrite = null;
          status.set({ key: "policies.panel.policies_saved", args: undefined });
        }
      } else {
        const reply = await sdk.invoke("config.get_tool_permissions") as Policies;
        if (!active()) return;
        const schema = reply.default === undefined
          ? { groups: [] }
          : await sdk.invoke("agents.tools_schema") as { groups: Group[] };
        if (active()) {
          groups.set(schema.groups);
          show(reply);
          permissionWrite = null;
        }
      }
    } catch (failure) {
      if (!active()) return;
      if (patch && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        needsRefresh.set(true);
        status.set({ key: "policies.panel.the_outcome_is_unknown_refresh_policies_before_making_another", args: undefined });
      } else {
        status.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  function chooseTier(tier: Preset) {
    if (tier.id === "full") tierConfirmation.set(tier);
    else void perform({ exec_tier: tier.id });
  }

  function setGroupPermission(tools: readonly string[], permission: Permission | null) {
    if (!editable()) return;
    const next = Object.assign(Object.create(null) as Record<string, Permission>, overrides());
    for (const tool of tools) {
      if (permission === null) delete next[tool];
      else next[tool] = permission;
    }
    const policy = draft();
    if (policy) setDraft({ default: policy.default, overrides: next });
  }

  function permissionSummary(tool: string) {
    const explicit = Object.hasOwn(overrides(), tool);
    const permission = explicit ? overrides()[tool] : defaultPermission();
    return permission && `${tool}: ${permissionTitle[permission](t)} (${explicit ? "override" : "inherited"})`;
  }

  void perform();
  void refreshGrants();
  return (
    <View class="gap-4">
      <If when={touchLayout()}><PanelHeading level={1}>{t("policies.panel.policies")}</PanelHeading></If>
      <If when={canEdit()}><TerminalSettings sdk={sdk} t={t} /></If>
      <PanelSection title={t("policies.panel.standing_execution_grants")}>
        <PanelRow><PanelAction label={t("policies.panel.refresh_standing_grants")} disabled={grantsPending()}
          onPress={() => void refreshGrants()} /></PanelRow>
        <If when={!!grantsStatus()}>{() => <PanelStatus message={grantsStatus()} />}</If>
        <If when={grants() !== null}>{() => <View class="gap-2">
          <If when={grants()?.length === 0}><PanelEmpty text={t("policies.panel.no_standing_grants")} /></If>
          <Each of={grants() ?? []} key={(grant) => `${grant.scope}:${grant.fingerprint}:${grant.session_key ?? ""}`}>
            {grant => <View class="gap-1 border-t border-border pt-2">
              <Text class="text-sm font-medium text-foreground">{grant().summary}</Text>
              <Text class="text-sm text-muted-foreground">{grant().tool} · {grant().scope === "always" ? t("policies.panel.always") : t("policies.panel.this_session")}</Text>
              <Text class="text-xs tabular-nums text-muted-foreground">{grant().granted_by ? t("policies.panel.granted_date_by_user", { date: String(new Date(grant().granted_at_ms).toLocaleString(t.locale())), user: String(grant().granted_by) }) : t("policies.panel.granted_date", { date: String(new Date(grant().granted_at_ms).toLocaleString(t.locale())) })}</Text>
              <PanelAction class="self-start" label={t("policies.panel.revoke_standing_grant")} tone="danger" disabled={grantsPending()}
                accessibilityLabel={t("policies.panel.revoke_grant_for_name", { name: String(grant().summary) })} onPress={() => grantConfirmation.set(grant())} />
            </View>}
          </Each>
        </View>}</If>
        <If when={grantConfirmation()}>{grant => <PanelDialog title={t("policies.panel.revoke_name", { name: String(grant().summary) })}
          cancel={{ label: t("policies.panel.cancel_grant_revocation"), run: () => grantConfirmation.set(null) }}
          confirm={{ label: t("policies.panel.confirm_grant_revocation"), tone: "danger", disabled: grantsPending(), run: () => void revokeGrant(grant()) }} />}</If>
      </PanelSection>
      <PanelRow><PanelAction label={t("policies.panel.refresh_policies")} disabled={pending()} onPress={() => void perform()} /></PanelRow>
      <If when={!!status()}>{() => <PanelStatus message={status()} />}</If>
      <If when={policies() !== null}>
        {() => <View class="gap-4">
          <PresetOptions t={t} title={t("policies.panel.execution_tier")} label={t("policies.panel.tier")} copy={tierCopy} presets={policies()?.tiers ?? []}
            current={policies()?.exec_tier ?? ""} canEdit={canEdit()} disabled={!editable()} choose={chooseTier} />
          <If when={tierConfirmation()}>{tier => <PanelDialog title={t("policies.panel.apply_the_full_execution_tier")}
            cancel={{ label: t("policies.panel.cancel_tier_change"), run: () => tierConfirmation.set(null) }}
            confirm={{ label: t("policies.panel.confirm_full_tier"), tone: "danger", disabled: !editable(), run: () => {
              const id = tier().id;
              tierConfirmation.set(null);
              void perform({ exec_tier: id });
            } }}>
            <Text class="text-sm text-muted-foreground">{t("policies.panel.tier_level_approval_prompts_will_be_skipped_for_sessions")}</Text>
          </PanelDialog>}</If>
          <PresetOptions t={t} title={t("policies.panel.usage_mode")} label={t("policies.panel.mode")} copy={modeCopy} presets={policies()?.modes ?? []}
            current={policies()?.mode ?? ""} canEdit={canEdit()} disabled={!editable()}
            choose={mode => void perform({ mode: mode.id })} />
          <If when={!canEdit()}><PanelStatus message={t("policies.panel.only_administrators_can_change_policies")} /></If>
          <If when={canEdit()}>
            <PanelSection title={t("policies.panel.advanced_tool_permissions")} gap="gap-3">
              <If when={!!policies()?.panel_ingress}>
                <PanelRow>
                  <PanelAction label={t("policies.panel.global")} selected={scope() === "global"} disabled={!editable()}
                    onPress={() => scope.set("global")} />
                  <PanelAction label={t("policies.panel.desktop_ipc")} selected={scope() === "desktop_ipc"} disabled={!editable()}
                    onPress={() => scope.set("desktop_ipc")} />
                  <PanelAction label={t("policies.panel.paired_web")} selected={scope() === "gateway_panel"} disabled={!editable()}
                    onPress={() => scope.set("gateway_panel")} />
                </PanelRow>
              </If>
              <If when={ingress()}>{entry => <View class="gap-1">
                <Text class="text-sm text-foreground">{entry().source === "inherited"
                  ? t("policies.panel.source_inherited") : t("policies.panel.source_configured")}</Text>
                <Text class="text-sm text-foreground">{entry().agent_id
                  ? t("policies.panel.default_agent_id", { id: String(entry().agent_id) })
                  : t("policies.panel.global_and_ingress_policies_only")}</Text>
                <Text class="text-sm text-muted-foreground">{t("policies.panel.saved_policy_before_session_tiers_and_role_limits")}</Text>
                <Text class="text-sm text-foreground">{t("policies.panel.effective_default")}: {permissionTitle[entry().effective.default](t)}</Text>
                <Each of={Object.keys(entry().effective.overrides).sort()}>{tool => <Text class="text-sm text-foreground">
                  {tool()}: {permissionTitle[entry().effective.overrides[tool()]](t)}
                </Text>}</Each>
                <PanelAction class="self-start" label={t("policies.panel.inherit_permissions")} selected={!draft()}
                  disabled={!editable()} onPress={() => setDraft(null)} />
              </View>}</If>
              <Text class="text-sm text-foreground">{t("policies.panel.default_tool_permission")}: {defaultPermission()
                ? permissionTitle[defaultPermission()!](t) : t("policies.panel.inherited")}</Text>
              <PanelRow>
                <Each of={[...permissionChoices]}>{choice => <PanelAction label={permissionTitle[choice()](t)} disabled={!editable()}
                  accessibilityLabel={t("policies.panel.default_permission", { permission: String(permissionTitle[choice()](t).toLocaleLowerCase(t.locale())) })} selected={defaultPermission() === choice()}
                  onPress={() => setDraft({ default: choice(), overrides: overrides() })} />}</Each>
              </PanelRow>
              <Each of={draft() ? groups() : []} key={group => group.name}>{group => {
                const setAll = (permission: Permission | null) => setGroupPermission(group().tools.map(tool => tool.name), permission);
                return <View class="gap-2 border-t border-border pt-3">
                  <PanelHeading level={2}>{group().name}</PanelHeading>
                  <PanelRow>
                    <PanelAction label={`${group().name}: ${t("policies.panel.allow_all")}`} disabled={!editable()} onPress={() => setAll("allow")} />
                    <PanelAction label={`${group().name}: ${t("policies.panel.deny_all")}`} disabled={!editable()} onPress={() => setAll("deny")} />
                    <PanelAction label={`${group().name}: ${t("policies.panel.inherit_all")}`} disabled={!editable()} onPress={() => setAll(null)} />
                  </PanelRow>
                  <Each of={group().tools} key={tool => tool.name}>{tool => <View class="gap-1 border-t border-border pt-2">
                    <Text class="text-sm text-foreground">{permissionSummary(tool().name)}</Text>
                    <Text class="text-sm text-muted-foreground">{tool().description}</Text>
                    <PanelRow>
                      <PanelAction label={t("policies.panel.inherit_default")} disabled={!editable()}
                        accessibilityLabel={t("policies.panel.tool_inherit", { tool: String(tool().name) })} selected={!Object.hasOwn(overrides(), tool().name)}
                        onPress={() => setGroupPermission([tool().name], null)} />
                      <Each of={[...permissionChoices]}>{choice => <PanelAction label={permissionTitle[choice()](t)} disabled={!editable()}
                        accessibilityLabel={t("policies.panel.tool_permission", { tool: String(tool().name), permission: String(permissionTitle[choice()](t).toLocaleLowerCase(t.locale())) })} selected={overrides()[tool().name] === choice()}
                        onPress={() => setGroupPermission([tool().name], choice())} />}</Each>
                    </PanelRow>
                  </View>}</Each>
                </View>;
              }}</Each>
              <PanelRow>
                <PanelAction label={t("policies.panel.reset_tool_permissions")} disabled={!editable() || !dirty()} onPress={() => {
                  resetDraft();
                  status.set({ key: "policies.panel.draft_reset_to_the_last_gateway_snapshot", args: undefined });
                }} />
                <PanelAction label={t("policies.panel.save_tool_permissions")} tone="primary" disabled={!editable() || !dirty()} onPress={saveDraft} />
              </PanelRow>
            </PanelSection>
          </If>
        </View>}
      </If>
    </View>
  );
}
