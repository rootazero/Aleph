import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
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

export function TelecomApprovals(props: { sdk: PanelSdk }) {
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
      <If when={failed()}><Text class="text-destructive">Could not load Telecom approvals.</Text></If>
      <Each of={rows()} key={(row) => `${row.id}:${row.stage}:${row.expires_at_ms}`}>
        {(row) => <TelecomApproval approval={row()} sdk={props.sdk} onResolved={() => remove(row().id)} />}
      </Each>
    </View>
  );
}

function TelecomApproval(props: { approval: Approval; sdk: PanelSdk; onResolved: () => void }) {
  const review = signal<Review | null>(null);
  const busy = signal(false);
  const failure = signal<string | null>(null);
  let disposed = false;
  const active = () => !disposed && props.sdk.active();
  cleanup(() => { disposed = true; });

  async function read() {
    if (busy() || !active()) return;
    busy.set(true);
    failure.set(null);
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
      if (active()) failure.set("Could not review this approval.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function decide(approve: boolean) {
    const current = review();
    if (!current || busy() || !active()) return;
    if (current.expires_at_ms <= Date.now()) {
      review.set(null);
      failure.set("This approval has expired.");
      return;
    }
    busy.set(true);
    failure.set(null);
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
        failure.set("Could not confirm the decision. Review the pending approval again.");
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <View class="gap-2 rounded-lg border border-border p-3">
      <Text class="font-medium">Telecom approval</Text>
      <Text>{props.approval.stage === "private_read" ? "Private read" : "Disclosure"} · {props.approval.channel === "sms" ? "SMS" : "Voice"}</Text>
      <If when={review()} else={<Text>{props.approval.preview}{props.approval.truncated ? "…" : ""}</Text>}>
        {(value) => (
          <View class="gap-1">
            <Text>Binding {value().binding_ref}</Text>
            <Text>Connection {value().connection_generation}</Text>
            <Text>Caller {value().caller_digest}</Text>
            <Text>Turn {value().turn_id}</Text>
            <Text>Session epoch {value().session_epoch}</Text>
            <Text class="font-mono">{value().body}</Text>
          </View>
        )}
      </If>
      <If when={failure()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={busy()} onPress={() => void read()}><Text>Review full request</Text></Button>
        <Button disabled={busy() || !review()} onPress={() => void decide(true)}><Text>Approve</Text></Button>
        <Button disabled={busy() || !review()} onPress={() => void decide(false)}><Text>Deny</Text></Button>
      </View>
    </View>
  );
}
