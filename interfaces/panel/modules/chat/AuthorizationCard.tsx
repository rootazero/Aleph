import { signal, Text, View, type ViewRef } from "nsh";
import type { Translator } from "../../i18n";
import { PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";

export type GuidedAction = "approve" | "refuse" | "delegate" | "verify" | "cancel" | "reapply" | "select_device";
export type Limits = { uses: number; ttl_seconds: number };
export type GuidedApproval = {
  id: string; session_key: string; revision: number; actions: GuidedAction[];
  status: "AwaitingConsent" | "Unknown" | "Denied" | "SelectDevice";
  cancelledChoice?: string;
  devices?: { id: string; device: string; impact: string; enrolled: boolean }[];
  deadline_ms: number | null;
  review?: { impact: string; device: string; desktop: boolean; requester: boolean; operator: boolean };
};

function deviceId(value: unknown) {
  return Array.isArray(value) && value.length === 32 && value.every(n => Number.isInteger(n) && n >= 0 && n <= 255)
    ? value.map(n => n.toString(16).padStart(2, "0")).join("") : null;
}

export function readGuided(card: Record<string, unknown>, id: string, session_key: string): GuidedApproval[] {
  const { revision, status, impact, device, ingress, requester, operator, remaining_ms } = card;
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) return [];
  const offered = Array.isArray(card.actions) ? card.actions : [];
  if (status === "Unknown") return [{ id, session_key, revision, status, deadline_ms: null,
    actions: offered.includes("verify") ? ["verify"] : [] }];
  if (status === "Denied" && card.device_choice === true) {
    return requester === true && typeof impact === "string" && impact.trim() && offered.includes("reapply")
      ? [{ id, session_key, revision, status, deadline_ms: null, cancelledChoice: impact, actions: ["reapply"] }] : [];
  }
  if (typeof remaining_ms !== "number" || !Number.isSafeInteger(remaining_ms) || remaining_ms < 0) return [];
  const deadline_ms = Date.now() + remaining_ms;
  if (status === "SelectDevice" && requester === true && Array.isArray(card.devices)) {
    const devices = card.devices.flatMap(d => {
      const device = deviceId(d?.device);
      return device && typeof d.id === "string" && d.id && typeof d.impact === "string" && typeof d.enrolled === "boolean"
        ? [{ device, id: String(d.id), impact: String(d.impact), enrolled: Boolean(d.enrolled) }] : [];
    });
    const known: GuidedAction[] = ["select_device", "cancel"];
    return devices.length ? [{ id, session_key, revision, status, deadline_ms, devices, actions: known.filter(a => offered.includes(a)) }] : [];
  }
  const fingerprint = deviceId(device);
  if ((status !== "AwaitingConsent" && status !== "Denied") || !fingerprint || typeof impact !== "string" || !impact.trim()
    || typeof requester !== "boolean" || typeof operator !== "boolean" || !(requester || operator)
    || (ingress !== "DesktopIpc" && ingress !== "GatewayPanel")) return [];
  const known: GuidedAction[] = status === "Denied" ? requester ? ["reapply"] : []
    : card.can_decide === true ? ["approve", "refuse", "delegate", "cancel"] : ["cancel"];
  return [{ id, session_key, revision, status, deadline_ms, actions: known.filter(a => offered.includes(a)),
    review: { impact, requester, operator, desktop: ingress === "DesktopIpc", device: fingerprint } }];
}

