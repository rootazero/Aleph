import { locale, mount, signal, Text, View } from "nsh";
import { createPanelI18n } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { createWorkbench } from "./Workbench";

function Fixture() {
  const { t } = createPanelI18n(locale);
  const foreground = signal(true);
  const reads = signal(0);
  const snapshot = signal("");
  const keys = ["A", "B", "C", "D"].map(id => ({ session: "s", kind: "design_draft" as const, id }));
  const memory: { workspace?: { instance: string } } = {};
  let instance = "one";
  let delay = false;
  let release: (() => void) | undefined;
  let fail = false;
  let delayOffers = false;
  let releaseB: (() => void) | undefined;
  let releaseC: (() => void) | undefined;
  let rejectC: (() => void) | undefined;
  const sdk = {
    active: () => true, chatForeground: foreground, generation: 1, workspaceGeneration: () => 1,
    connection: () => ({ endpoint: "ipc", subject: "owner", state: "connected" }),
    workspaceViews: () => [{ id: "design_draft", status: "enabled", documentKind: "design_draft", accepts: [] }],
    sheetMemory: (_session: string, id: string) => id.includes('"workspace"') ? memory : {},
    async invoke(method: string, params: { canvas_id: string }) {
      if (method === "workbench.list") return { session_instance: instance, keys };
      const id = params.canvas_id;
      if (id === "A") {
        reads.update(n => n + 1);
        if (delay) await new Promise<void>(resolve => { release = resolve; });
      } else if (delayOffers) {
        await new Promise<void>((resolve, reject) => {
          if (id === "B") releaseB = resolve;
          else {
            releaseC = resolve;
            rejectC = () => reject(new Error("Unavailable"));
          }
        });
      } else if (fail) throw new Error("Unavailable");
      return { canvas: { id, revision: 1 } };
    },
  } as unknown as PanelSdk;
  const idle = () => false;
  const controller = createWorkbench({ sdk, t, session: () => "s", project: () => "p", run: () => "r", ready: () => true,
    fullscreen: idle, fullTranscript: idle, team: idle, hidden: idle, compact: idle, editing: idle, composing: idle, dirty: idle,
    focusComposer() {}, openerVisible: idle, onShow() {}, onReset() {} });
  controller.activate();
  return <View>
    <PanelAction label="Open D" onPress={() => controller.openResource(keys[3])} />
    <PanelAction label="Open A" onPress={() => controller.openResource(keys[0])} />
    <PanelAction label="Delay A" onPress={() => { delay = true; }} />
    <PanelAction label="Release A" onPress={() => release?.()} />
    <PanelAction label="Fail B" onPress={() => { fail = true; }} />
    <PanelAction label="Background" onPress={() => foreground.set(false)} />
    <PanelAction label="Foreground" onPress={() => foreground.set(true)} />
    <PanelAction label="Replace" onPress={() => { instance = "two"; }} />
    <PanelAction label="Offer B" onPress={() => controller.offerResource(keys[1], "r")} />
    <PanelAction label="Delay offers" onPress={() => { delayOffers = true; }} />
    <PanelAction label="Offer C" onPress={() => controller.offerResource(keys[2], "r")} />
    <PanelAction label="Release B" onPress={() => releaseB?.()} />
    <PanelAction label="Release C" onPress={() => releaseC?.()} />
    <PanelAction label="Reject C" onPress={() => rejectC?.()} />
    <PanelAction label="Inspect" onPress={() => snapshot.set(`${controller.recent().length} recent ${memory.workspace?.instance ?? "none"}`)} />
    <Text>{snapshot()}</Text>
    <Text>{controller.open() ? "Pane open" : "Pane closed"}</Text>
    <Text>{`${reads()} reads ${controller.resource()?.key.id ?? "closed"}`}</Text>
  </View>;
}
mount(Fixture);
