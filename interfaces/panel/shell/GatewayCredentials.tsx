import { cleanup, Clipboard, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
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
type Confirmation = { type: "rotate" } | { type: "revoke"; device: Device };

export function GatewayCredentials({ sdk }: { sdk: PanelSdk }) {
  const devices = signal<Device[] | null>(null);
  const token = signal<string | null>(null);
  const ticket = signal<Ticket | null>(null);
  const principal = signal("");
  const confirmation = signal<Confirmation | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const status = signal("");
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const blocked = () => pending() || needsRefresh();

  async function readDevices() {
    const result = await sdk.invoke("gateway.devices.list");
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
        ticket.set(null);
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
      const reply = await sdk.invoke("gateway.token.current") as { token: string | null };
      if (!active()) return;
      token.set(reply.token);
      if (!reply.token) status.set("No shared Gateway token is configured.");
    });
  }

  function pair() {
    const user_id = principal().trim();
    if (!user_id) return;
    void run(async () => {
      const reply = await sdk.invoke("gateway.ticket.create", { user_id, idempotency_key: newIdempotencyKey() }) as Ticket;
      if (active()) ticket.set(reply);
    }, true);
  }

  function apply() {
    const action = confirmation();
    if (!action) return;
    confirmation.set(null);
    void run(async () => {
      if (action.type === "rotate") {
        token.set(null);
        ticket.set(null);
        await sdk.invoke("gateway.token.rotate", { idempotency_key: newIdempotencyKey() });
      } else {
        const reply = await sdk.invoke("gateway.devices.revoke", {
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
  return <View class="stack-md">
    <Text role="header">Gateway credentials</Text>
    <Button disabled={pending()} onPress={() => void run()}><Text>Refresh paired devices</Text></Button>
    <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
    <If when={devices() !== null}>{() => <View class="stack-md">
      <If when={token() === null}>
        <Button disabled={blocked()} onPress={reveal}><Text>Show Gateway token</Text></Button>
      </If>
      <If when={token() !== null}>{() => <View class="stack-sm">
        <Text>{token()}</Text>
        <Button onPress={() => copy(token() ?? "")}><Text>Copy Gateway token</Text></Button>
        <Button onPress={() => token.set(null)}><Text>Hide Gateway token</Text></Button>
      </View>}</If>
      <Button disabled={blocked()} onPress={() => confirmation.set({ type: "rotate" })}><Text>Rotate Gateway token</Text></Button>
      <Text>Pair a device for a user</Text>
      <Input accessibilityLabel="Pairing user ID" value={principal()} disabled={blocked()}
        onChange={({ value }) => principal.set(value)} />
      <Button disabled={blocked() || !principal().trim()} onPress={pair}><Text>Create pairing ticket</Text></Button>
      <If when={ticket() !== null}>{() => <View class="stack-sm">
        <Text>{ticket()?.ticket}</Text>
        <Text>Expires {new Date(ticket()?.expires_at ?? 0).toLocaleTimeString()}.</Text>
        <Button onPress={() => copy(ticket()?.ticket ?? "")}><Text>Copy pairing code</Text></Button>
        <Each of={ticket()?.urls ?? []}>{url => <Button onPress={() => copy(url())}>
          <Text>Copy pairing link for {new URL(url()).host}</Text>
        </Button>}</Each>
        <Button onPress={() => ticket.set(null)}><Text>Hide pairing ticket</Text></Button>
      </View>}</If>
      <Text role="header">Paired devices</Text>
      <If when={devices()?.length === 0}><Text>No paired devices.</Text></If>
      <Each of={devices() ?? []}>{device => <View class="stack-sm">
        <Text>{device().device_name} {device().connected ? "(connected)" : "(offline)"}</Text>
        <Text>{device().device_id} {device().owner ?? ""}</Text>
        <If when={device().last_seen_at !== undefined && device().last_seen_at !== null}>{() =>
          <Text>Last seen {new Date(device().last_seen_at!).toLocaleString()}</Text>}</If>
        <If when={device().connected_since !== undefined && device().connected_since !== null}>{() =>
          <Text>Connected since {new Date(device().connected_since!).toLocaleString()}</Text>}</If>
        <Button disabled={blocked()} onPress={() => confirmation.set({ type: "revoke", device: device() })}>
          <Text>Revoke device {device().device_name}</Text>
        </Button>
      </View>}</Each>
      <If when={confirmation() !== null}>{() => <View class="stack-sm">
        <Text>{confirmation()?.type === "rotate"
          ? "Rotation disconnects every paired device, including this one if it is paired."
          : "This device must pair again to reconnect."}</Text>
        <Button onPress={() => confirmation.set(null)}><Text>Cancel credential change</Text></Button>
        <Button disabled={blocked()} onPress={apply}><Text>Confirm credential change</Text></Button>
      </View>}</If>
    </View>}</If>
  </View>;
}
