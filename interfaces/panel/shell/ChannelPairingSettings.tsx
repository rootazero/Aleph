import { type Translator, MessageError, messageSignal } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type Request = { code: string; sender_id: string };
type Sender = { sender_id: string; display_name?: string };

export function ChannelPairingSettings(props: { sdk: PanelSdk; channelId: string; t: Translator }) {
  const { t } = props;
  const pending = signal<Request[] | null>(null);
  const approved = signal<Sender[] | null>(null);
  const code = signal("");
  const sender = signal("");
  const busy = signal(false);
  const feedback = messageSignal(t);
  const feedbackError = signal(false);
  // The sender whose approval the confirm dialog asks to revoke.
  const revoking = signal<string | null>(null);
  let active = true;
  cleanup(() => { active = false; });
  const params = () => ({ channel: props.channelId });

  async function readPending() {
    const result = await props.sdk.invoke("channel.pairing.list", params()) as { requests?: Request[] } | null;
    if (!Array.isArray(result?.requests)) throw new MessageError(t, { key: "channels.panel.editor_invalid_pending_requests_from_core", args: undefined });
    if (active) pending.set(result.requests);
  }

  async function readApproved() {
    const result = await props.sdk.invoke("channel.pairing.approved", params()) as { senders?: Sender[] } | null;
    if (!Array.isArray(result?.senders)) throw new MessageError(t, { key: "channels.panel.editor_invalid_approved_senders_from_core", args: undefined });
    if (active) approved.set(result.senders);
  }

  async function run(operation: () => Promise<void>) {
    if (!active || busy()) return;
    busy.set(true);
    feedback.set("");
    feedbackError.set(false);
    try { await operation(); }
    catch (error) {
      if (active) {
        feedback.set((error instanceof MessageError ? error.ref : String(error)));
        feedbackError.set(true);
      }
    }
    finally { if (active) busy.set(false); }
  }

  const refresh = () => run(async () => {
    const results = await Promise.allSettled([readPending(), readApproved()]);
    const rejected = results.find(result => result.status === "rejected");
    if (rejected?.status === "rejected") throw rejected.reason;
  });
  void refresh();

  function change(action: "approve" | "reject" | "revoke", value: string) {
    return run(async () => {
      const fields = action === "revoke" ? { sender_id: value }
        : { code: value, ...(action === "approve" && sender().trim() ? { user_id: sender().trim() } : {}) };
      await props.sdk.invoke(`channel.pairing.${action}`, { ...params(), ...fields, idempotency_key: newIdempotencyKey() });
      if (!active) return;
      if (action === "approve") await Promise.all([readPending(), readApproved()]);
      else if (action === "reject") await readPending();
      else await readApproved();
      if (!active) return;
      if (action === "approve" || (action === "reject" && code() === value)) { code.set(""); sender.set(""); }
      feedback.set({ key: "channels.panel.editor_pairing_change_confirmed", args: undefined });
    });
  }

  return <PanelSection gap="gap-3">
    <PanelHeading level={2}>{t("channels.panel.editor_pairing")}</PanelHeading>
    <Text class="text-sm text-muted-foreground">{t("channels.panel.editor_approve_a_request_to_allow_a_sender_to_use_this_channel")}</Text>
    <PanelAction tone="quiet" class="self-start" disabled={busy()} onPress={() => void refresh()} label={t("channels.panel.editor_refresh_pairing")} />
    <If when={feedback()}><PanelStatus message={feedback()} error={feedbackError()} /></If>
    <PanelHeading level={2}>{t("channels.panel.editor_pending_requests")}</PanelHeading>
    <If when={pending()?.length === 0}><PanelEmpty text={t("channels.panel.editor_no_pending_requests")} /></If>
    <Each of={pending() ?? []} key={request => request.code}>{request =>
      <PanelRow>
        <Text class="text-sm text-foreground">{request().sender_id}</Text>
        <PanelAction disabled={busy()} onPress={() => { code.set(request().code); sender.set(""); }} label={t("channels.panel.editor_use_pairing_code")} />
        <PanelAction disabled={busy()} onPress={() => void change("reject", request().code)} label={t("channels.panel.editor_reject")} />
      </PanelRow>
    }</Each>
    <PanelInput accessibilityLabel={t("channels.panel.editor_pairing_code")} placeholder={t("channels.panel.editor_pairing_code")} value={code()} onChange={({ value }) => code.set(value)} />
    <PanelInput accessibilityLabel={t("channels.panel.editor_aleph_user_id_optional")} placeholder={t("channels.panel.editor_aleph_user_id_optional")} value={sender()} onChange={({ value }) => sender.set(value)} />
    <PanelAction class="self-start" disabled={busy() || !code().trim()} onPress={() => void change("approve", code().trim())} tone="primary" label={t("channels.panel.editor_approve_pairing")} />
    <PanelHeading level={2}>{t("channels.panel.editor_approved_senders")}</PanelHeading>
    <If when={approved()?.length === 0}><PanelEmpty text={t("channels.panel.editor_no_approved_senders")} /></If>
    <Each of={approved() ?? []} key={entry => entry.sender_id}>{entry =>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-sm text-foreground">{entry().display_name || entry().sender_id}</Text>
        <PanelAction tone="danger" disabled={busy()} onPress={() => revoking.set(entry().sender_id)} label={t("channels.panel.editor_revoke")} />
      </View>
    }</Each>
    <If when={revoking()}>{(senderId) =>
      <PanelDialog title={t("channels.panel.editor_revoke_sender")}
        cancel={{ label: t("common.cancel"), run: () => revoking.set(null) }}
        confirm={{ label: t("channels.panel.editor_revoke"), tone: "danger", run: async () => {
          const value = senderId();
          revoking.set(null);
          await change("revoke", value);
        } }}>
        <Text class="text-sm text-muted-foreground">{t("channels.panel.editor_remove_pairing_approval_for_sender_id", { sender_id: String(senderId()) })}</Text>
      </PanelDialog>
    }</If>
  </PanelSection>;
}
