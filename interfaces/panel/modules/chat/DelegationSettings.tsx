import { effect, signal, untracked, Text, View, type ViewRef } from "nsh";
import type { Translator } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelStatus } from "../../ui";

type Details = { device?: string; impact?: string | null };
type RecordState = "active" | "expired" | "consumed" | "revoked";
type History = Details & { id: string; issued_at_ms: number; used: number; state: RecordState; revoked_at_ms: number | null };
function validDetails(detail: Details) {
  return (detail.device === undefined || typeof detail.device === "string") && (detail.impact == null || typeof detail.impact === "string");
}
type Grant = Details & { id: string; scope: string; remaining: number; expires_at_ms: number };

export function DelegationSettings(props: { t: Translator; sdk: PanelSdk; revision: number }) {
  const t = props.t;
  const grants = signal<Grant[] | null>(null);
  const history = signal<History[]>([]);
  const status = (state: RecordState) => state === "active" ? t("approval.panel.active_grant") : state === "revoked" ? t("approval.panel.revoked")
    : state === "consumed" ? t("approval.panel.consumed") : t("approval.panel.expired_grant");
  const busy = signal(false);
  const failed = signal(false);
  let trigger: ViewRef | undefined;
  async function load(revoke?: Grant) {
    if (busy() || !props.sdk.active() || (revoke && !grants()?.includes(revoke))) return;
    busy.set(true);
    failed.set(false);
    try {
      if (revoke) {
        const result = await props.sdk.invoke("exec.native.delegations.revoke", { guided_version: 1, id: revoke.id }) as { ok?: boolean };
        if (result?.ok !== true) throw new Error("Revoke rejected");
      }
      const result = await props.sdk.invoke("exec.native.delegations.list", { guided_version: 1 }) as { delegations?: Grant[]; history?: History[] };
      if (!Array.isArray(result?.delegations) || !result.delegations.every(g => typeof g?.id === "string"
        && typeof g.scope === "string" && Number.isSafeInteger(g.remaining) && Number.isSafeInteger(g.expires_at_ms))) throw new Error("Invalid delegations");
      const records = result.history ?? [];
      if (!result.delegations.every(validDetails) || !Array.isArray(records) || !records.every(item => typeof item?.id === "string" && validDetails(item)
        && ["active", "revoked", "expired", "consumed"].includes(item.state) && Number.isSafeInteger(item.issued_at_ms)
        && (item.revoked_at_ms === null || Number.isSafeInteger(item.revoked_at_ms)) && Number.isSafeInteger(item.used))) throw new Error("Invalid history");
      history.set(records);
      grants.set(result.delegations);
    } catch {
      grants.set(null);
      failed.set(true);
    } finally {
      busy.set(false);
      if (revoke) requestAnimationFrame(() => trigger?.focus());
    }
  }
  effect(() => {
    props.revision;
    untracked(() => { if (grants()) void load(); });
  });
  return <View class="gap-1">
    <PanelAction ref={node => { trigger = node; }} disabled={busy()} expanded={grants() !== null} label={t("approval.panel.delegations")}
      onPress={() => grants() ? grants.set(null) : void load()} />
    <If when={failed()}><PanelStatus error message={t("approval.panel.could_not_confirm_execution_approvals")} /></If>
    <If when={grants()?.length === 0}><PanelStatus message={t("approval.panel.no_grants")} /></If>
    <Each of={grants() ?? []} key={grant => grant.id}>
      {grant => <View class="gap-1">
        <If when={grant().impact}><Text class="whitespace-normal text-base text-foreground">{grant().impact}</Text></If>
        <If when={grant().device}><Text class="whitespace-normal text-sm text-foreground">{t("approval.panel.device_id", { value: grant().device ?? "" })}</Text></If>
        <Text class="whitespace-normal text-sm text-foreground">{t("approval.panel.scope_id", { value: grant().scope })}</Text>
        <Text class="text-sm text-foreground">{t("approval.panel.remaining", { value: String(grant().remaining) })}</Text>
        <Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.expires", { value: new Date(grant().expires_at_ms).toLocaleString() })}</Text>
        <PanelAction tone="danger" accessibilityDescription={grant().scope} disabled={busy()} label={t("approval.panel.revoke")} onPress={() => void load(grant())} />
      </View>}
    </Each>
    <If when={grants() && history().length > 0}>
      <Text class="text-base text-foreground">{t("approval.panel.history")}</Text>
      <Each of={history()} key={item => item.id}>
        {item => <View class="gap-1">
          <Text class="whitespace-normal text-sm text-foreground">{item().impact}</Text>
          <Text class="whitespace-normal text-sm text-foreground">{t("approval.panel.device_id", { value: item().device ?? "" })}</Text>
          <Text class="whitespace-normal text-sm text-foreground">{status(item().state)}</Text>
          <Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.audit", { date: new Date(item().issued_at_ms).toLocaleString(), uses: String(item().used) })}</Text>
          <If when={item().revoked_at_ms !== null}><Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.revoked_date", { date: new Date(item().revoked_at_ms!).toLocaleString() })}</Text></If>
        </View>}
      </Each>
    </If>
  </View>;
}
