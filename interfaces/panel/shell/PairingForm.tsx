import { messageSignal, type MessageRef } from "../i18n";
// Web exchanges a credential for a same-origin session. Desktop Remote
// persists validated tokens in NSH Storage.
import { host, Overlay, signal, Text, View } from "nsh";
import { PanelAction, PanelFloat, PanelHeading, PanelInput, PanelStatus } from "../ui";
import {
  clearRejectedCredentials,
  connectRemote,
  pairingParams,
  persistPairedCredential,
  type PairAnswer,
} from "./auth";

function DesktopTokenWall(props: { t: import("../i18n").Translator; skipStored?: () => boolean }) {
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
      <PanelFloat class="w-[28rem] max-w-full gap-4 p-8">
        <View class="gap-2">
          <PanelHeading level={1}>{props.t("startup.authorize_device")}</PanelHeading>
          <Text class="text-sm text-muted-foreground">{rejected() ? props.t("startup.rejected") : props.t("startup.instruction")}</Text>
        </View>
        <PanelInput
          value={credential()}
          onChange={({ value }) => credential.set(value)}
          onSubmit={() => void authorize()}
          placeholder={props.t("startup.credential")}
          masked
          autoFocus
          class="w-full font-mono"
        />
        <PanelAction tone="primary" class="w-full" label={props.t("startup.authorize")}
          disabled={busy() || !credential().trim()}
          onPress={() => void authorize()} />
        <If when={error()}>
          <PanelStatus error message={error() ?? ""} />
        </If>
      </PanelFloat>
    </Overlay>
  );
}

function pairFailure(error: NonNullable<PairAnswer["error"]>): string | MessageRef {
  switch (error.data?.key) {
    case "web.pair_failed": return { key: "web.pair_failed", args: undefined };
    case "web.pair_params": return { key: "web.pair_params", args: undefined };
    case "web.pair_changed": return { key: "web.pair_changed", args: undefined };
    case "web.pair_refused": {
      const status = error.data.args?.status;
      if (typeof status === "string" && /^\d{3}$/.test(status)) {
        return { key: "web.pair_refused", args: { status } };
      }
    }
  }
  return error.message;
}

export function PairingForm(props: { t: import("../i18n").Translator; remote: boolean; skipStored?: () => boolean }) {
  if (props.remote) return <DesktopTokenWall t={props.t} skipStored={props.skipStored} />;

  const credential = signal("");
  const error = messageSignal(props.t);
  const busy = signal(false);

  // The browser's existing HttpOnly session exchange has separate ticket and
  // device-token methods. It is not the Desktop shared-token handshake.
  const pairBrowser = async (kind: "bootstrap_ticket" | "device_token") => {
    busy.set(true);
    error.set("");
    try {
      const answer = await host.call("aleph.pair", { [kind]: credential().trim() }) as PairAnswer;
      if (answer.error) error.set(pairFailure(answer.error));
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
      <Text class="text-foreground">{props.t("startup.pair_browser")}</Text>
      <PanelInput
        value={credential()}
        onChange={({ value }) => credential.set(value)}
        placeholder={props.t("startup.ticket")}
        masked
        class="w-80"
      />
      <View class="flex-row gap-2">
        <PanelAction tone="primary" label={props.t("startup.pair")} disabled={blank()} onPress={() => void pairBrowser("bootstrap_ticket")} />
        <PanelAction label={props.t("startup.token")} disabled={blank()} onPress={() => void pairBrowser("device_token")} />
      </View>
      <If when={error()}>
        <PanelStatus error message={error() ?? ""} />
      </If>
    </View>
  );
}
