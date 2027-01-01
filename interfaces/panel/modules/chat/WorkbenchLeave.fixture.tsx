import { Canvas, locale, mount, signal, Text, View } from "nsh";
import { createPanelI18n } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput } from "../../ui";
import { dispatchAction } from "./chatActions";
import { createWorkbench, Workbench } from "./Workbench";

function Fixture() {
  const { t } = createPanelI18n(locale);
  const enabled = signal(true);
  const session = signal("s");
  const foreground = signal(true);
  const transitions = signal(0);
  const reads = signal(0);
  const writes = signal(0);
  let release: (() => void) | undefined;
  async function invoke(method: string, params: { canvas_id: string }) {
    if (method === "workbench.list") {
      reads.update(n => n + 1);
      return { session_instance: "one", keys: [] };
    }
    if (method === "workbench.application") return { session_instance: "one", items: [
      { key: { session: "s", kind: "application", id: "loan" }, revision: "1", summary: "Loan", runnable: true }] };
    if (method !== "canvas.get") { writes.update(n => n + 1); throw new Error(method); }
    const id = params.canvas_id;
    if (id !== "A") reads.update(n => n + 1);
    if (id === "missing") throw new Error("Unavailable");
    if (id === "slow") await new Promise<void>(resolve => { release = resolve; });
    return { canvas: { id, revision: 1 } };
  }
  const sdk = {
    active: () => true, chatForeground: foreground, generation: 1, workspaceGeneration: () => 1,
    connection: () => ({ endpoint: "ipc", subject: "owner", state: "connected", live_events: true, workspace_v1: true, workspace_apps_v1: true }),
    catalogGrantGeneration: () => 1,
    workspaceViews: () => enabled() ? [{ id: "catalog", status: "enabled", documentKind: "surface", accepts: ["surface"] },
      { id: "canvas", status: "enabled", documentKind: "canvas", accepts: ["canvas"] }] : [],
    invoke, invokeOnConnection: invoke,
  } as unknown as PanelSdk;
  const idle = () => false;
  const controller = createWorkbench({ sdk, t, session, project: () => "p", run: () => "r", ready: () => true,
    applicationSession: () => ({ key: "s", instance: "one" }),
    fullscreen: idle, fullTranscript: idle, team: idle, hidden: idle, compact: idle, editing: idle, composing: idle, dirty: idle,
    focusComposer() {}, openerVisible: idle, onShow() {}, onReset() {} });
  controller.activate();
  const open = (id: string) => controller.openResource({ session: "s", kind: "canvas", id });
  const command = signal("/new topic");
  const created = signal(0);
  const selected = signal(0);
  const finished = signal(false);
  const captured = signal("");
  let complete: (() => void) | undefined;
  async function submit(delayed = false) {
    finished.set(false);
    const origin = session();
    const unexpected = (): never => { throw new Error("Unexpected command"); };
    const result = await dispatchAction({
      session: origin, current: () => origin === session(),
      beforeNew: controller.beforeNew,
      async invoke(method: string) {
        if (method !== "sessions.new") throw new Error(method);
        created.update(n => n + 1);
        if (delayed) await new Promise<void>(resolve => { complete = resolve; });
        return { new_session_key: "next" };
      },
      select(key: string) { selected.update(n => n + 1); session.set(key); },
      reload: unexpected, checkedPrompt: unexpected, retry: unexpected, retryReceipt: unexpected,
      stop: unexpected, quit: unexpected, providers: unexpected, view: unexpected,
    }, { id: "chat.new", names: ["new"], target: "local", argument_hint: "topic", contexts: ["chat"], default_keys: [] }, "topic");
    if (result !== false) command.set("");
    finished.set(true);
  }
  const main = <View class="flex-1">
    <PanelAction label="Delay new" onPress={() => void submit(true)} />
    <PanelAction label="Complete new" onPress={() => complete?.()} />
    <Text>{`Captured ${captured()}`}</Text>
    <PanelAction label="Submit new" onPress={() => void submit()} />
    <PanelAction label="Change session" onPress={() => session.set("other")} />
    <Text>{`Created ${created()} selected ${selected()}`}</Text>
    <Text>{command()}</Text>
    <Text>{finished() ? "Command finished" : "Command ready"}</Text>
    <PanelAction label="Open loan" onPress={() => controller.openResult({ instance: "one",
      ref: { type: "application", key: { session: "s", kind: "application", id: "loan" }, revision: "1" } })} />
    <PanelAction label="Replace instance" onPress={() => controller.applicationChanged("two")} />
    <PanelAction label="Open A" onPress={() => open("A")} />
    <PanelAction label="Background" onPress={() => foreground.set(false)} />
    <PanelAction label="Foreground" onPress={() => foreground.set(true)} />
    <PanelAction label="Hide" onPress={() => { controller.hide(() => transitions.update(n => n + 1)); }} />
    <PanelAction label="Reset" onPress={() => { controller.reset(() => transitions.update(n => n + 1)); }} />
    <PanelAction label="Revoke" onPress={() => enabled.set(false)} />
    <PanelAction label="Finish read" onPress={() => release?.()} />
    <Text>{`Transitions ${transitions()}`}</Text>
    <Text>{`Reads ${reads()} writes ${writes()}`}</Text>
  </View>;
  function Editor() {
    const id = controller.resource()!.key.id;
    const draft = signal(controller.viewport()?.draft ?? "");
    const selection = signal(controller.viewport()?.selection ?? "none");
    const valid = signal(true);
    const scroll = signal(0);
    controller.capture(() => {
      if (valid()) captured.set(`${scroll()} ${draft()}`.trimEnd());
      return { scroll: scroll(), zoom: valid() ? 1 : 0, draft: draft(), selection: selection() };
    });
    return <View class="flex-1">
      <Text>{`Editor ${id}`}</Text>
      <Canvas accessibilityLabel="Drawing" class="h-12" draw={() => {}} onWheel={() => {
        controller.interact(); scroll.update(n => n + 1);
      }} />
      <Text>{`Scrolled ${scroll()}`}</Text>
      <PanelInput accessibilityLabel="Draft" value={draft()} onChange={({ value }) => { controller.interact(); draft.set(value); }} />
      <Text>{`Selected ${selection()}`}</Text>
      <PanelAction label="Select shape" onPress={() => { controller.interact(); selection.set("shape"); }} />
      <PanelAction label="Break capture" onPress={() => valid.set(false)} />
      <PanelAction label="Repair capture" onPress={() => valid.set(true)} />
      <PanelAction label="Open B" onPress={() => open("B")} />
      <PanelAction label="Open missing" onPress={() => open("missing")} />
      <PanelAction label="Open slow" onPress={() => open("slow")} />
    </View>;
  }
  return <Workbench controller={controller} sdk={sdk} t={t} hidden={false} preferredWidth={420} onCommitWidth={() => {}}
    band={null} main={main} render={{ canvas: () => <Editor />, catalog: () => <Text>Loan summary</Text> } as Parameters<typeof Workbench>[0]["render"]} />;
}
mount(Fixture);
