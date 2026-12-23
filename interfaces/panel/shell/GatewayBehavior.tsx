import { type Translator, messageSignal } from "../i18n";
import { cleanup, signal, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";

type OutputMode = "typewriter" | "instant";

const modes = [
  { value: "typewriter", label: (t: Translator) => t("gateway.panel.progressive") },
  { value: "instant", label: (t: Translator) => t("gateway.panel.complete_reply") },
] as const;

export function GatewayBehavior(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const opened = signal(false);
  const mode = signal<OutputMode | null>(null);
  const busy = signal(false);
  const status = messageSignal(props.t);
  let disposed = false;
  const active = () => !disposed && sdk.active();
  cleanup(() => { disposed = true; });

  async function readMode(): Promise<OutputMode> {
    const result = await sdk.invoke("behavior_config.get") as { output_mode?: unknown } | null;
    const value = result?.output_mode;
    if (value !== "typewriter" && value !== "instant") throw new Error("Invalid output mode");
    return value;
  }

  async function configure(next?: OutputMode) {
    if (busy() || !active()) return;
    opened.set(true);
    busy.set(true);
    status.set("");
    try {
      if (next !== undefined) {
        const result = await sdk.invoke("behavior_config.update", {
          output_mode: next,
          idempotency_key: newIdempotencyKey(),
        }) as { success?: unknown } | null;
        if (result?.success !== true) throw new Error("Update unconfirmed");
      }
      const confirmed = await readMode();
      if (!active()) return;
      mode.set(confirmed);
      if (next !== undefined) {
        status.set(confirmed === next
          ? { key: "gateway.panel.reply_delivery_saved", args: undefined }
          : { key: "gateway.panel.the_gateway_reports_a_different_reply_delivery_mode", args: undefined });
      }
    } catch (error) {
      if (!active()) return;
      mode.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? { key: "gateway.panel.reply_delivery_requires_administrator_permission", args: undefined }
        : next === undefined ? { key: "gateway.panel.reply_delivery_is_unavailable", args: undefined }
          : { key: "gateway.panel.the_gateway_did_not_confirm_the_change", args: undefined });
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <PanelSection title={t("gateway.panel.gateway_reply_delivery")}>
      <If when={!opened()} else={
        <View class="gap-2">
          <If when={mode()}>
            <PanelStatus message={mode() === "instant" ? t("gateway.panel.current_mode_complete_reply")
              : t("gateway.panel.current_mode_progressive")} />
            <PanelRow>
              <Each of={modes} key={(choice) => choice.value}>
                {(choice) => (
                  <PanelAction label={choice().label(t)} selected={mode() === choice().value}
                    disabled={busy() || mode() === choice().value} onPress={() => void configure(choice().value)} />
                )}
              </Each>
            </PanelRow>
          </If>
          <If when={status()}>{(message) => <PanelStatus message={message()} />}</If>
          <PanelAction tone="quiet" class="self-start" label={t("gateway.panel.refresh_reply_delivery")}
            disabled={busy()} onPress={() => void configure()} />
        </View>
      }>
        <PanelAction class="self-start" label={t("gateway.panel.configure_reply_delivery")} onPress={() => void configure()} />
      </If>
    </PanelSection>
  );
}
