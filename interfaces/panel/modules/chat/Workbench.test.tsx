import { expect, open, test } from "nsh/test";
import { projectPanelView } from "../../shell/view";
import { labels, restoreOpener, visibleViewer } from "./Workbench";

const workspace = projectPanelView({ revision: 4, declarations: [], project_context: { generation: 3, project_id: null } }, null, {
  state: "connected", endpoint: "ipc", subject: "owner", pairing: false,
  workspace_v1: false, native_browser_workspace: true, workspace_tray: true,
}, 3).workspace;

test("workspace dispatch covers Rust view keys", () => {
  expect(Object.keys(labels)).toEqual([...workspace.map(row => row.id), "design_draft", "sheet", "document", "trade", "catalog"]);
});
for (const view of workspace) {
  test(`workspace mounts ${view.id} only while enabled`, () => {
    expect(visibleViewer(view.id, workspace, true)).toBe(view.id);
    expect(visibleViewer(view.id, [{ ...view, status: "disabled" }], true)).toBe(null);
  });
}

test("workspace restores visible opener", () => {
  let focus = "";
  const original = () => { focus = "files"; };
  const composer = () => { focus = "composer"; };
  restoreOpener(true, original, composer);
  expect(focus).toBe("files");
  restoreOpener(false, original, composer);
  expect(focus).toBe("composer");
});

test("workspace releases hidden viewers", () => {
  let hiddenFrameRequests = 0;
  for (const view of workspace) {
    if (visibleViewer(view.id, workspace, false)) hiddenFrameRequests++;
  }
  expect(hiddenFrameRequests).toBe(0);
});

for (const generation of [3, -1]) test(`workspace checks a named native tab before the first conversation (generation ${generation})`, async () => {
  const tabs = ["other", "chosen"].map(id => ({ id, generation, engine: "native", url: `https://${id}.test` }));
  const requests: unknown[] = [];
  const app = await open("../../App.tsx", { platform: "macos", width: 1300, height: 900, host: { handlers: {
    "aleph.connection": () => ({ state: "connected", endpoint: "desktop-ipc", subject: "owner", pairing: false,
      workspace_v1: false, native_browser_workspace: true }),
    "aleph.rpc": ({ method, params }: { method: string; params: { action?: string } }) => {
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "agents.list") return { result: { agents: [{ id: "main", name: "Main Agent" }], default_id: "main" } };
      if (method === "sessions.list") return { result: { sessions: [], count: 0 } };
      if (method === "browser.workspace") {
        requests.push(params);
        return { result: params.action === "list" ? { type: "tabs", tabs } : { type: "tab", tab: tabs[1] } };
      }
      return { error: { code: -32601, message: "Unavailable" } };
    },
  } } });
  await app.waitFor("label:Message");
  await app.type("label:Message", "/browser chosen");
  await app.submit("label:Message");
  expect(requests[0]).toEqual({ action: "list" });
  if (generation < 0) {
    await app.waitFor("Browser resource unavailable.");
    expect(app.value("label:Message")).toBe("/browser chosen");
    expect(requests).toHaveLength(1);
    return;
  }
  await app.waitFor("label:Browser address");
  expect(app.value("label:Browser address")).toBe(tabs[1].url);
  expect(requests[1]).toEqual({ action: "tab", tab: "chosen", generation: 3, command: { action: "frame" } });
  expect(app.value("label:Message")).toBe("");
});
