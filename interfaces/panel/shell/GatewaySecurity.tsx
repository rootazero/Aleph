import { cleanup, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { GatewayCredentials } from "./GatewayCredentials";
import {
  configOf, draftOf, GatewaySecurityEditors, SecurityField,
  type SecurityDraft, type SecuritySnapshot,
} from "./GatewaySecurityEditors";
import { SettingsButton, SettingsGroup, SettingsRow } from "./SettingsControls";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const REVISION_CONFLICT = -32031;

export function GatewaySecurity(props: { sdk: PanelSdk }) {
  const draft = signal<SecurityDraft | null>(null);
  const loaded = signal<{ snapshot: SecuritySnapshot; draft: SecurityDraft } | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const confirm = signal(false);
  const status = signal("");
  const errors = signal<Record<string, string>>({});
  let key = 0;
  const nextKey = () => ++key;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && props.sdk.active();
  const blocked = () => pending() || needsRefresh();
  const editingDisabled = () => blocked() || confirm();
  const current = () => draft()!;
  const dirty = () => JSON.stringify(draft()) !== JSON.stringify(loaded()?.draft ?? null);
  const change = (patch: Partial<SecurityDraft>) => {
    if (!draft() || editingDisabled()) return;
    draft.set({ ...current(), ...patch });
    errors.set({});
    status.set("");
  };
  const accessChanged = (saved: SecurityDraft, value: SecurityDraft) => saved.network !== value.network
    || saved.protectOutbound !== value.protectOutbound || saved.allowPrivate !== value.allowPrivate;

  async function perform(save = false) {
    if (!active() || pending()) return;
    const baseline = loaded();
    const data = save && baseline && draft() && !needsRefresh() && dirty()
      ? configOf(current(), baseline.draft, baseline.snapshot) : null;
    if (save && !data) return;
    if (data && Object.keys(data.errors).length) {
      errors.set(data.errors);
      status.set("Check the highlighted security fields.");
      return;
    }
    if (data && baseline && accessChanged(baseline.draft, current()) && !confirm()) {
      confirm.set(true);
      return;
    }

    status.set("");
    confirm.set(false);
    pending.set(true);
    let writeStarted = false;
    let saved = false;
    let restart = false;
    try {
      if (data && baseline) {
        const revision = baseline.snapshot.revision;
        writeStarted = true;
        const reply = await props.sdk.invoke("security_config.update", {
          ...data.config,
          ...(revision ? { expected_revision: revision } : {}),
          ...(Object.keys(data.builtinPii).length ? { builtin_pii: data.builtinPii } : {}),
          idempotency_key: newIdempotencyKey(),
        }) as { needs_restart: boolean };
        saved = true;
        restart = reply.needs_restart;
      }
      if (!active()) return;
      const snapshot = await props.sdk.invoke("security_config.get") as SecuritySnapshot;
      if (!active()) return;
      const next = draftOf(snapshot, nextKey);
      loaded.set({ snapshot, draft: next });
      draft.set(next);
      errors.set({});
      needsRefresh.set(false);
      if (save) status.set(restart ? "Security settings saved. Restart the Gateway to apply all changes." : "Security settings saved.");
    } catch (failure) {
      if (!active()) return;
      if (saved) {
        needsRefresh.set(true);
        status.set(restart
          ? "Security settings saved. Restart the Gateway to apply all changes. Reload to read the current settings."
          : "Security settings saved. Reload to read the current settings.");
      } else if (writeStarted && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        needsRefresh.set(true);
        status.set("Reload security settings to check the save result.");
      } else {
        if (writeStarted && failure instanceof RpcError && failure.code === REVISION_CONFLICT) needsRefresh.set(true);
        status.set((failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  void perform();
  return <View class="gap-4">
    <Text role="header">Security</Text>
    <SettingsRow>
      <SettingsButton label={dirty() ? "Reload security settings and discard draft" : "Refresh security settings"}
        disabled={pending() || confirm()} onPress={() => void perform()} />
    </SettingsRow>
    <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
    <If when={draft() !== null}>{() => <View class="gap-4">
      <SettingsGroup title="Gateway access">
        <Text>Gateway binds to {current().network === "localhost" ? "loopback only" : "all networks"}.</Text>
        <SettingsRow><SettingsButton disabled={editingDisabled()}
          label={current().network === "localhost" ? "Use all networks" : "Use loopback only"}
          onPress={() => change({ network: current().network === "localhost" ? "allnetworks" : "localhost" })} /></SettingsRow>
      </SettingsGroup>
      <SettingsGroup title="Outbound request protection">
        <SettingsRow>
          <SettingsButton disabled={editingDisabled()} label={`${current().protectOutbound ? "Disable" : "Enable"} outbound protection`}
            onPress={() => change({ protectOutbound: !current().protectOutbound })} />
          <SettingsButton disabled={editingDisabled() || !current().protectOutbound}
            label={`${current().allowPrivate ? "Block" : "Allow"} private networks`}
            onPress={() => change({ allowPrivate: !current().allowPrivate })} />
        </SettingsRow>
        <SecurityField label="Maximum redirects" value={current().redirects} disabled={editingDisabled()}
          error={errors()["Maximum redirects"]} change={redirects => change({ redirects })} />
        <SecurityField label="Allowed hosts" value={current().allowed} disabled={editingDisabled()} multiline={true}
          change={allowed => change({ allowed })} />
        <SecurityField label="Blocked hosts" value={current().blocked} disabled={editingDisabled()} multiline={true}
          change={blocked => change({ blocked })} />
      </SettingsGroup>
      <GatewaySecurityEditors draft={current()} disabled={editingDisabled()} errors={errors()} nextKey={nextKey} change={change} />
      <SettingsRow><SettingsButton label="Save security settings" tone="primary" disabled={editingDisabled() || !dirty()}
        onPress={() => void perform(true)} /></SettingsRow>
      <If when={confirm()}>
        <SettingsGroup title="Apply the changes to Gateway access or outbound protection?">
          <SettingsRow>
            <SettingsButton label="Cancel access changes" onPress={() => confirm.set(false)} />
            <SettingsButton label="Confirm access changes" tone="danger" disabled={blocked()} onPress={() => void perform(true)} />
          </SettingsRow>
        </SettingsGroup>
      </If>
      <GatewayCredentials sdk={props.sdk} />
    </View>}</If>
  </View>;
}
