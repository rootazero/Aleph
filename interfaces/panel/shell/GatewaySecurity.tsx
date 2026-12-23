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

export function GatewaySecurity(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const t = (english: string, chineseText: string) => props.chinese?.() ? chineseText : english;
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
    status.set(t("Draft reset to the last Gateway snapshot.", "已重置为最近一次 Gateway 快照。"));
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
        ? t("Security settings saved. Restart the Gateway to apply all changes.", "安全设置已保存。重启 Gateway 后全部更改生效。")
        : t("Security settings saved.", "安全设置已保存。"));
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
    <If when={touchLayout()}><PanelHeading level={1}>{t("Security", "安全")}</PanelHeading></If>
    <PanelRow>
      <PanelAction label={dirty() ? t("Reload security settings and discard draft", "重新载入安全设置并放弃草稿")
        : t("Refresh security settings", "刷新安全设置")}
        disabled={pending() || confirm()} onPress={() => void perform()} />
    </PanelRow>
    <If when={!!status()}>{() => <PanelStatus message={status()} />}</If>
    <If when={draft() !== null}>{() => <View class="gap-4">
      <PanelSection title={t("Gateway access", "Gateway 访问")}>
        <Text class="text-sm text-foreground">{t("Gateway binds to", "Gateway 绑定到")} {current().network === "localhost"
          ? t("loopback only", "仅回环地址") : t("all networks", "所有网络")}.</Text>
        <PanelRow><PanelAction disabled={editingDisabled()}
          label={current().network === "localhost" ? "Use all networks" : "Use loopback only"}
          onPress={() => change({ network: current().network === "localhost" ? "allnetworks" : "localhost" })} /></PanelRow>
      </PanelSection>
      <PanelSection title={t("Outbound request protection", "出站请求保护")}>
        <PanelRow>
          <PanelAction disabled={editingDisabled()} label={`${current().protectOutbound ? "Disable" : "Enable"} outbound protection`}
            onPress={() => change({ protectOutbound: !current().protectOutbound })} />
          <PanelAction disabled={editingDisabled() || !current().protectOutbound}
            label={`${current().allowPrivate ? "Block" : "Allow"} private networks`}
            onPress={() => change({ allowPrivate: !current().allowPrivate })} />
        </PanelRow>
        <SecurityField label="Maximum redirects" value={current().redirects} disabled={editingDisabled()}
          error={errors()["Maximum redirects"]} change={redirects => change({ redirects })} />
        <SecurityField label="Allowed hosts" value={current().allowed} disabled={editingDisabled()} multiline={true}
          change={allowed => change({ allowed })} />
        <SecurityField label="Blocked hosts" value={current().blocked} disabled={editingDisabled()} multiline={true}
          change={blocked => change({ blocked })} />
      </PanelSection>
      <GatewaySecurityEditors t={t} draft={current()} disabled={editingDisabled()} errors={errors()} nextKey={nextKey} change={change} />
      <PanelRow>
        <PanelAction label={t("Reset security draft", "重置安全设置草稿")} disabled={editingDisabled() || !dirty()}
          onPress={resetDraft} />
        <PanelAction label={t("Save security settings", "保存安全设置")} tone="primary" disabled={editingDisabled() || !dirty()}
          onPress={() => void perform(true)} />
      </PanelRow>
      <If when={confirm()}>
        <PanelDialog title="Apply the changes to Gateway access or outbound protection?"
          cancel={{ label: "Cancel access changes", run: () => confirm.set(false) }}
          confirm={{ label: "Confirm access changes", tone: "danger", disabled: blocked(), run: () => perform(true) }} />
      </If>
      <GatewayCredentials sdk={props.sdk} />
    </View>}</If>
  </View>;
}
