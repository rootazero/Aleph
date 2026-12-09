import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import type { PanelSdk } from "./sdk";

type Request = { code: string; sender_id: string };
type Sender = { sender_id: string; display_name?: string };

export function ChannelPairingSettings(props: { sdk: PanelSdk; channelId: string; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const pending = signal<Request[] | null>(null);
  const approved = signal<Sender[] | null>(null);
  const code = signal("");
  const sender = signal("");
  const busy = signal(false);
  const feedback = signal("");
  const feedbackError = signal(false);
  // The sender whose approval the confirm dialog asks to revoke.
  const revoking = signal<string | null>(null);
  let active = true;
  cleanup(() => { active = false; });
  const params = () => ({ channel: props.channelId });

  async function readPending() {
    const result = await props.sdk.invoke("channel.pairing.list", params()) as { requests?: Request[] } | null;
    if (!Array.isArray(result?.requests)) throw new Error(t("Invalid pending requests from Core.", "Core 返回的待配对列表无效。"));
    if (active) pending.set(result.requests);
  }

  async function readApproved() {
    const result = await props.sdk.invoke("channel.pairing.approved", params()) as { senders?: Sender[] } | null;
    if (!Array.isArray(result?.senders)) throw new Error(t("Invalid approved senders from Core.", "Core 返回的已授权发送者列表无效。"));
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
        feedback.set(String(error));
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
      feedback.set(t("Pairing change confirmed.", "配对变更已确认。"));
    });
  }

  return <PanelSection gap="gap-3">
    <PanelHeading level={2}>{t("Pairing", "配对")}</PanelHeading>
    <Text class="text-sm text-muted-foreground">{t("Approve a request to allow a sender to use this channel.", "批准配对请求后，发送者即可使用此频道。")}</Text>
    <PanelAction tone="quiet" class="self-start" disabled={busy()} onPress={() => void refresh()} label={t("Refresh pairing", "刷新配对")} />
    <If when={feedback()}><PanelStatus message={feedback()} error={feedbackError()} /></If>
    <PanelHeading level={2}>{t("Pending requests", "待批准的请求")}</PanelHeading>
    <If when={pending()?.length === 0}><PanelEmpty text={t("No pending requests.", "没有待批准的请求。")} /></If>
    <Each of={pending() ?? []} key={request => request.code}>{request =>
      <PanelRow>
        <Text class="text-sm text-foreground">{request().sender_id}</Text>
        <PanelAction disabled={busy()} onPress={() => { code.set(request().code); sender.set(""); }} label={t("Use pairing code", "使用此配对码")} />
        <PanelAction disabled={busy()} onPress={() => void change("reject", request().code)} label={t("Reject", "拒绝")} />
      </PanelRow>
    }</Each>
    <PanelInput accessibilityLabel={t("Pairing code", "配对码")} placeholder={t("Pairing code", "配对码")} value={code()} onChange={({ value }) => code.set(value)} />
    <PanelInput accessibilityLabel={t("Aleph user ID (optional)", "Aleph 用户 ID（可选）")} placeholder={t("Aleph user ID (optional)", "Aleph 用户 ID（可选）")} value={sender()} onChange={({ value }) => sender.set(value)} />
    <PanelAction class="self-start" disabled={busy() || !code().trim()} onPress={() => void change("approve", code().trim())} tone="primary" label={t("Approve pairing", "批准配对")} />
    <PanelHeading level={2}>{t("Approved senders", "已授权的发送者")}</PanelHeading>
    <If when={approved()?.length === 0}><PanelEmpty text={t("No approved senders.", "没有已授权的发送者。")} /></If>
    <Each of={approved() ?? []} key={entry => entry.sender_id}>{entry =>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-sm text-foreground">{entry().display_name || entry().sender_id}</Text>
        <PanelAction tone="danger" disabled={busy()} onPress={() => revoking.set(entry().sender_id)} label={t("Revoke", "撤销")} />
      </View>
    }</Each>
    <If when={revoking()}>{(senderId) =>
      <PanelDialog title={t("Revoke sender", "撤销发送者授权")}
        cancel={{ label: t("Cancel", "取消"), run: () => revoking.set(null) }}
        confirm={{ label: t("Revoke", "撤销"), tone: "danger", run: async () => {
          const value = senderId();
          revoking.set(null);
          await change("revoke", value);
        } }}>
        <Text class="text-sm text-muted-foreground">{t(`Remove pairing approval for ${senderId()}?`, `撤销 ${senderId()} 的配对授权？`)}</Text>
      </PanelDialog>
    }</If>
  </PanelSection>;
}
