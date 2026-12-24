import { createPanelI18n } from "../../i18n";
import { mount, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { TaskMemory } from "./memory";
import type { Snapshot } from "./selection";
import { Workbench } from "./Workbench";

function Fixture() {
  const i18n = createPanelI18n(() => "en");
  const memory = new TaskMemory(() => {}, () => {});
  const sends = signal(0), saved = signal("");
  let tree: Snapshot | undefined, lostKey = "";
  const sdk = {
    active: () => true, connectionScope: () => "local", connection: () => ({ state: "connected", subject: "owner" }),
    on: () => () => {}, subscribe: () => () => {},
    async invoke(method: string, params: Record<string, string>) {
      if (method === "worktrees.refresh" || method === "worktrees.list") return tree ? [tree] : [];
      if (method === "gateway.metrics.run_concurrency") return { running_sessions: [] };
      if (method === "worktrees.create") {
        if (tree && lostKey === params.operation_id) return tree;
        tree = { id: "one", project_id: "project", creator_id: "owner", state: "ready", title: params.title,
          revision: 1, path: "one", branch: "one", base_ref: "main", base_commit: "base", resources: [{ kind: "session", id: "s" }] };
        if (params.title === "Lost") {
          lostKey = params.operation_id;
          memory.runs.restore("s", "previous", "running");
          memory.runs.receive({ topic: "stream.run_complete", data: { session_key: "s", run_id: "previous" } });
          throw Error("Lost creation receipt");
        }
        return tree;
      }
      if (method === "worktrees.rename" && tree) {
        saved.set(`${params.id}@${params.revision} ${params.title}`);
        tree = { ...tree, title: params.title, revision: tree.revision + 1 };
        return {};
      }
      throw Error(method);
    },
    async invokeOnConnection(method: string) {
      if (method !== "chat.send") throw Error(method);
      sends.update(n => n + 1);
      return { run_id: "new", session_key: "s" };
    },
  } as unknown as PanelSdk;
  return <View class="flex-1">
    <Text>Sends {sends()}</Text><Text>{saved()}</Text><Text>{memory.runs.status(["s"])}</Text>
    <PanelAction label="中文" onPress={() => i18n.setGatewayLanguage("zh")} />
    <PanelAction label="Remote rename" onPress={() => { if (tree) tree = { ...tree, title: "Remote", revision: tree.revision + 1 }; }} />
    <Workbench sdk={sdk} memory={memory} projectId="project" t={i18n.t} chatAvailable={() => true}
      renderRoom={(_, draft) => <Text>Draft {draft()}</Text>} />
  </View>;
}
mount(Fixture);
