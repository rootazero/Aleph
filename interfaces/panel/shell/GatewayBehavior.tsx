import { cleanup, signal, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";

type OutputMode = "typewriter" | "instant";

const modes = [
  { value: "typewriter", label: "Progressive", chinese: "逐步显示" },
  { value: "instant", label: "Complete reply", chinese: "一次显示" },
] as const;

export function GatewayBehavior(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const opened = signal(false);
  const mode = signal<OutputMode | null>(null);
  const busy = signal(false);
  const status = signal<string | null>(null);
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
    status.set(null);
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
          ? t("Reply delivery saved.", "回复方式已保存。")
          : t("The Gateway reports a different reply delivery mode.", "Gateway 返回的回复方式与所选值不同。"));
      }
    } catch (error) {
      if (!active()) return;
      mode.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? t("Reply delivery requires administrator permission.", "设置回复方式需要管理员权限。")
        : next === undefined ? t("Reply delivery is unavailable.", "无法读取回复方式。")
          : t("The Gateway did not confirm the change.", "Gateway 未确认更改。"));
    } finally {
      if (active()) busy.set(false);
    }
  }

  return (
    <PanelSection title={t("Gateway reply delivery", "Gateway 回复方式")}>
      <If when={!opened()} else={
        <View class="gap-2">
          <If when={mode()}>
            <PanelStatus message={mode() === "instant" ? t("Current mode: Complete reply", "当前方式：一次显示")
              : t("Current mode: Progressive", "当前方式：逐步显示")} />
            <PanelRow>
              <Each of={modes} key={(choice) => choice.value}>
                {(choice) => (
                  <PanelAction label={t(choice().label, choice().chinese)} selected={mode() === choice().value}
                    disabled={busy() || mode() === choice().value} onPress={() => void configure(choice().value)} />
                )}
              </Each>
            </PanelRow>
          </If>
          <If when={status()}>{(message) => <PanelStatus message={message()} />}</If>
          <PanelAction tone="quiet" class="self-start" label={t("Refresh reply delivery", "刷新回复方式")}
            disabled={busy()} onPress={() => void configure()} />
        </View>
      }>
        <PanelAction class="self-start" label={t("Configure reply delivery", "设置回复方式")} onPress={() => void configure()} />
      </If>
    </PanelSection>
  );
}
