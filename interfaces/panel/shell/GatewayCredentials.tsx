import { MessageError, messageSignal, type Translator } from "../i18n";
import { cleanup, Clipboard, Image, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelRow, PanelSection, PanelSelect, PanelStatus } from "../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Device = {
  device_id: string;
  device_name: string;
  connected: boolean;
  last_seen_at?: number;
  connected_since?: number;
  owner?: string;
};
type Ticket = { ticket: string; urls: string[]; expires_at: number };
type PairingView = { ticket: Ticket; selection: number; image?: string | null };
type Confirmation = { type: "rotate" } | { type: "revoke"; device: Device };

function linkTitle(t: Translator, url: string, index: number) {
  try { return new URL(url).host || t("devices.panel.link_index", { index: String(index + 1) }); }
  catch { return t("devices.panel.link_index", { index: String(index + 1) }); }
}

export function GatewayCredentials(props: { sdk: PanelSdk; t: Translator }) {
  const { t } = props;
  const devices = signal<Device[] | null>(null);
  const token = signal<string | null>(null);
  const pairing = signal<PairingView | null>(null);
  const principal = signal("");
  const confirmation = signal<Confirmation | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const status = messageSignal(t);
  let mounted = true;
  let expiryTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    mounted = false;
    clearTimeout(expiryTimer);
  });
  const active = () => mounted && props.sdk.active();
  const blocked = () => pending() || needsRefresh();

  function clearPairing() {
    clearTimeout(expiryTimer);
    expiryTimer = undefined;
    pairing.set(null);
  }

  function selectLink(ticket: Ticket, selection: number) {
    const url = ticket.urls[selection];
    pairing.set({ ticket, selection, image: url ? PanelModel.pairingQrDataUrl(url) : null });
  }

  function showPairing(ticket: Ticket) {
    const remaining = ticket.expires_at - Date.now();
    if (!Number.isFinite(remaining) || remaining <= 0) return;
    selectLink(ticket, 0);
    expiryTimer = setTimeout(clearPairing, remaining);
  }

  function currentPairing() {
    const current = pairing();
    if (!current || !active()) return null;
    if (current.ticket.expires_at <= Date.now()) {
      clearPairing();
      return null;
    }
    return current;
  }

  async function readDevices() {
    const result = await props.sdk.invoke("gateway.devices.list");
    if (!active()) return;
    const rows = PanelModel.pairedDevices(result) as Device[] | undefined;
    if (!Array.isArray(rows)) throw new MessageError(t, { key: "devices.panel.the_gateway_returned_an_unreadable_device_roster", args: undefined });
    devices.set(rows);
    needsRefresh.set(false);
  }

  async function run(task?: () => Promise<void>, writes = false) {
    if (!active() || pending() || (writes && needsRefresh())) return;
    pending.set(true);
    status.set("");
    try {
      if (task) await task();
      else await readDevices();
    } catch (failure) {
      if (!active()) return;
      if (writes && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        needsRefresh.set(true);
        token.set(null);
        clearPairing();
        status.set({ key: "devices.panel.the_outcome_is_unknown_refresh_devices_before_changing_credentials_again", args: undefined });
      } else {
        status.set(failure instanceof MessageError ? failure.ref : (failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  function reveal() {
    void run(async () => {
      const reply = await props.sdk.invoke("gateway.token.current") as { token: string | null };
      if (!active()) return;
      token.set(reply.token);
      if (!reply.token) status.set({ key: "devices.panel.no_shared_gateway_token_is_configured", args: undefined });
    });
  }

  function pair() {
    const user_id = principal().trim();
    if (!user_id) return;
    void run(async () => {
      clearPairing();
      const reply = await props.sdk.invoke("gateway.ticket.create", { user_id, idempotency_key: newIdempotencyKey() }) as Ticket;
      if (active()) showPairing(reply);
    }, true);
  }

  function apply() {
    const action = confirmation();
    if (!action) return;
    confirmation.set(null);
    void run(async () => {
      if (action.type === "rotate") {
        token.set(null);
        clearPairing();
        await props.sdk.invoke("gateway.token.rotate", { idempotency_key: newIdempotencyKey() });
      } else {
        const reply = await props.sdk.invoke("gateway.devices.revoke", {
          device_id: action.device.device_id, idempotency_key: newIdempotencyKey(),
        }) as { revoked: boolean };
        if (!reply.revoked) throw new MessageError(t, { key: "devices.panel.the_gateway_did_not_revoke_the_device_refresh_the_roster", args: undefined });
      }
      if (!active()) return;
      needsRefresh.set(true);
      await readDevices();
      if (active()) status.set(action.type === "rotate" ? { key: "devices.panel.gateway_token_rotated", args: undefined } : { key: "devices.panel.device_revoked", args: undefined });
    }, true);
  }

  function copy(value: string) {
    void Clipboard.writeText(value).then(result => {
      if (active()) status.set(result === "written" ? { key: "devices.panel.copied", args: undefined } : { key: "devices.panel.check_the_system_clipboard_prompt", args: undefined });
    }, () => {
      if (active()) status.set({ key: "devices.panel.unable_to_copy", args: undefined });
    });
  }

  void run();
  return <View class="gap-4">
    <PanelHeading level={2}>{t("devices.panel.gateway_credentials")}</PanelHeading>
    <PanelAction class="self-start" label={t("devices.panel.refresh_paired_devices")} disabled={pending()} onPress={() => void run()} />
    <If when={!!status()}>{() => <PanelStatus message={status() ?? ""} />}</If>
    <If when={devices() !== null}>{() => <View class="gap-4">
      <If when={token() === null}>
        <PanelAction class="self-start" label={t("devices.panel.show_gateway_token")} disabled={blocked()} onPress={reveal} />
      </If>
      <If when={token() !== null}>{() => <View class="gap-2">
        <Text class="font-mono text-sm text-foreground">{token()}</Text>
        <PanelRow>
          <PanelAction label={t("devices.panel.copy_gateway_token")} onPress={() => copy(token() ?? "")} />
          <PanelAction tone="quiet" label={t("devices.panel.hide_gateway_token")} onPress={() => token.set(null)} />
        </PanelRow>
      </View>}</If>
      <PanelRow><PanelAction tone="danger" disabled={blocked()} label={t("devices.panel.rotate_gateway_token")}
        onPress={() => confirmation.set({ type: "rotate" })} /></PanelRow>
      <Text class="text-sm text-foreground">{t("devices.panel.pair_a_device_for_a_user")}</Text>
      <PanelInput accessibilityLabel={t("devices.panel.pairing_user_id")} value={principal()} disabled={blocked()}
        onChange={({ value }) => principal.set(value)} />
      <PanelRow><PanelAction disabled={blocked() || !principal().trim()} label={t("devices.panel.create_pairing_ticket")} onPress={pair} /></PanelRow>
      <If when={pairing() !== null}>{() => <PanelSection title={t("devices.panel.pairing_ticket")}>
        <Text class="font-mono text-sm text-foreground">{pairing()?.ticket.ticket ?? ""}</Text>
        <Text class="text-sm text-muted-foreground">{t("devices.panel.expires_time", { time: String(new Date(pairing()?.ticket.expires_at ?? 0).toLocaleTimeString(t.locale())) })}</Text>
        <If when={(pairing()?.ticket.urls.length ?? 0) > 1}>
          <PanelSelect label={t("devices.panel.pairing_link")} value={String(pairing()?.selection ?? 0)}
            items={pairing()?.ticket.urls.map((url, index) => ({ value: String(index), title: linkTitle(t, url, index) })) ?? []}
            disabled={false} onChange={value => {
              const current = currentPairing();
              if (value !== null && current?.ticket.urls[Number(value)]) selectLink(current.ticket, Number(value));
            }} />
        </If>
        <If when={!!pairing()?.ticket.urls.length}>
          <If when={pairing()?.image} else={<PanelStatus message={t("devices.panel.qr_code_unavailable_for_this_link")} />}>
            {image => <Image accessibilityLabel={t("devices.panel.pairing_qr_code")} src={image()} style={{ width: 184, height: 184 }} />}
          </If>
        </If>
        <PanelRow>
          <PanelAction label={t("devices.panel.copy_pairing_code")} onPress={() => {
            const current = currentPairing();
            if (current) copy(current.ticket.ticket);
          }} />
          <If when={!!pairing()?.ticket.urls.length}><PanelAction label={t("devices.panel.copy_pairing_link")} onPress={() => {
            const current = currentPairing();
            const url = current?.ticket.urls[current.selection];
            if (url) copy(url);
          }} /></If>
          <PanelAction tone="quiet" label={t("devices.panel.hide_pairing_ticket")} onPress={clearPairing} />
        </PanelRow>
      </PanelSection>}</If>
      <PanelHeading level={2}>{t("devices.panel.paired_devices")}</PanelHeading>
      <If when={devices()?.length === 0}><PanelEmpty text={t("devices.panel.no_paired_devices")} /></If>
      <Each of={devices() ?? []}>{device => <PanelSection>
        <Text class="text-sm text-foreground">{device().connected ? t("devices.panel.name_connected", { name: String(device().device_name) }) : t("devices.panel.name_offline", { name: String(device().device_name) })}</Text>
        <Text class="text-xs text-muted-foreground">{device().device_id} {device().owner ?? ""}</Text>
        <If when={device().last_seen_at !== undefined && device().last_seen_at !== null}>{() =>
          <Text class="text-xs text-muted-foreground">{t("devices.panel.last_seen_time", { time: String(new Date(device().last_seen_at!).toLocaleString(t.locale())) })}</Text>}</If>
        <If when={device().connected_since !== undefined && device().connected_since !== null}>{() =>
          <Text class="text-xs text-muted-foreground">{t("devices.panel.connected_since_time", { time: String(new Date(device().connected_since!).toLocaleString(t.locale())) })}</Text>}</If>
        <PanelAction tone="danger" class="self-start" label={t("devices.panel.revoke_device_name", { name: String(device().device_name) })} disabled={blocked()}
          onPress={() => confirmation.set({ type: "revoke", device: device() })} />
      </PanelSection>}</Each>
      <If when={confirmation() !== null}>{() =>
        <PanelDialog title={confirmation()?.type === "rotate" ? t("devices.panel.rotate_gateway_token") : t("devices.panel.revoke_device")}
          cancel={{ label: t("devices.panel.cancel_credential_change"), run: () => confirmation.set(null) }}
          confirm={{ label: t("devices.panel.confirm_credential_change"), tone: "danger", disabled: blocked(), run: apply }}>
          <Text class="text-sm text-muted-foreground">{confirmation()?.type === "rotate"
            ? t("devices.panel.rotation_disconnects_every_paired_device_including_this_one_if_it")
            : t("devices.panel.this_device_must_pair_again_to_reconnect")}</Text>
        </PanelDialog>}</If>
    </View>}</If>
  </View>;
}
