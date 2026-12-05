import { SettingsButton, SettingsInput } from "./SettingsControls";
import { PANEL_CARD } from "./panelLook";
import { cleanup, signal, Text, View } from "nsh";
import { AlertDialog } from "nsh/base";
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
    try { await operation(); }
    catch (error) { if (active) feedback.set(String(error)); }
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
      if (action === "revoke") {
        const result = await AlertDialog.show({
          title: t("Revoke sender", "撤销发送者授权"),
          description: t(`Remove pairing approval for ${value}?`, `撤销 ${value} 的配对授权？`),
          actions: [
            { id: "cancel", label: t("Cancel", "取消"), role: "cancel" },
            { id: "revoke", label: t("Revoke", "撤销"), role: "destructive" },
          ],
          closeOnEscape: true,
        });
        if (!active || result.action !== "revoke") return;
      }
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

  return <View class={`gap-3 p-4 ${PANEL_CARD}`}>
    <Text role="header" class="text-lg font-semibold text-foreground">{t("Pairing", "配对")}</Text>
    <Text class="text-muted-foreground">{t("Approve a request to allow a sender to use this channel.", "批准配对请求后，发送者即可使用此频道。")}</Text>
    <SettingsButton class="self-start" disabled={busy()} onPress={() => void refresh()} label={t("Refresh pairing", "刷新配对")} />
    <If when={feedback()}><Text accessibilityLiveRegion="polite" class="text-muted-foreground">{feedback()}</Text></If>
    <Text class="font-semibold text-foreground">{t("Pending requests", "待批准的请求")}</Text>
    <If when={pending()?.length === 0}><Text class="text-muted-foreground">{t("No pending requests.", "没有待批准的请求。")}</Text></If>
    <Each of={pending() ?? []} key={request => request.code}>{request =>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-foreground">{request().sender_id}</Text>
        <SettingsButton disabled={busy()} onPress={() => { code.set(request().code); sender.set(""); }} label={t("Use pairing code", "使用此配对码")} />
        <SettingsButton disabled={busy()} onPress={() => void change("reject", request().code)} label={t("Reject", "拒绝")} />
      </View>
    }</Each>
    <SettingsInput accessibilityLabel={t("Pairing code", "配对码")} placeholder={t("Pairing code", "配对码")} value={code()} onChange={({ value }) => code.set(value)} />
    <SettingsInput accessibilityLabel={t("Aleph user ID (optional)", "Aleph 用户 ID（可选）")} placeholder={t("Aleph user ID (optional)", "Aleph 用户 ID（可选）")} value={sender()} onChange={({ value }) => sender.set(value)} />
    <SettingsButton class="self-start" disabled={busy() || !code().trim()} onPress={() => void change("approve", code().trim())} tone="primary" label={t("Approve pairing", "批准配对")} />
    <Text class="font-semibold text-foreground">{t("Approved senders", "已授权的发送者")}</Text>
    <If when={approved()?.length === 0}><Text class="text-muted-foreground">{t("No approved senders.", "没有已授权的发送者。")}</Text></If>
    <Each of={approved() ?? []} key={entry => entry.sender_id}>{entry =>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-foreground">{entry().display_name || entry().sender_id}</Text>
        <SettingsButton disabled={busy()} onPress={() => void change("revoke", entry().sender_id)} label={t("Revoke", "撤销")} />
      </View>
    }</Each>
  </View>;
}
