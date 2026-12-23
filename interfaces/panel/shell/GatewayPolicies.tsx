import { cleanup, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelRow, PanelSection, PanelStatus, touchLayout } from "../ui";
import { TerminalSettings } from "./TerminalSettings";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const permissionChoices = ["allow", "ask", "deny"] as const;
type Permission = typeof permissionChoices[number];
type Preset = { id: string };
type PresetCopy = { title: string; description: string };
const tierCopy: Record<string, PresetCopy> = {
  ask: { title: "Ask", description: "Ask before tools change files or perform other actions with side effects." },
  auto: { title: "Auto", description: "Run routine actions automatically and ask before destructive actions." },
  full: { title: "Full access", description: "Skip tier-level approval prompts. Mandatory confirmations and sandbox rules still apply." },
};
const modeCopy: Record<string, PresetCopy> = {
  auto: { title: "Auto", description: "Choose a mode for each turn based on the task." },
  chat: { title: "Chat", description: "Prioritize conversation tools and load specialized tools on demand." },
  work: { title: "Work", description: "Use the standard tool set for general tasks." },
  code: { title: "Code", description: "Keep code editing, inspection, and verification tools ready." },
  design: { title: "Design", description: "Keep canvas, browser preview, and artifact tools ready." },
};
const permissionTitle: Record<Permission, string> = { allow: "Allow", ask: "Ask", deny: "Deny" };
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
      const copy = () => Object.hasOwn(props.copy, preset().id) ? props.copy[preset().id] : { title: preset().id, description: "" };
      const current = () => props.current === preset().id;
      const title = () => `${copy().title}${current() ? " · Current" : ""}`;
      return <PanelRow>
        <If when={props.canEdit} else={<Text class="text-sm text-foreground">{title()}</Text>}>
          <PanelAction label={title()} accessibilityLabel={`${props.label} ${copy().title}`}
            selected={current()} disabled={props.disabled || current()} onPress={() => props.choose(preset())} />
        </If>
        <If when={!!copy().description}><Text class="text-sm text-muted-foreground">{copy().description}</Text></If>
      </PanelRow>;
    }}</Each>
  </PanelSection>;
}

