import { createPanelI18n } from "../../i18n";
import { mount, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { Changes } from "./Changes";

function Fixture() {
  const i18n = createPanelI18n(() => "zh-Hans");
  const tree = signal("A");
  const status = signal("");
  let version = 1;
  let revoked = false;
  let limited = false;
  let settle = () => {};
  let reconnect = () => {};
  let projectChanged = () => {};
  let finishCheck = () => {};
  const sdk = {
    active: () => true,
    connection: () => ({ state: "connected", subject: "owner", voice_binding: String(version) }),
    subscribe(fn: () => void) { reconnect = fn; return () => {}; },
    on(topic: string, fn: (event: unknown) => void) {
      if (topic === "projects.changed") projectChanged = () => fn({ topic, data: { project_id: "project" } });
      return () => {};
    },
    async invoke(method: string, params: Record<string, string>) {
      if (limited) { limited = false; throw { code: -32002, data: { retry_after_ms: 600 } }; }
      if (revoked) {
        status.set("Checking access");
        await new Promise<void>((resolve) => { finishCheck = resolve; });
        throw new Error("access denied");
      }
      if (method === "worktrees.get") return { id: params.worktree_id, project_id: "project", revision: version };
      const { id, file_id, cursor } = params;
      const generation = `${id}-${version}`;
      if (method === "worktrees.changes") {
        const names = cursor ? ["more"] : ["slow", "fast"];
        return { id, generation, next_cursor: cursor ? null : "next", files: names.map((name) => ({
          file_id: name, path: `${id}-${name}`, scope: "cumulative", status: "M",
        })) };
      }
      if (method !== "worktrees.diff") throw new Error(method);
      if (file_id === "slow" || (file_id === "fast" && cursor)) {
        status.set(`Pending ${id}`);
        await new Promise<void>((resolve) => { settle = resolve; });
        status.set(`Settled ${id}`);
      }
      const header = cursor ? "" : "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1 +1,2 @@\n-before\n";
      return { id, generation, file_id, patch: `${header}+${generation}-${file_id}-${cursor ?? 0}\n`,
        binary: false, truncated: false, next_cursor: cursor ? null : 1 };
    },
  } as unknown as PanelSdk;
  return <View class="flex-1">
    <View class="flex-row">
      <PanelAction label="English" onPress={() => i18n.setGatewayLanguage("en")} />
      <PanelAction label="Switch" onPress={() => tree.set(tree() === "A" ? "B" : "A")} />
      <PanelAction label="Settle" onPress={() => settle()} />
      <PanelAction label="Reconnect" onPress={() => { version++; reconnect(); }} />
      <PanelAction label="Revoke" onPress={() => { revoked = true; projectChanged(); }} />
      <PanelAction label="Throttle" onPress={() => { limited = true; }} />
      <PanelAction label="Deny" onPress={() => finishCheck()} />
      <Text>{status()}</Text>
    </View>
    <Changes t={i18n.t} sdk={sdk} worktreeId={tree} />
  </View>;
}
mount(Fixture);
