// Web exchanges a credential for a same-origin session. The desktop Remote
// host verifies the device and keeps its token in the system credential store.
import { host, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";

type PairAnswer = { error?: { code: number; message: string } };

export function PairingForm(props: { remote: boolean }) {
  const credential = signal("");
  const deviceId = signal("");
  const error = signal<string | null>(null);
  const busy = signal(false);

  const pair = async (kind: "bootstrap_ticket" | "device_token") => {
    busy.set(true);
    error.set(null);
    try {
      const params = kind === "device_token" && props.remote
        ? { device_id: deviceId().trim(), device_token: credential().trim() }
        : { [kind]: credential().trim() };
      const answer = (await host.call("aleph.pair", params)) as PairAnswer;
      if (answer.error) error.set(answer.error.message);
      else credential.set("");
    } catch (failure) {
      error.set((failure as Error).message);
    } finally {
      busy.set(false);
    }
  };

  const blank = () => busy() || !credential().trim();
  return (
    <View class="flex-1 items-center justify-center gap-3 p-6">
      <Text class="text-foreground">{props.remote ? "Pair this desktop with Aleph" : "Pair this browser with Aleph"}</Text>
      <Input
        value={credential()}
        onChange={({ value }) => credential.set(value)}
        placeholder="Pairing ticket or device token"
        masked
        class="w-80 rounded-(--radius) border border-input px-3 py-2 text-foreground"
      />
      <If when={props.remote}>
        <Input
          value={deviceId()}
          onChange={({ value }) => deviceId.set(value)}
          placeholder="Device ID (with device token)"
          class="w-80 rounded-(--radius) border border-input px-3 py-2 text-foreground"
        />
      </If>
      <View class="flex-row gap-2">
        <Button disabled={blank()} onPress={() => void pair("bootstrap_ticket")} class="rounded-(--radius) bg-primary px-4 py-2 disabled:opacity-40">
          <Text class="text-primary-foreground">Pair with ticket</Text>
        </Button>
        <Button disabled={blank() || (props.remote && !deviceId().trim())} onPress={() => void pair("device_token")} class="rounded-(--radius) border border-input px-4 py-2 disabled:opacity-40">
          <Text class="text-foreground">Use device token</Text>
        </Button>
      </View>
      <If when={props.remote}>
        <Button disabled={busy()} onPress={() => void host.call("aleph.connect", null)} class="rounded-(--radius) border border-input px-4 py-2">
          <Text class="text-foreground">Reconnect</Text>
        </Button>
      </If>
      <If when={error()}>
        <Text class="text-destructive">{error()}</Text>
      </If>
    </View>
  );
}
