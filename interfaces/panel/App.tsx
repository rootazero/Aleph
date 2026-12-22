import { cleanup, host, locale, mount, platform, signal, Text, View } from "nsh";
import { PanelAction } from "./ui";
import { BrowserViewer } from "./modules/BrowserViewer";
import { FirstAIWizard } from "./shell/FirstAIWizard";
import { Shell } from "./shell/Shell";

type StartupConnection = { state: string; pairing?: boolean; first_ai_required?: boolean; native_browser_workspace?: boolean };

function NativeStartup() {
  const stage = signal<"connecting" | "unavailable" | "wizard" | "panel">("connecting");
  const chinese = () => locale().toLowerCase().startsWith("zh");
  let initial: StartupConnection | undefined;
  let welcome: "chat" | "tools" | undefined;
  let revision = 0;
  const receive = (connection: StartupConnection) => {
    ++revision;
    if (stage() === "panel") return;
    initial = connection;
    if (connection.pairing) stage.set("panel");
    else if (connection.state === "connecting") stage.set("connecting");
    else if (connection.state === "unavailable" || (connection.state !== "connected" && (connection.native_browser_workspace || stage() === "wizard"))) stage.set("unavailable");
    else if (connection.first_ai_required) stage.set("wizard");
    else stage.set("panel");
  };
  const unsubscribe = host.on<StartupConnection>("aleph.connection", receive);
  cleanup(() => { ++revision; unsubscribe(); });
  void host.call<StartupConnection>("aleph.connection", null).then(
    state => { if (!revision) receive(state); },
    () => { if (!revision) receive({ state: "unavailable" }); },
  );
  return <>
    <If when={stage() === "connecting"}><View class="flex-1 bg-background items-center justify-center"><Text class="text-foreground">Aleph</Text></View></If>
    <If when={stage() === "unavailable"}>
      <View class="flex-1 bg-background items-center justify-center gap-4">
        <Text class="text-foreground">{chinese() ? "无法连接本机 Aleph。请检查配置文件及其读取权限。" : "Cannot reach Aleph. Check the configuration file and its read permissions."}</Text>
        <PanelAction label={chinese() ? "重新连接" : "Reconnect"} onPress={() => { void host.call("aleph.connect", null).catch(() => stage.set("unavailable")); }} />
      </View>
    </If>
    <If when={stage() === "wizard"}><FirstAIWizard connected={chatOnly => {
      welcome = chatOnly ? "chat" : "tools";
      stage.set("panel");
    }} /></If>
    <If when={stage() === "panel"}><Shell initialConnection={initial} welcome={welcome} /></If>
  </>;
}

function App() {
  if (platform.os !== "web" && host.available()) return <NativeStartup />;
  const surface = signal<"panel" | "viewer" | null>(platform.os === "web" && host.available() ? null : "panel");
  if (surface() === null) {
    void host.call<"panel" | "viewer">("aleph.appSurface", null).then(
      (value) => surface.set(value === "viewer" ? "viewer" : "panel"),
      () => surface.set("panel"),
    );
  }
  return <>
    <If when={surface() === "viewer"}><BrowserViewer /></If>
    <If when={surface() === "panel"}><Shell /></If>
  </>;
}

mount(App);
