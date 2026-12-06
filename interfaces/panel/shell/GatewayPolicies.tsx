import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { SettingsButton, SettingsGroup, SettingsRow } from "./SettingsControls";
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
  chat: { title: "Chat", description: "Prioritize conversation tools and load specialized tools on demand." },
  work: { title: "Work", description: "Use the standard tool set for general tasks." },
  code: { title: "Code", description: "Keep code editing, inspection, and verification tools ready." },
  design: { title: "Design", description: "Keep canvas, browser preview, and artifact tools ready." },
};
const permissionTitle: Record<Permission, string> = { allow: "Allow", ask: "Ask", deny: "Deny" };
type Policies = {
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
type Patch = Partial<Pick<Policies, "exec_tier" | "mode" | "default" | "overrides">>;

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
  return <SettingsGroup title={props.title}>
    <Each of={props.presets} key={(preset) => preset.id}>{preset => {
      const copy = () => Object.hasOwn(props.copy, preset().id) ? props.copy[preset().id] : { title: preset().id, description: "" };
      const current = () => props.current === preset().id;
      const title = () => `${copy().title}${current() ? " · Current" : ""}`;
      return <SettingsRow>
        <If when={props.canEdit} else={<Text>{title()}</Text>}>
          <Button class="rounded border border-border px-2 py-1 disabled:opacity-50" accessibilityLabel={`${props.label} ${copy().title}`}
            accessibilityState={{ selected: current() }} disabled={props.disabled || current()}
            onPress={() => props.choose(preset())}><Text>{title()}</Text></Button>
        </If>
        <If when={!!copy().description}><Text class="text-muted-foreground">{copy().description}</Text></If>
      </SettingsRow>;
    }}</Each>
  </SettingsGroup>;
}

