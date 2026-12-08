// Web exchanges a credential for a same-origin session. Desktop Remote
// persists validated tokens in NSH Storage.
import { host, Overlay, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import {
  clearRejectedCredentials,
  connectRemote,
  pairingParams,
  persistPairedCredential,
  type PairAnswer,
} from "./auth";
import { PANEL_HEADING } from "./panelLook";

const TOKEN_WALL_INSTRUCTION = "Enter a pairing code or Gateway token to connect to this Aleph core. Get a pairing code from the core's Settings → Security, or run `aleph-server pair` on the core machine. Once authorized, this device has the same access as the local app.";
const TOKEN_WALL_REJECTED = "This device's credential was revoked, rotated, or has expired. Enter a new pairing code or Gateway token to reconnect.";

function DesktopTokenWall(props: { skipStored?: () => boolean }) {
  const credential = signal("");
  const error = signal<string | null>(null);
  const rejected = signal(false);
  const busy = signal(false);

  const showAnswer = (answer: PairAnswer | null) => {
    if (!answer?.error) return;
    const wasRejected = answer.error.code === -32000;
    rejected.set(wasRejected);
    error.set(wasRejected ? null : answer.error.message);
  };

  // A restart uses the validated stored device token first, then the legacy
  // token. No stored credential means no host call, exactly like TokenWall.
  if (!props.skipStored?.()) {
    busy.set(true);
    void connectRemote().then(showAnswer).catch((failure) => {
      error.set((failure as Error).message);
    }).finally(() => busy.set(false));
  }

  const authorize = async () => {
    if (busy()) return;
    busy.set(true);
    error.set(null);
    rejected.set(false);
    const secret = credential().trim();
    try {
      const params = await pairingParams(secret);
      const answer = await host.call("aleph.pair", params) as PairAnswer;
      if (answer.error) {
        if (answer.error.code === -32000) await clearRejectedCredentials();
        showAnswer(answer);
      } else {
        await persistPairedCredential(secret, answer.result ?? null);
        credential.set("");
      }
    } catch (failure) {
      error.set((failure as Error).message);
    } finally {
      busy.set(false);
    }
  };

  return (
    <Overlay class="inset-0 items-center justify-center bg-background/95 p-6">
      <View class="w-[28rem] max-w-full gap-4 rounded-2xl border border-border bg-card p-8 shadow-xl">
        <View class="gap-2">
          <Text class={PANEL_HEADING}>Authorize this device</Text>
          <Text class="text-sm text-muted-foreground">{rejected() ? TOKEN_WALL_REJECTED : TOKEN_WALL_INSTRUCTION}</Text>
        </View>
        <Input
          value={credential()}
          onChange={({ value }) => credential.set(value)}
          onSubmit={() => void authorize()}
          placeholder="aleph-bt-… or aleph-…"
          masked
          autoFocus
          class="w-full rounded-xl border border-input bg-background px-4 py-3 font-mono text-sm text-foreground"
        />
        <Button
          disabled={busy() || !credential().trim()}
          onPress={() => void authorize()}
          class="w-full rounded-xl bg-primary py-3 disabled:opacity-50"
        >
          <Text class="font-semibold text-primary-foreground">Authorize</Text>
        </Button>
        <If when={error()}>
          <Text class="text-sm text-destructive">{error()}</Text>
        </If>
      </View>
    </Overlay>
  );
}

export function PairingForm(props: { remote: boolean; skipStored?: () => boolean }) {
  if (props.remote) return <DesktopTokenWall skipStored={props.skipStored} />;

  const credential = signal("");
  const error = signal<string | null>(null);
  const busy = signal(false);

  // The browser's existing HttpOnly session exchange has separate ticket and
  // device-token methods. It is not the Desktop shared-token handshake.
  const pairBrowser = async (kind: "bootstrap_ticket" | "device_token") => {
    busy.set(true);
    error.set(null);
    try {
      const answer = await host.call("aleph.pair", { [kind]: credential().trim() }) as PairAnswer;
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
      <Text class="text-foreground">Pair this browser with Aleph</Text>
      <Input
        value={credential()}
        onChange={({ value }) => credential.set(value)}
        placeholder="Pairing ticket or device token"
        masked
        class="w-80 rounded-(--radius) border border-input px-3 py-2 text-foreground"
      />
      <View class="flex-row gap-2">
        <Button disabled={blank()} onPress={() => void pairBrowser("bootstrap_ticket")} class="rounded-(--radius) bg-primary px-4 py-2 disabled:opacity-40">
          <Text class="text-primary-foreground">Pair with ticket</Text>
        </Button>
        <Button disabled={blank()} onPress={() => void pairBrowser("device_token")} class="rounded-(--radius) border border-input px-4 py-2 disabled:opacity-40">
          <Text class="text-foreground">Use device token</Text>
        </Button>
      </View>
      <If when={error()}>
        <Text class="text-destructive">{error()}</Text>
      </If>
    </View>
  );
}
