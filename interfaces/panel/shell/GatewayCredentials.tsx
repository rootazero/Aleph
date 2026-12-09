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

function linkTitle(url: string, index: number) {
  try { return new URL(url).host || `Link ${index + 1}`; }
  catch { return `Link ${index + 1}`; }
}

export function GatewayCredentials(props: { sdk: PanelSdk }) {
  const devices = signal<Device[] | null>(null);
  const token = signal<string | null>(null);
  const pairing = signal<PairingView | null>(null);
  const principal = signal("");
  const confirmation = signal<Confirmation | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const status = signal("");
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
    if (!Array.isArray(rows)) throw new Error("The Gateway returned an unreadable device roster.");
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
        status.set("The outcome is unknown. Refresh devices before changing credentials again.");
      } else {
        status.set((failure as Error).message);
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
      if (!reply.token) status.set("No shared Gateway token is configured.");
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
        if (!reply.revoked) throw new Error("The Gateway did not revoke the device. Refresh the roster.");
      }
      if (!active()) return;
      needsRefresh.set(true);
      await readDevices();
      if (active()) status.set(action.type === "rotate" ? "Gateway token rotated." : "Device revoked.");
    }, true);
  }

  function copy(value: string) {
    void Clipboard.writeText(value).then(result => {
      if (active()) status.set(result === "written" ? "Copied." : "Check the system clipboard prompt.");
    }, () => {
      if (active()) status.set("Unable to copy.");
    });
  }

  void run();
  return <View class="gap-4">
    <PanelHeading level={2}>Gateway credentials</PanelHeading>
    <PanelAction class="self-start" label="Refresh paired devices" disabled={pending()} onPress={() => void run()} />
    <If when={!!status()}>{() => <PanelStatus message={status() ?? ""} />}</If>
    <If when={devices() !== null}>{() => <View class="gap-4">
      <If when={token() === null}>
        <PanelAction class="self-start" label="Show Gateway token" disabled={blocked()} onPress={reveal} />
      </If>
      <If when={token() !== null}>{() => <View class="gap-2">
        <Text class="font-mono text-sm text-foreground">{token()}</Text>
        <PanelRow>
          <PanelAction label="Copy Gateway token" onPress={() => copy(token() ?? "")} />
          <PanelAction tone="quiet" label="Hide Gateway token" onPress={() => token.set(null)} />
        </PanelRow>
      </View>}</If>
      <PanelRow><PanelAction tone="danger" disabled={blocked()} label="Rotate Gateway token"
        onPress={() => confirmation.set({ type: "rotate" })} /></PanelRow>
      <Text class="text-sm text-foreground">Pair a device for a user</Text>
      <PanelInput accessibilityLabel="Pairing user ID" value={principal()} disabled={blocked()}
        onChange={({ value }) => principal.set(value)} />
      <PanelRow><PanelAction disabled={blocked() || !principal().trim()} label="Create pairing ticket" onPress={pair} /></PanelRow>
      <If when={pairing() !== null}>{() => <PanelSection title="Pairing ticket">
        <Text class="font-mono text-sm text-foreground">{pairing()?.ticket.ticket ?? ""}</Text>
        <Text class="text-sm text-muted-foreground">Expires {new Date(pairing()?.ticket.expires_at ?? 0).toLocaleTimeString()}.</Text>
        <If when={(pairing()?.ticket.urls.length ?? 0) > 1}>
          <PanelSelect label="Pairing link" value={String(pairing()?.selection ?? 0)}
            items={pairing()?.ticket.urls.map((url, index) => ({ value: String(index), title: linkTitle(url, index) })) ?? []}
            disabled={false} onChange={value => {
              const current = currentPairing();
              if (value !== null && current?.ticket.urls[Number(value)]) selectLink(current.ticket, Number(value));
            }} />
        </If>
        <If when={!!pairing()?.ticket.urls.length}>
          <If when={pairing()?.image} else={<PanelStatus message="QR code unavailable for this link." />}>
            {image => <Image accessibilityLabel="Pairing QR code" src={image()} style={{ width: 184, height: 184 }} />}
          </If>
        </If>
        <PanelRow>
          <PanelAction label="Copy pairing code" onPress={() => {
            const current = currentPairing();
            if (current) copy(current.ticket.ticket);
          }} />
          <If when={!!pairing()?.ticket.urls.length}><PanelAction label="Copy pairing link" onPress={() => {
            const current = currentPairing();
            const url = current?.ticket.urls[current.selection];
            if (url) copy(url);
          }} /></If>
          <PanelAction tone="quiet" label="Hide pairing ticket" onPress={clearPairing} />
        </PanelRow>
      </PanelSection>}</If>
      <PanelHeading level={2}>Paired devices</PanelHeading>
      <If when={devices()?.length === 0}><PanelEmpty text="No paired devices." /></If>
      <Each of={devices() ?? []}>{device => <PanelSection>
        <Text class="text-sm text-foreground">{device().device_name} {device().connected ? "(connected)" : "(offline)"}</Text>
        <Text class="text-xs text-muted-foreground">{device().device_id} {device().owner ?? ""}</Text>
        <If when={device().last_seen_at !== undefined && device().last_seen_at !== null}>{() =>
          <Text class="text-xs text-muted-foreground">Last seen {new Date(device().last_seen_at!).toLocaleString()}</Text>}</If>
        <If when={device().connected_since !== undefined && device().connected_since !== null}>{() =>
          <Text class="text-xs text-muted-foreground">Connected since {new Date(device().connected_since!).toLocaleString()}</Text>}</If>
        <PanelAction tone="danger" class="self-start" label={`Revoke device ${device().device_name}`} disabled={blocked()}
          onPress={() => confirmation.set({ type: "revoke", device: device() })} />
      </PanelSection>}</Each>
      <If when={confirmation() !== null}>{() =>
        <PanelDialog title={confirmation()?.type === "rotate" ? "Rotate Gateway token" : "Revoke device"}
          cancel={{ label: "Cancel credential change", run: () => confirmation.set(null) }}
          confirm={{ label: "Confirm credential change", tone: "danger", disabled: blocked(), run: apply }}>
          <Text class="text-sm text-muted-foreground">{confirmation()?.type === "rotate"
            ? "Rotation disconnects every paired device, including this one if it is paired."
            : "This device must pair again to reconnect."}</Text>
        </PanelDialog>}</If>
    </View>}</If>
  </View>;
}
