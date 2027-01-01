import { locale, mount, signal, Text, View } from "nsh";
import { createPanelI18n } from "../../i18n";
import { PanelAction } from "../../ui";
import { ApplicationView, type ApplicationSelection } from "./ApplicationView";

function Fixture() {
  const { t } = createPanelI18n(locale);
  const context = signal<{ session: string; instance: string } | null>({ session: "s", instance: "live" });
  const selection = signal<ApplicationSelection | null>(null);
  const update = signal(0);
  const active = signal(true);
  const reads = signal(0);
  let mode = "normal";
  let release: (() => void) | undefined;
  const sdk = {
    active, workspaceGeneration: () => 1,
    connection: () => ({ state: "connected" as const, endpoint: "ipc", subject: "owner", pairing: false,
      live_events: true, workspace_v1: true, workspace_apps_v1: true as const }),
    async invokeOnConnection(method: string, p: Record<string, unknown> = {}) {
      reads.update(n => n + 1);
      const { instance, session, action, key, revision, after, before } = p;
      if (method !== "workbench.application" || session !== "s") throw Error("bad request");
      const item = (id: string, rev: string, summary: string) => ({ key: { session, kind: "application", id },
        revision: rev, summary, runnable: false, reason: "remote_read_only" });
      const next = mode;
      mode = "normal";
      if (next === "error") throw Error("secret");
      if (next === "delay") await new Promise<void>(resolve => { release = resolve; });
      function items() {
        if (next === "empty") return [];
        if (next === "delay") return [item("A", "17", "Late")];
        if (next === "long") return [item("A", "18", "<strong>Summary</strong>\n" + "摘要 ".repeat(280))];
        if (action === "versions") {
          if (before === "3") return [item("A", "2", "Earlier")];
          return Array.from({ length: 16 }, (_, i) => item("A", String(18 - i), `history ${18 - i}`));
        }
        if (action !== "summary") throw Error("unexpected action");
        if (key) {
          if (revision === "18") return [item("A", "18", "Current")];
          if (revision === "2") return [item("A", "2", "Historical")];
          return [];
        }
        if (after === "A15") return [item("B", "1", "Next page")];
        return [item("A", "18", "Head"), ...Array.from({ length: 15 }, (_, i) =>
          item(`A${String(i + 1).padStart(2, "0")}`, "1", "Other"))];
      }
      return { session_instance: instance, items: items() };
    },
  };
  return <View class="flex-1">
    <View class="flex-row flex-wrap">
      <Each of={["delay", "empty", "error", "normal", "long"]}>{name => <PanelAction label={name()} onPress={() => { mode = name(); update.update(n => n + 1); }} />}</Each>
      <PanelAction label="delay next" onPress={() => { mode = "delay"; }} />
      <PanelAction label="release" onPress={() => release?.()} />
      <PanelAction label="revoke" onPress={() => context.set(null)} />
      <PanelAction label="replace" onPress={() => context.set({ session: "s", instance: "new" })} />
      <PanelAction label="disconnect" onPress={() => active.set(false)} />
      <Text>{`${reads()} reads`}</Text>
    </View>
    <ApplicationView sdk={sdk} t={t} context={context} selection={selection} update={update} select={value => selection.set(value)} />
  </View>;
}
mount(Fixture);