export function AuthorizationCard(props: {
  t: Translator; entry: GuidedApproval; busy: boolean; verified: boolean; seconds: number | null;
  submit: (action: GuidedAction, limits?: Limits, device?: string) => void;
}) {
  const t = props.t;
  const review = () => props.entry.review;
  const editing = signal(false);
  const uses = signal("1");
  const hours = signal("1");
  let toggle: ViewRef | undefined;
  const limitsValid = () => /^([1-9]|10)$/.test(uses()) && /^([1-9]|1\d|2[0-4])$/.test(hours());
  const disabled = () => props.busy || props.seconds === 0;
  return <PanelSection title={t("approval.panel.review")}>
    <Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.session_value", { value: props.entry.session_key })}</Text>
    <Each of={props.entry.devices ?? []} key={item => item.id}>
      {item => <View class="gap-1">
        <Text class="whitespace-normal text-base text-foreground">{item().impact}</Text>
        <Text class="whitespace-normal text-sm text-foreground">{t("approval.panel.device_id", { value: item().device })}</Text>
        <If when={!item().enrolled}><PanelStatus message={t("approval.panel.connect_help")} /></If>
        <If when={props.entry.actions.includes("select_device")}>
          <PanelAction label={t("approval.panel.choose_device")} accessibilityDescription={item().impact} disabled={disabled()}
            onPress={() => props.submit("select_device", undefined, item().id)} />
        </If>
      </View>}
    </Each>
    <If when={props.entry.cancelledChoice}>
      <Text class="whitespace-normal text-base text-foreground">{props.entry.cancelledChoice}</Text>
      <PanelStatus message={t("approval.panel.refused")} />
    </If>
    <If when={review()}>
      <Text class="whitespace-normal text-base text-foreground">{review()?.impact}</Text>
      <Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.device_id", { value: review()?.device ?? "" })}</Text>
      <Text class="whitespace-normal text-sm text-muted-foreground">{t("approval.panel.requested_via_value", { value: review()?.desktop ? t("approval.panel.local_desktop") : t("approval.panel.paired_panel") })}</Text>
      <Text class="whitespace-normal text-sm text-foreground">{review()?.requester ? review()?.operator ? t("approval.panel.roles_both") : t("approval.panel.role_requester") : t("approval.panel.role_operator")}</Text>
      <PanelStatus message={props.entry.status === "Denied" ? t("approval.panel.refused") : props.entry.actions.includes("approve") ? t("approval.panel.next_step") : t("approval.panel.waiting")} />
      <Text class="whitespace-normal text-sm text-muted-foreground">{props.seconds ? t("approval.panel.expires_in", { seconds: props.seconds }) : t("approval.panel.this_approval_has_expired_refresh_before_deciding")}</Text>
    </If>
    <If when={props.entry.status === "Unknown"}>
      <Text class="whitespace-normal text-sm text-foreground" accessibilityLiveRegion="polite">
        {props.verified ? t("approval.panel.native_operation_verified") : t("approval.panel.unknown_result")}
      </Text>
    </If>
    <View class="flex-row flex-wrap gap-2">
      <If when={props.entry.actions.includes("approve")}><PanelAction tone="primary" disabled={disabled()} label={t("approval.panel.allow_once")} onPress={() => props.submit("approve")} /></If>
      <If when={props.entry.actions.includes("refuse")}><PanelAction disabled={disabled()} tone="danger" label={t("approval.panel.deny")} onPress={() => props.submit("refuse")} /></If>
      <If when={props.entry.actions.includes("cancel")}><PanelAction disabled={disabled()} label={t("approval.panel.cancel_native_authorization")} onPress={() => props.submit("cancel")} /></If>
      <If when={props.entry.actions.includes("reapply")}><PanelAction disabled={disabled()} label={t("approval.panel.reapply")} onPress={() => props.submit("reapply")} /></If>
      <If when={!props.verified && props.entry.actions.includes("verify")}><PanelAction disabled={disabled()} label={t("approval.panel.verify_only")} onPress={() => props.submit("verify")} /></If>
      <If when={props.entry.actions.includes("delegate")}>
        <PanelAction ref={node => { toggle = node; }} expanded={editing()} disabled={disabled()} label={t("approval.panel.delegate")} onPress={() => editing.set(!editing())} />
      </If>
    </View>
    <If when={editing() && props.entry.actions.includes("delegate")}>
      <PanelStatus message={t("approval.panel.limits")} />
      <Text class="text-sm text-foreground">{t("approval.panel.uses")}</Text>
      <PanelInput accessibilityLabel={t("approval.panel.uses")} value={uses()} onChange={({ value }) => uses.set(value)} />
      <Text class="text-sm text-foreground">{t("approval.panel.hours")}</Text>
      <PanelInput accessibilityLabel={t("approval.panel.hours")} value={hours()} onChange={({ value }) => hours.set(value)} />
      <View class="flex-row flex-wrap gap-2">
        <PanelAction label={t("common.cancel")} onPress={() => { editing.set(false); toggle?.focus(); }} />
        <PanelAction disabled={disabled() || !limitsValid()}
          label={t("approval.panel.create")} onPress={() => props.submit("delegate", { uses: Number(uses()), ttl_seconds: Number(hours()) * 3600 })} />
      </View>
    </If>
  </PanelSection>;
}
