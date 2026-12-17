import { expect, test } from "nsh/test";
import { projectPanelView } from "../../shell/view";
import { labels, restoreOpener, visibleViewer } from "./Workbench";

const workspace = projectPanelView({ revision: 4, declarations: [], project_context: { generation: 3, project_id: null } }, null, {
  state: "connected", endpoint: "ipc", subject: "owner", pairing: false,
  workspace_v1: false, native_browser_workspace: true, workspace_tray: true,
}, 3).workspace;

test("workspace dispatch covers Rust view keys", () => {
  expect(Object.keys(labels)).toEqual(workspace.map(row => row.id));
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