export function GatewayPolicies({ sdk }: { sdk: PanelSdk }) {
  const policies = signal<Policies | null>(null);
  const groups = signal<Group[]>([]);
  const defaultPermission = signal<Permission | null>(null);
  const overrides = signal<Record<string, Permission>>({});
  const pending = signal(false);
  const needsRefresh = signal(false);
  const tierConfirmation = signal<Preset | null>(null);
  const grants = signal<Grant[] | null>(null);
  const grantConfirmation = signal<Grant | null>(null);
  const grantsPending = signal(false);
  const grantsStatus = signal("");
  const status = signal("");
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const canEdit = () => policies()?.default !== undefined;
  const editable = () => canEdit() && !pending() && !needsRefresh();
  const dirty = () => {
    const saved = policies();
    if (!saved || saved.default === undefined) return false;
    const storedOverrides = saved.overrides ?? {};
    const draft = Object.entries(overrides());
    return saved.default !== defaultPermission() || draft.length !== Object.keys(storedOverrides).length
      || draft.some(([tool, permission]) => storedOverrides[tool] !== permission);
  };

  function resetDraft() {
    defaultPermission.set(policies()?.default ?? null);
    overrides.set(policies()?.overrides ?? {});
  }

  function show(reply: Policies) {
    policies.set(reply);
    resetDraft();
    needsRefresh.set(false);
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
        const reply = await sdk.invoke("config.update_tool_permissions", {
          ...patch, idempotency_key: newIdempotencyKey(),
        }) as Policies;
        if (active()) {
          if ((patch.exec_tier || patch.mode) && dirty()) policies.set(reply);
          else show(reply);
          status.set("Policies saved.");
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
    overrides.set(next);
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
      <Text role="header">Policies</Text>
      <View class="gap-2">
        <Text role="header">Standing execution grants</Text>
        <Button disabled={grantsPending()} onPress={() => void refreshGrants()}><Text>Refresh standing grants</Text></Button>
        <If when={!!grantsStatus()}>{() => <Text accessibilityLiveRegion="polite">{grantsStatus()}</Text>}</If>
        <If when={grants() !== null}>{() => <View class="gap-2">
          <If when={grants()?.length === 0}><Text>No standing grants.</Text></If>
          <Each of={grants() ?? []} key={(grant) => `${grant.scope}:${grant.fingerprint}:${grant.session_key ?? ""}`}>
            {grant => <View class="rounded border border-border gap-2 p-3">
              <Text>{grant().summary}</Text>
              <Text>{grant().tool} · {grant().scope === "always" ? "Always" : "This session"}</Text>
              <Text>Granted {new Date(grant().granted_at_ms).toLocaleString()}{grant().granted_by ? ` by ${grant().granted_by}` : ""}</Text>
              <Button disabled={grantsPending()} accessibilityLabel={`Revoke grant for ${grant().summary}`}
                onPress={() => grantConfirmation.set(grant())}><Text>Revoke standing grant</Text></Button>
            </View>}
          </Each>
        </View>}</If>
        <If when={grantConfirmation() !== null}>{() => <View class="gap-2">
          <Text>Revoke {grantConfirmation()?.summary}?</Text>
          <Button disabled={grantsPending()} onPress={() => grantConfirmation.set(null)}><Text>Cancel grant revocation</Text></Button>
          <Button disabled={grantsPending()} accessibilityLabel="Confirm grant revocation"
            onPress={() => { const grant = grantConfirmation(); if (grant) void revokeGrant(grant); }}>
            <Text>Confirm grant revocation</Text>
          </Button>
        </View>}</If>
      </View>
      <Button disabled={pending()} onPress={() => void perform()}><Text>Refresh policies</Text></Button>
      <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
      <If when={policies() !== null}>
        {() => <View class="gap-4">
          <PresetOptions title="Execution tier" label="Tier" copy={tierCopy} presets={policies()?.tiers ?? []}
            current={policies()?.exec_tier ?? ""} canEdit={canEdit()} disabled={!editable()} choose={chooseTier} />
          <If when={tierConfirmation() !== null}>
            <SettingsGroup title="Apply the Full execution tier?">
              <Text>Tier-level approval prompts will be skipped for sessions that use this default.</Text>
              <SettingsRow>
                <SettingsButton label="Cancel tier change" onPress={() => tierConfirmation.set(null)} />
                <SettingsButton label="Confirm Full tier" tone="danger" disabled={!editable()} onPress={() => {
                  const tier = tierConfirmation();
                  tierConfirmation.set(null);
                  if (tier) void perform({ exec_tier: tier.id });
                }} />
              </SettingsRow>
            </SettingsGroup>
          </If>
          <PresetOptions title="Usage mode" label="Mode" copy={modeCopy} presets={policies()?.modes ?? []}
            current={policies()?.mode ?? ""} canEdit={canEdit()} disabled={!editable()}
            choose={mode => void perform({ mode: mode.id })} />
          <If when={!canEdit()}><Text>Only administrators can change policies.</Text></If>
          <If when={canEdit()}>
            <SettingsGroup title="Advanced tool permissions" gap="gap-3">
              <Text>Default tool permission: {permissionTitle[defaultPermission() ?? "ask"]}</Text>
              <SettingsRow>
                <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                  accessibilityLabel={`Default ${choice()}`} accessibilityState={{ selected: defaultPermission() === choice() }}
                  onPress={() => defaultPermission.set(choice())}><Text>{permissionTitle[choice()]}</Text></Button>}</Each>
              </SettingsRow>
              <Each of={groups()} key={group => group.name}>{group => {
                const setAll = (permission: Permission | null) => setGroupPermission(group().tools.map(tool => tool.name), permission);
                return <SettingsGroup title={group().name}>
                  <SettingsRow>
                    <SettingsButton label={`${group().name}: Allow all`} disabled={!editable()} onPress={() => setAll("allow")} />
                    <SettingsButton label={`${group().name}: Deny all`} disabled={!editable()} onPress={() => setAll("deny")} />
                    <SettingsButton label={`${group().name}: Inherit all`} disabled={!editable()} onPress={() => setAll(null)} />
                  </SettingsRow>
                  <Each of={group().tools} key={tool => tool.name}>{tool => <View class="gap-1 border-t border-border pt-2">
                    <Text>{permissionSummary(tool().name)}</Text>
                    <Text class="text-muted-foreground">{tool().description}</Text>
                    <SettingsRow>
                      <Button disabled={!editable()} accessibilityLabel={`${tool().name} inherit`}
                        accessibilityState={{ selected: !Object.hasOwn(overrides(), tool().name) }}
                        onPress={() => setGroupPermission([tool().name], null)}><Text>Inherit default</Text></Button>
                      <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                        accessibilityLabel={`${tool().name} ${choice()}`}
                        accessibilityState={{ selected: overrides()[tool().name] === choice() }}
                        onPress={() => setGroupPermission([tool().name], choice())}><Text>{permissionTitle[choice()]}</Text></Button>}</Each>
                    </SettingsRow>
                  </View>}</Each>
                </SettingsGroup>;
              }}</Each>
              <SettingsRow>
                <SettingsButton label="Reset tool permissions" disabled={!editable() || !dirty()} onPress={resetDraft} />
                <SettingsButton label="Save tool permissions" tone="primary" disabled={!editable() || !dirty()} onPress={() => {
                  const permission = defaultPermission();
                  if (permission && dirty()) void perform({ default: permission, overrides: overrides() });
                }} />
              </SettingsRow>
            </SettingsGroup>
          </If>
        </View>}
      </If>
    </View>
  );
}
