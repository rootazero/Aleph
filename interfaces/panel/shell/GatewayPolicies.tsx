import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const permissionChoices = ["allow", "ask", "deny"] as const;
type Permission = typeof permissionChoices[number];
type Preset = { id: string };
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

function normalizedOverrides(permission: Permission | null, draft: Record<string, Permission>) {
  return Object.fromEntries(Object.entries(draft).filter(([, value]) => value !== permission));
}

function canonical(value: unknown) {
  return JSON.stringify(value, Object.keys(value as Record<string, unknown>).sort());
}

export function GatewayPolicies(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const sdk = props.sdk;
  const chinese = () => props.chinese?.() ?? false;
  const policies = signal<Policies | null>(null);
  const groups = signal<Group[]>([]);
  const savedDefault = signal<Permission | null>(null);
  const savedOverrides = signal<Record<string, Permission>>({});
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
  let permissionWrite: { payload: string; key: string } | null = null;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const editable = () => policies()?.default !== undefined && !pending() && !needsRefresh();
  const t = (english: string, chineseText: string) => chinese() ? chineseText : english;
  const dirty = () => defaultPermission() !== savedDefault()
    || canonical(normalizedOverrides(defaultPermission(), overrides()))
      !== canonical(normalizedOverrides(savedDefault(), savedOverrides()));

  function show(reply: Policies) {
    policies.set(reply);
    savedDefault.set(reply.default ?? null);
    savedOverrides.set(reply.overrides ?? {});
    defaultPermission.set(reply.default ?? null);
    overrides.set(reply.overrides ?? {});
    needsRefresh.set(false);
  }

  function reset() {
    defaultPermission.set(savedDefault());
    overrides.set(savedOverrides());
    status.set(t("Draft reset to the last Gateway snapshot.", "已重置为最近一次 Gateway 快照。"));
  }

  function setGroup(group: Group) {
    const permission = defaultPermission();
    if (!permission) return;
    const allAllowed = group.tools.every(tool => (overrides()[tool.name] ?? permission) === "allow");
    const next = { ...overrides() };
    for (const tool of group.tools) next[tool.name] = allAllowed ? "deny" : "allow";
    overrides.set(next);
  }

  function savePermissions() {
    const permission = defaultPermission();
    if (!permission || !dirty()) return;
    void perform({ default: permission, overrides: normalizedOverrides(permission, overrides()) });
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
          if (patch.exec_tier || patch.mode) policies.set(reply);
          else show(reply);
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
        status.set(t(
          "The outcome is unknown. Refresh policies before making another change.",
          "操作结果未知。请先刷新策略，再进行其他修改。",
        ));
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

  function setOverride(tool: string, permission: Permission | null) {
    const next = { ...overrides() };
    if (permission === null) delete next[tool];
    else next[tool] = permission;
    overrides.set(next);
  }

  void perform();
  void refreshGrants();
  return (
    <View class="gap-4">
      <Text role="header">{t("Policies", "策略")}</Text>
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
      <Button disabled={pending()} onPress={() => void perform()}><Text>{t("Refresh policies", "刷新策略")}</Text></Button>
      <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
      <If when={policies() !== null}>
        {() => <View class="gap-4">
          <Text>Execution tier: {policies()?.exec_tier}</Text>
          <Text>Usage mode: {policies()?.mode}</Text>
          <If when={policies()?.default === undefined}>
            <Text>{t("Only administrators can change policies.", "仅管理员可以修改策略。")}</Text>
          </If>
          <If when={policies()?.default !== undefined}>
            {() => <View class="gap-4">
              <Each of={policies()?.tiers ?? []}>{tier => <View class="gap-2">
                <Button disabled={!editable() || tier().id === policies()?.exec_tier} onPress={() => chooseTier(tier())}>
                  <Text>Tier {tier().id}</Text>
                </Button>
              </View>}</Each>
              <If when={tierConfirmation() !== null}>
                {() => <View class="gap-2">
                  <Text>Apply the Full execution tier?</Text>
                  <Button onPress={() => tierConfirmation.set(null)}><Text>Cancel tier change</Text></Button>
                  <Button disabled={!editable()} onPress={() => {
                    const tier = tierConfirmation();
                    tierConfirmation.set(null);
                    if (tier) void perform({ exec_tier: tier.id });
                  }}><Text>Confirm Full tier</Text></Button>
                </View>}
              </If>
              <Each of={policies()?.modes ?? []}>{mode => <Button
                disabled={!editable() || mode().id === policies()?.mode}
                onPress={() => void perform({ mode: mode().id })}><Text>Mode {mode().id}</Text></Button>}</Each>
              <Text>{t("Default tool permission", "默认工具权限")}: {defaultPermission()}</Text>
              <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                onPress={() => defaultPermission.set(choice())}><Text>Default {choice()}</Text></Button>}</Each>
              <Each of={groups()}>{group => <View class="gap-2">
                <Text>{group().name}</Text>
                <Button disabled={!editable()} accessibilityLabel={`${group().name} ${t("group permission", "组权限")}`}
                  onPress={() => setGroup(group())}>
                  <Text>{group().tools.every(tool => (overrides()[tool.name] ?? defaultPermission()) === "allow")
                    ? t("Set group to deny", "全组设为拒绝") : t("Set group to allow", "全组设为允许")}</Text>
                </Button>
                <Each of={group().tools}>{tool => <View class="gap-2">
                  <Text>{tool().name}: {overrides()[tool().name]
                    ?? `${t("inherit", "继承")} (${defaultPermission()})`}</Text>
                  <Text>{tool().description}</Text>
                  <Button disabled={!editable()} onPress={() => setOverride(tool().name, null)}>
                    <Text>{tool().name} inherit</Text>
                  </Button>
                  <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                    onPress={() => setOverride(tool().name, choice())}><Text>{tool().name} {choice()}</Text></Button>}</Each>
                </View>}</Each>
              </View>}</Each>
              <Button disabled={!editable() || !dirty()} onPress={reset}>
                <Text>{t("Reset tool permission draft", "重置工具权限草稿")}</Text>
              </Button>
              <Button disabled={!editable() || !dirty()} onPress={savePermissions}>
                <Text>{t("Save tool permissions", "保存工具权限")}</Text>
              </Button>
            </View>}
          </If>
        </View>}
      </If>
    </View>
  );
}
