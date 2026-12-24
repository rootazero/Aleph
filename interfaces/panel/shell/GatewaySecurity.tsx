import { messageSignal, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelDialog, PanelHeading, PanelRow, PanelSection, PanelStatus, touchLayout } from "../ui";
import { GatewayCredentials } from "./GatewayCredentials";
import {
  configOf, draftOf, GatewaySecurityEditors, SecurityField,
  type SecurityDraft, type SecuritySnapshot,
} from "./GatewaySecurityEditors";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const REVISION_CONFLICT = -32031;

export function GatewaySecurity(props: { sdk: PanelSdk; t: Translator }) {
  const { t } = props;
  const draft = signal<SecurityDraft | null>(null);
  const loaded = signal<{ snapshot: SecuritySnapshot; draft: SecurityDraft } | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const confirm = signal(false);
  const status = messageSignal(t);
  const errors = signal<Record<string, (t: Translator) => string>>({});
  let key = 0;
  const nextKey = () => ++key;
  let mounted = true;
  let securityWrite: { payload: string; key: string } | null = null;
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
  function resetDraft() {
    const baseline = loaded();
    if (!baseline || editingDisabled()) return;
    draft.set(baseline.draft);
    errors.set({});
    status.set({ key: "security.panel.draft_reset_to_the_last_gateway_snapshot", args: undefined });
  }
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
      status.set({ key: "security.panel.check_the_highlighted_security_fields", args: undefined });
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
        const request = {
          ...data.config,
          ...(revision ? { expected_revision: revision } : {}),
          ...(Object.keys(data.builtinPii).length ? { builtin_pii: data.builtinPii } : {}),
        };
        const payload = JSON.stringify(request);
        if (securityWrite?.payload !== payload) {
          securityWrite = { payload, key: newIdempotencyKey() };
        }
        writeStarted = true;
        const reply = await props.sdk.invoke("security_config.update", {
          ...request, idempotency_key: securityWrite.key,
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
      securityWrite = null;
      if (save) status.set(restart
        ? { key: "security.panel.security_settings_saved_restart_the_gateway_to_apply_all_changes", args: undefined }
        : { key: "security.panel.security_settings_saved", args: undefined });
    } catch (failure) {
      if (!active()) return;
      if (saved) {
        needsRefresh.set(true);
        status.set(restart
          ? { key: "security.panel.security_settings_saved_restart_the_gateway_to_apply_all_changes_reload", args: undefined }
          : { key: "security.panel.security_settings_saved_reload_to_read_the_current_settings", args: undefined });
      } else if (writeStarted && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        needsRefresh.set(true);
        status.set({ key: "security.panel.reload_security_settings_to_check_the_save_result", args: undefined });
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
    <If when={touchLayout()}><PanelHeading level={1}>{t("security.panel.security")}</PanelHeading></If>
    <PanelRow>
      <PanelAction label={dirty() ? t("security.panel.reload_security_settings_and_discard_draft")
        : t("security.panel.refresh_security_settings")}
        disabled={pending() || confirm()} onPress={() => void perform()} />
    </PanelRow>
    <If when={!!status()}>{() => <PanelStatus message={status()} />}</If>
    <If when={draft() !== null}>{() => <View class="gap-4">
      <PanelSection title={t("security.panel.gateway_access")}>
        <Text class="text-sm text-foreground">{current().network === "localhost"
          ? t("security.panel.gateway_loopback") : t("security.panel.gateway_all_networks")}</Text>
        <PanelRow><PanelAction disabled={editingDisabled()}
          label={current().network === "localhost" ? t("security.panel.use_all_networks") : t("security.panel.use_loopback_only")}
          onPress={() => change({ network: current().network === "localhost" ? "allnetworks" : "localhost" })} /></PanelRow>
      </PanelSection>
      <PanelSection title={t("security.panel.outbound_request_protection")}>
        <PanelRow>
          <PanelAction disabled={editingDisabled()} label={current().protectOutbound ? t("security.panel.disable_outbound_protection") : t("security.panel.enable_outbound_protection")}
            onPress={() => change({ protectOutbound: !current().protectOutbound })} />
          <PanelAction disabled={editingDisabled() || !current().protectOutbound}
            label={current().allowPrivate ? t("security.panel.block_private_networks") : t("security.panel.allow_private_networks")}
            onPress={() => change({ allowPrivate: !current().allowPrivate })} />
        </PanelRow>
        <SecurityField label={t("security.panel.maximum_redirects")} value={current().redirects} disabled={editingDisabled()}
          error={errors().redirects?.(t)} change={redirects => change({ redirects })} />
        <SecurityField label={t("security.panel.allowed_hosts")} value={current().allowed} disabled={editingDisabled()} multiline={true}
          change={allowed => change({ allowed })} />
        <SecurityField label={t("security.panel.blocked_hosts")} value={current().blocked} disabled={editingDisabled()} multiline={true}
          change={blocked => change({ blocked })} />
      </PanelSection>
      <GatewaySecurityEditors t={t} draft={current()} disabled={editingDisabled()} errors={errors()} nextKey={nextKey} change={change} />
      <PanelRow>
        <PanelAction label={t("security.panel.reset_security_draft")} disabled={editingDisabled() || !dirty()}
          onPress={resetDraft} />
        <PanelAction label={t("security.panel.save_security_settings")} tone="primary" disabled={editingDisabled() || !dirty()}
          onPress={() => void perform(true)} />
      </PanelRow>
      <If when={confirm()}>
        <PanelDialog title={t("security.panel.apply_the_changes_to_gateway_access_or_outbound_protection")}
          cancel={{ label: t("security.panel.cancel_access_changes"), run: () => confirm.set(false) }}
          confirm={{ label: t("security.panel.confirm_access_changes"), tone: "danger", disabled: blocked(), run: () => perform(true) }} />
      </If>
      <GatewayCredentials sdk={props.sdk} t={t} />
    </View>}</If>
  </View>;
}