export function GatewayPolicies({ sdk, chinese }: { sdk: PanelSdk; chinese?: () => boolean }) {
  const t = (english: string, chineseText: string) => chinese?.() ? chineseText : english;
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
  const grantsStatus = signal("");
  const status = signal("");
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
        throw new Error("The Gateway returned an unreadable standing grant list.");
      }
      if (active()) grants.set(reply.grants as Grant[]);
    } catch (failure) {
      if (active()) grantsStatus.set((failure as Error).message);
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
      if (result?.ok !== true) throw new Error("The Gateway did not confirm grant revocation.");
      const reply = await sdk.invoke("exec.grants.list") as { grants?: unknown };
      if (!Array.isArray(reply?.grants)) throw new Error("Grant was revoked, but the Gateway did not confirm the updated list.");
      if (!active()) return;
      const remaining = reply.grants as Grant[];
      grants.set(remaining);
      if (remaining.some((row) => row.fingerprint === grant.fingerprint && row.scope === grant.scope
        && (grant.scope === "always" || row.session_key === grant.session_key))) {
        grantsStatus.set("The Gateway did not confirm grant revocation. Refresh the list to check its state.");
      } else {
        grantsStatus.set("Standing grant revoked.");
      }
    } catch (failure) {
      if (active()) grantsStatus.set((failure as Error).message);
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
          status.set(t("Policies saved.", "策略已保存。"));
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
        status.set("The outcome is unknown. Refresh policies before making another change.");
      } else {
        status.set((failure as Error).message);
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
    return permission && `${tool}: ${permissionTitle[permission]} (${explicit ? "override" : "inherited"})`;
  }

  void perform();
  void refreshGrants();
  return (
    <View class="gap-4">
      <If when={touchLayout()}><PanelHeading level={1}>{t("Policies", "策略")}</PanelHeading></If>
      <If when={canEdit()}><TerminalSettings sdk={sdk} chinese={chinese} /></If>
      <PanelSection title="Standing execution grants">
        <PanelRow><PanelAction label="Refresh standing grants" disabled={grantsPending()}
          onPress={() => void refreshGrants()} /></PanelRow>
        <If when={!!grantsStatus()}>{() => <PanelStatus message={grantsStatus()} />}</If>
        <If when={grants() !== null}>{() => <View class="gap-2">
          <If when={grants()?.length === 0}><PanelEmpty text="No standing grants." /></If>
          <Each of={grants() ?? []} key={(grant) => `${grant.scope}:${grant.fingerprint}:${grant.session_key ?? ""}`}>
            {grant => <View class="gap-1 border-t border-border pt-2">
              <Text class="text-sm font-medium text-foreground">{grant().summary}</Text>
              <Text class="text-sm text-muted-foreground">{grant().tool} · {grant().scope === "always" ? "Always" : "This session"}</Text>
              <Text class="text-xs tabular-nums text-muted-foreground">Granted {new Date(grant().granted_at_ms).toLocaleString()}{grant().granted_by ? ` by ${grant().granted_by}` : ""}</Text>
              <PanelAction class="self-start" label="Revoke standing grant" tone="danger" disabled={grantsPending()}
                accessibilityLabel={`Revoke grant for ${grant().summary}`} onPress={() => grantConfirmation.set(grant())} />
            </View>}
          </Each>
        </View>}</If>
        <If when={grantConfirmation()}>{grant => <PanelDialog title={`Revoke ${grant().summary}?`}
          cancel={{ label: "Cancel grant revocation", run: () => grantConfirmation.set(null) }}
          confirm={{ label: "Confirm grant revocation", tone: "danger", disabled: grantsPending(), run: () => void revokeGrant(grant()) }} />}</If>
      </PanelSection>
      <PanelRow><PanelAction label={t("Refresh policies", "刷新策略")} disabled={pending()} onPress={() => void perform()} /></PanelRow>
      <If when={!!status()}>{() => <PanelStatus message={status()} />}</If>
      <If when={policies() !== null}>
        {() => <View class="gap-4">
          <PresetOptions title="Execution tier" label="Tier" copy={tierCopy} presets={policies()?.tiers ?? []}
            current={policies()?.exec_tier ?? ""} canEdit={canEdit()} disabled={!editable()} choose={chooseTier} />
          <If when={tierConfirmation()}>{tier => <PanelDialog title="Apply the Full execution tier?"
            cancel={{ label: "Cancel tier change", run: () => tierConfirmation.set(null) }}
            confirm={{ label: "Confirm Full tier", tone: "danger", disabled: !editable(), run: () => {
              const id = tier().id;
              tierConfirmation.set(null);
              void perform({ exec_tier: id });
            } }}>
            <Text class="text-sm text-muted-foreground">Tier-level approval prompts will be skipped for sessions that use this default.</Text>
          </PanelDialog>}</If>
          <PresetOptions title="Usage mode" label="Mode" copy={modeCopy} presets={policies()?.modes ?? []}
            current={policies()?.mode ?? ""} canEdit={canEdit()} disabled={!editable()}
            choose={mode => void perform({ mode: mode.id })} />
          <If when={!canEdit()}><PanelStatus message={t("Only administrators can change policies.", "仅管理员可以修改策略。")} /></If>
          <If when={canEdit()}>
            <PanelSection title="Advanced tool permissions" gap="gap-3">
              <If when={!!policies()?.panel_ingress}>
                <PanelRow>
                  <PanelAction label={t("Global", "全局")} selected={scope() === "global"} disabled={!editable()}
                    onPress={() => scope.set("global")} />
                  <PanelAction label={t("Desktop IPC", "桌面 IPC")} selected={scope() === "desktop_ipc"} disabled={!editable()}
                    onPress={() => scope.set("desktop_ipc")} />
                  <PanelAction label={t("Paired Web", "已配对 Web")} selected={scope() === "gateway_panel"} disabled={!editable()}
                    onPress={() => scope.set("gateway_panel")} />
                </PanelRow>
              </If>
              <If when={ingress()}>{entry => <View class="gap-1">
                <Text class="text-sm text-foreground">{entry().source === "inherited"
                  ? t("Source: Inherited", "来源：继承") : t("Source: Configured", "来源：入口配置")}</Text>
                <Text class="text-sm text-foreground">{entry().agent_id
                  ? t(`Default agent: ${entry().agent_id}`, `默认智能体：${entry().agent_id}`)
                  : t("Global and ingress policies only", "仅全局和入口策略")}</Text>
                <Text class="text-sm text-muted-foreground">{t("Saved policy before session tiers and role limits.", "已保存的策略，尚未计入会话档位与角色限制。")}</Text>
                <Text class="text-sm text-foreground">{t("Effective default", "有效默认值")}: {permissionTitle[entry().effective.default]}</Text>
                <Each of={Object.keys(entry().effective.overrides).sort()}>{tool => <Text class="text-sm text-foreground">
                  {tool()}: {permissionTitle[entry().effective.overrides[tool()]]}
                </Text>}</Each>
                <PanelAction class="self-start" label={t("Inherit permissions", "继承权限")} selected={!draft()}
                  disabled={!editable()} onPress={() => setDraft(null)} />
              </View>}</If>
              <Text class="text-sm text-foreground">{t("Default tool permission", "默认工具权限")}: {defaultPermission()
                ? permissionTitle[defaultPermission()!] : t("Inherited", "继承")}</Text>
              <PanelRow>
                <Each of={[...permissionChoices]}>{choice => <PanelAction label={permissionTitle[choice()]} disabled={!editable()}
                  accessibilityLabel={`Default ${choice()}`} selected={defaultPermission() === choice()}
                  onPress={() => setDraft({ default: choice(), overrides: overrides() })} />}</Each>
              </PanelRow>
              <Each of={draft() ? groups() : []} key={group => group.name}>{group => {
                const setAll = (permission: Permission | null) => setGroupPermission(group().tools.map(tool => tool.name), permission);
                return <View class="gap-2 border-t border-border pt-3">
                  <PanelHeading level={2}>{group().name}</PanelHeading>
                  <PanelRow>
                    <PanelAction label={`${group().name}: ${t("Allow all", "全组设为允许")}`} disabled={!editable()} onPress={() => setAll("allow")} />
                    <PanelAction label={`${group().name}: ${t("Deny all", "全组设为拒绝")}`} disabled={!editable()} onPress={() => setAll("deny")} />
                    <PanelAction label={`${group().name}: ${t("Inherit all", "全组继承默认值")}`} disabled={!editable()} onPress={() => setAll(null)} />
                  </PanelRow>
                  <Each of={group().tools} key={tool => tool.name}>{tool => <View class="gap-1 border-t border-border pt-2">
                    <Text class="text-sm text-foreground">{permissionSummary(tool().name)}</Text>
                    <Text class="text-sm text-muted-foreground">{tool().description}</Text>
                    <PanelRow>
                      <PanelAction label={t("Inherit default", "继承默认值")} disabled={!editable()}
                        accessibilityLabel={`${tool().name} inherit`} selected={!Object.hasOwn(overrides(), tool().name)}
                        onPress={() => setGroupPermission([tool().name], null)} />
                      <Each of={[...permissionChoices]}>{choice => <PanelAction label={permissionTitle[choice()]} disabled={!editable()}
                        accessibilityLabel={`${tool().name} ${choice()}`} selected={overrides()[tool().name] === choice()}
                        onPress={() => setGroupPermission([tool().name], choice())} />}</Each>
                    </PanelRow>
                  </View>}</Each>
                </View>;
              }}</Each>
              <PanelRow>
                <PanelAction label={t("Reset tool permissions", "重置工具权限草稿")} disabled={!editable() || !dirty()} onPress={() => {
                  resetDraft();
                  status.set(t("Draft reset to the last Gateway snapshot.", "已重置为最近一次 Gateway 快照。"));
                }} />
                <PanelAction label={t("Save tool permissions", "保存工具权限")} tone="primary" disabled={!editable() || !dirty()} onPress={saveDraft} />
              </PanelRow>
            </PanelSection>
          </If>
        </View>}
      </If>
    </View>
  );
}
