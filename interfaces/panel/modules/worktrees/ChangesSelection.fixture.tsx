import { createPanelI18n } from "../../i18n";
import { mount, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { Changes, type FileSelection } from "./Changes";

let poll = () => {};
const schedule = globalThis.setInterval;
globalThis.setInterval = ((callback: () => void, ms: number) => {
  if (ms === 15000) poll = callback;
  return schedule(callback, ms);
}) as typeof setInterval;

function Fixture() {
  const i18n = createPanelI18n(() => "zh-Hans");
  const memory: FileSelection = { id: "previous", scope: "cumulative", key: "deleted", index: 2 };
  const requests = signal("");
  let generation = "one", first = 0, next = 0, reads = 0;
  const sdk = {
    active: () => true,
    connection: () => ({ state: "connected" }),
    subscribe: () => () => {}, on: () => () => {},
    async invoke(method: string, { cursor, file_id }: Record<string, string>) {
      const id = "tree";
      if (method === "worktrees.get") return { id, project_id: "project", revision: 1 };
      if (method === "worktrees.changes") {
        if (cursor) next++; else first++;
        requests.set(`${first} first ${next} next ${reads} reads`);
        const file = (status: string, key: string, path = "file") => ({
          file_id: `${generation}-${status}`, selection_key: key, scope: "cumulative", status, path,
        });
        const files = generation === "ambiguous" ? [file("?", "deleted"), file("D", "deleted")]
          : cursor ? [generation === "gone" ? file("M", "other", "other") : file("D", "deleted")]
          : [file("M", "a", "a"), file("?", "replacement")];
        return { id, generation, files, next_cursor: cursor || generation === "ambiguous" ? null : "next" };
      }
      if (method !== "worktrees.diff") throw new Error(method);
      requests.set(`${first} first ${next} next ${++reads} reads`);
      return { id, generation, file_id, patch: `@@ -1 +1 @@\n-old\n+${file_id}\n`, next_cursor: null };
    },
  } as unknown as PanelSdk;
  return <View class="flex-1">
    <PanelAction label="Poll" onPress={() => poll()} />
    <PanelAction label="Remove" onPress={() => { generation = "gone"; poll(); }} />
    <PanelAction label="Ambiguous" onPress={() => { generation = "ambiguous"; poll(); }} />
    <Text>{requests()}</Text>
    <Changes t={i18n.t} sdk={sdk} worktreeId={() => "tree"} memory={memory} />
  </View>;
}
mount(Fixture);
globalThis.setInterval = schedule;
