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
  const editable = () => policies()?.default !== undefined && !pending() && !needsRefresh();

  function show(reply: Policies) {
    policies.set(reply);
    defaultPermission.set(reply.default ?? null);
    overrides.set(reply.overrides ?? {});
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
          if (patch.exec_tier || patch.mode) policies.set(reply);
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
          <Text>Execution tier: {policies()?.exec_tier}</Text>
          <Text>Usage mode: {policies()?.mode}</Text>
          <If when={policies()?.default === undefined}>
            <Text>Only administrators can change policies.</Text>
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
              <Text>Default tool permission: {defaultPermission()}</Text>
              <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                onPress={() => defaultPermission.set(choice())}><Text>Default {choice()}</Text></Button>}</Each>
              <Each of={groups()}>{group => <View class="gap-2">
                <Text>{group().name}</Text>
                <Each of={group().tools}>{tool => <View class="gap-2">
                  <Text>{tool().name}: {overrides()[tool().name] ?? "inherit"}</Text>
                  <Text>{tool().description}</Text>
                  <Button disabled={!editable()} onPress={() => setOverride(tool().name, null)}>
                    <Text>{tool().name} inherit</Text>
                  </Button>
                  <Each of={[...permissionChoices]}>{choice => <Button disabled={!editable()}
                    onPress={() => setOverride(tool().name, choice())}><Text>{tool().name} {choice()}</Text></Button>}</Each>
                </View>}</Each>
              </View>}</Each>
              <Button disabled={!editable()} onPress={() => {
                const permission = defaultPermission();
                if (permission) void perform({ default: permission, overrides: overrides() });
              }}><Text>Save tool permissions</Text></Button>
            </View>}
          </If>
        </View>}
      </If>
    </View>
  );
}
