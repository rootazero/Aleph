import { messageSignal, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "./sdk";

type Approval = {
  id: string;
  stage: "private_read" | "disclosure";
  channel: "sms" | "voice";
  binding_ref: string;
  connection_generation: number;
  caller_digest: string;
  turn_id: string;
  session_epoch: number;
  expires_at_ms: number;
  preview: string;
  truncated: boolean;
};
type Review = Approval & { body: string; complete: true };

export function TelecomApprovals(props: { t: Translator; sdk: PanelSdk }) {
  const rows = signal<Approval[]>([]);
  const failed = signal(false);
  let polling = false;
  let disposed = false;
  let denied = false;
  let revision = 0;

  async function refresh() {
    if (!props.sdk.active() || disposed || polling || denied) return;
    const requestedRevision = revision;
    polling = true;
    try {
      const result = await props.sdk.invoke("telecom.approval.pending") as { pending?: Approval[] } | null;
      if (disposed || !props.sdk.active() || requestedRevision !== revision) return;
      if (!Array.isArray(result?.pending)) throw new Error();
      rows.set(result.pending);
      failed.set(false);
    } catch (error) {
      if (disposed || !props.sdk.active() || requestedRevision !== revision) return;
      denied = error instanceof RpcError && error.code === -32000;
      rows.set([]);
      failed.set(!denied);
    } finally {
      polling = false;
    }
  }

  void refresh();
  const timer = setInterval(() => void refresh(), 2000);
  cleanup(() => { disposed = true; clearInterval(timer); });

  function remove(id: string) {
    revision += 1;
    rows.update((current) => current.filter((row) => row.id !== id));
    void refresh();
  }

  return (
    <View class="gap-2">
      <If when={failed()}><PanelStatus error message={props.t("approval.panel.could_not_load_telecom_approvals")} /></If>
      <Each of={rows()} key={(row) => `${row.id}:${row.stage}:${row.expires_at_ms}`}>
        {(row) => <TelecomApproval t={props.t} approval={row()} sdk={props.sdk} onResolved={() => remove(row().id)} />}
      </Each>
    </View>
  );
}

function TelecomApproval(props: { t: Translator; approval: Approval; sdk: PanelSdk; onResolved: () => void }) {
  const review = signal<Review | null>(null);
  const busy = signal(false);
  const failure = messageSignal(props.t);
  let disposed = false;
  const active = () => !disposed && props.sdk.active();
  cleanup(() => { disposed = true; });

  async function read() {
    if (busy() || !active()) return;
    busy.set(true);
    failure.set("");
    review.set(null);
    try {
      const { id, stage } = props.approval;
      const answer = await props.sdk.invoke("telecom.approval.review", { id }) as Review | null;
      if (!active()) return;
      if (answer?.id !== id || answer.stage !== stage || answer.complete !== true ||
          typeof answer.body !== "string" || answer.expires_at_ms !== props.approval.expires_at_ms ||
          answer.expires_at_ms <= Date.now()) throw new Error();
      review.set(answer);
    } catch {
      if (active()) failure.set({ key: "approval.panel.could_not_review_this_approval", args: undefined });
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function decide(approve: boolean) {
    const current = review();
    if (!current || busy() || !active()) return;
    if (current.expires_at_ms <= Date.now()) {
      review.set(null);
      failure.set({ key: "approval.panel.this_approval_has_expired", args: undefined });
      return;
    }
    busy.set(true);
    failure.set("");
    try {
      const { id, stage, body } = current;
      const answer = await props.sdk.invoke("telecom.approval.resolve", { id, stage, body, approve }) as
        { ok?: boolean; stage?: Approval["stage"] } | null;
      if (!active()) return;
      if (answer?.ok !== true || answer.stage !== stage) throw new Error();
      props.onResolved();
    } catch {
      if (active()) {
        review.set(null);
        failure.set({ key: "approval.panel.could_not_confirm_the_decision_review_the_pending_approval_again", args: undefined });
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <PanelSection title={props.t("approval.panel.telecom_approval")}>
      <Text class="text-sm text-foreground">{props.approval.stage === "private_read" ? props.t("approval.panel.private_read") : props.t("approval.panel.disclosure")} · {props.approval.channel === "sms" ? props.t("approval.panel.sms") : props.t("approval.panel.voice")}</Text>
      <If when={review()} else={<Text class="text-sm text-foreground">{props.approval.preview}{props.approval.truncated ? "…" : ""}</Text>}>
        {(value) => (
          <View class="gap-1">
            <Text class="text-xs text-muted-foreground">{props.t("approval.panel.binding_value", { value: String(value().binding_ref) })}</Text>
            <Text class="text-xs tabular-nums text-muted-foreground">{props.t("approval.panel.connection_value", { value: String(value().connection_generation) })}</Text>
            <Text class="text-xs text-muted-foreground">{props.t("approval.panel.caller_value", { value: String(value().caller_digest) })}</Text>
            <Text class="text-xs text-muted-foreground">{props.t("approval.panel.turn_value", { value: String(value().turn_id) })}</Text>
            <Text class="text-xs tabular-nums text-muted-foreground">{props.t("approval.panel.session_epoch_value", { value: String(value().session_epoch) })}</Text>
            <Text class="font-mono text-sm text-foreground">{value().body}</Text>
          </View>
        )}
      </If>
      <If when={failure()}>{(message) => <PanelStatus error message={message()} />}</If>
      <PanelRow>
        <PanelAction label={props.t("approval.panel.review_full_request")} disabled={busy()} onPress={() => void read()} />
        <PanelAction tone="primary" label={props.t("approval.panel.approve")} disabled={busy() || !review()} onPress={() => void decide(true)} />
        <PanelAction label={props.t("approval.panel.deny")} disabled={busy() || !review()} onPress={() => void decide(false)} />
      </PanelRow>
    </PanelSection>
  );
}
