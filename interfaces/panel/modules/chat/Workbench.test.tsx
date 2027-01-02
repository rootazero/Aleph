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

async function failedCapture(target = "Open B") {
  const app = await open("./WorkbenchLeave.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.waitFor("Editor A");
  await app.type("label:Draft", "private");
  await app.press("Select shape");
  await app.press("Break capture");
  await app.press(target);
  await app.waitFor("Discard");
  expect(app.shows("Reads 0 writes 0")).toBe(true);
  return app;
}

test("failed capture cancel keeps the draft and selection", async () => {
  const app = await failedCapture();
  await app.press("Cancel");
  expect(app.shows("Discard")).toBe(false);
  expect(app.shows("Editor A")).toBe(true);
  expect(app.shows("Selected shape")).toBe(true);
  expect(app.value("label:Draft")).toBe("private");
  expect(app.shows("Reads 0 writes 0")).toBe(true);
});

test("failed capture save retries and resumes the original read once", async () => {
  const app = await failedCapture();
  await app.press("Save");
  expect(app.shows("Discard")).toBe(true);
  expect(app.shows("Reads 0 writes 0")).toBe(true);
  await app.press("Repair capture");
  await app.press("Save");
  await app.waitFor("Editor B");
  await app.press("Open A");
  await app.waitFor("Editor A");
  expect(app.value("label:Draft")).toBe("private");
  expect(app.shows("Selected shape")).toBe(true);
  expect(app.shows("Reads 1 writes 0")).toBe(true);
});

test("failed capture discard is scoped to one leave even if the read fails", async () => {
  const app = await failedCapture("Open missing");
  await app.press("Discard");
  await app.waitFor("Cannot open this resource");
  expect(app.shows("Editor A")).toBe(true);
  await app.type("label:Draft", " more");
  await app.press("Open B");
  expect(app.shows("Discard")).toBe(true);
  expect(app.shows("Reads 1 writes 0")).toBe(true);
  await app.press("Discard");
  await app.waitFor("Editor B");
  await app.press("Open A");
  await app.waitFor("Editor A");
  expect(app.value("label:Draft")).toBe("");
  expect(app.shows("Reads 2 writes 0")).toBe(true);
});

test("failed capture prompt cannot prevent revocation", async () => {
  const app = await failedCapture();
  await app.press("Revoke");
  await app.waitUntil(() => !app.shows("Editor A"));
  expect(app.shows("Discard")).toBe(false);
  expect(app.shows("label:Draft")).toBe(false);
  expect(app.shows("Reads 0 writes 0")).toBe(true);
});

test("failed capture discard does not cover edits made while the next read is pending", async () => {
  const app = await failedCapture("Open slow");
  await app.press("Discard");
  await app.waitFor("Reads 1 writes 0");
  await app.type("label:Draft", " more");
  await app.press("Finish read");
  await app.waitUntil(() => app.shows("Discard") || app.shows("Editor slow"));
  expect(app.shows("Discard")).toBe(true);
  await app.press("Cancel");
  expect(app.shows("Editor A")).toBe(true);
  expect(app.value("label:Draft")).toBe("private more");
  expect(app.shows("Selected shape")).toBe(true);
  expect(app.shows("Reads 1 writes 0")).toBe(true);
});

test("failed capture prompt expires when another manual choice succeeds", async () => {
  const app = await failedCapture("Open missing");
  await app.press("Repair capture");
  await app.press("Open B");
  await app.waitFor("Editor B");
  expect(app.shows("Discard")).toBe(false);
  expect(app.shows("Reads 1 writes 0")).toBe(true);
});

test("failed capture close can discard without saving old content", async () => {
  const app = await failedCapture("Close");
  await app.press("Discard");
  await app.waitUntil(() => !app.shows("Editor A"));
  await app.press("Open A");
  await app.waitFor("Editor A");
  expect(app.value("label:Draft")).toBe("");
  expect(app.shows("Reads 0 writes 0")).toBe(true);
});

for (const action of ["Hide", "Reset"]) test(`failed capture ${action} can be cancelled before leaving`, async () => {
  const app = await failedCapture(action);
  expect(app.shows("Transitions 0")).toBe(true);
  await app.press("Cancel");
  expect(app.shows("Editor A")).toBe(true);
  expect(app.value("label:Draft")).toBe("private");
  expect(app.shows("Selected shape")).toBe(true);
  expect(app.shows("Transitions 0")).toBe(true);
  await app.press(action);
  await app.press("Repair capture");
  await app.press("Save");
  await app.waitUntil(() => !app.shows("Editor A"));
  expect(app.shows("Transitions 1")).toBe(true);
  await app.press("Open A");
  await app.waitFor("Editor A");
  expect(app.value("label:Draft")).toBe("private");
  expect(app.shows("Reads 0 writes 0")).toBe(true);
});

test("failed capture background suspension keeps the editor until foreground returns", async () => {
  const app = await failedCapture();
  await app.press("Cancel");
  await app.press("Background");
  await app.waitUntil(() => !app.shows("Editor A"));
  await app.press("Foreground");
  await app.waitFor("Editor A");
  expect(app.value("label:Draft")).toBe("private");
  expect(app.shows("Selected shape")).toBe(true);
});

for (const choice of ["Cancel", "Save", "Discard", "Revoke", "Change session"]) test(`new command waits for workbench leave before ${choice}`, async () => {
  const app = await open("./WorkbenchLeave.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.waitFor("Editor A");
  await app.type("label:Draft", "private");
  await app.press("Break capture");
  await app.press("Submit new");
  await app.waitUntil(() => app.shows("Discard") || app.shows("Command finished"));
  expect(app.shows("Created 0 selected 0")).toBe(true);
  expect(app.shows("/new topic")).toBe(true);
  if (choice === "Save") {
    await app.press("Save");
    expect(app.shows("Created 0 selected 0")).toBe(true);
    await app.press("Repair capture");
  }
  await app.press(choice);
  await app.waitFor("Command finished");
  const accepted = choice === "Save" || choice === "Discard";
  expect(app.shows(accepted ? "Created 1 selected 1" : "Created 0 selected 0")).toBe(true);
  expect(app.shows("/new topic")).toBe(!accepted);
  if (choice === "Cancel") expect(app.value("label:Draft")).toBe("private");
});

for (const choice of ["Wheel", "Save", "Cancel", "Revoke", "Change session"]) test(`new command delayed response after ${choice}`, async () => {
  const app = await open("./WorkbenchLeave.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.waitFor("Editor A");
  await app.press("Delay new");
  await app.waitFor("Created 1 selected 0");
  await app.wheel("label:Drawing", { y: 80 });
  await app.waitFor("Scrolled 1");
  const prompt = choice === "Save" || choice === "Cancel";
  if (prompt) {
    await app.type("label:Draft", "later");
    await app.press("Break capture");
  } else if (choice !== "Wheel") await app.press(choice);
  await app.press("Complete new");
  if (prompt) {
    await app.waitUntil(() => app.shows("Discard") || app.shows("Command finished"));
    expect(app.shows("Discard")).toBe(true);
    if (choice === "Cancel") {
      await app.press("Cancel");
      await app.waitFor("Command finished");
      expect(app.value("label:Draft")).toBe("later");
      expect(app.shows("Created 1 selected 0")).toBe(true);
      await app.press("Submit new");
      await app.waitFor("Discard");
    }
    await app.press("Repair capture");
    await app.press("Save");
  }
  await app.waitFor("Command finished");
  if (choice === "Revoke" || choice === "Change session") {
    expect(app.shows("Created 1 selected 0")).toBe(true);
    return;
  }
  expect(app.shows("Created 1 selected 1")).toBe(true);
  expect(app.shows(prompt ? "Captured 1 later" : "Captured 1")).toBe(true);
  expect(app.shows("/new topic")).toBe(false);
});

test("workspace picker cancellation preserves the mounted draft and selection before a failed read", async () => {
  const app = await open("./WorkbenchLeave.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.type("label:Draft", "private");
  await app.press("Select shape");
  await app.press("id:workspace-title");
  await app.type("label:Search workspace", "missing");
  await app.waitFor("No matching results. Try a different search.");
  await app.keyboard.press("escape");
  await app.waitFor("Selected shape");
  expect(app.value("label:Draft")).toBe("private");
  await app.press("Open missing");
  await app.waitFor("Cannot open this resource");
  expect(app.count("Cannot open this resource")).toBe(1);
  expect(app.value("label:Draft")).toBe("private");
});

for (const replaced of [true, false]) test(`workspace instance background replacement ${replaced}`, async () => {
  const app = await open("./WorkbenchInstance.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.waitFor("1 reads A");
  await app.press("Background");
  await app.waitFor("1 reads closed");
  if (replaced) await app.press("Replace");
  await app.press("Offer B");
  await app.press("Inspect");
  await app.press("Foreground");
  expect(app.shows(replaced ? "1 reads closed" : "2 reads A")).toBe(true);
  expect(app.shows(replaced ? "0 recent none" : "1 recent one")).toBe(true);
  expect(app.shows(replaced ? "Pane closed" : "Pane open")).toBe(true);
});

for (const outcome of ["same", "replaced", "failed"]) test(`workspace instance delayed manual after ${outcome} offer`, async () => {
  const app = await open("./WorkbenchInstance.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Delay A");
  await app.press("Open A");
  await app.waitFor("1 reads closed");
  if (outcome !== "same") await app.press("Replace");
  if (outcome === "failed") await app.press("Fail B");
  await app.press("Offer B");
  await app.press("Release A");
  await app.press("Inspect");
  expect(app.shows(outcome === "replaced" ? "1 reads closed" : "1 reads A")).toBe(true);
  expect(app.shows(outcome === "replaced" ? "1 recent none" : outcome === "same" ? "2 recent one" : "1 recent one")).toBe(true);
});

test("workspace instance replacement clears content and recent location after newer offer fails", async () => {
  const app = await open("./WorkbenchInstance.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open A");
  await app.waitFor("1 reads A");
  await app.press("Replace");
  await app.press("Delay offers");
  await app.press("Offer B");
  await app.press("Offer C");
  await app.press("Release B");
  await app.press("Inspect");
  expect(app.shows("Pane closed")).toBe(true);
  expect(app.shows("1 reads closed")).toBe(true);
  expect(app.shows("0 recent none")).toBe(true);
  await app.press("Reject C");
  await app.press("Inspect");
  expect(app.shows("1 reads closed")).toBe(true);
  expect(app.shows("0 recent none")).toBe(true);
});

for (const outcome of ["single", "failed C", "successful C", "stale A"]) test(`workspace replacement validates pending manual navigation with ${outcome}`, async () => {
  const app = await open("./WorkbenchInstance.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open D");
  await app.waitFor("0 reads D");
  if (outcome !== "stale A") await app.press("Replace");
  await app.press("Delay A");
  await app.press("Open A");
  await app.waitFor("1 reads D");
  if (outcome === "stale A") await app.press("Replace");
  await app.press("Delay offers");
  await app.press("Offer B");
  if (outcome !== "single") await app.press("Offer C");
  await app.press("Release B");
  await app.press("Inspect");
  expect(app.shows("Pane closed")).toBe(true);
  expect(app.shows("0 recent none")).toBe(true);
  if (outcome === "failed C") await app.press("Reject C");
  if (outcome === "successful C") await app.press("Release C");
  await app.press("Release A");
  await app.press("Inspect");
  if (outcome === "stale A") {
    expect(app.shows("1 reads closed")).toBe(true);
    expect(app.shows("Pane closed")).toBe(true);
    expect(app.shows("0 recent none")).toBe(true);
    return;
  }
  expect(app.shows("1 reads A")).toBe(true);
  expect(app.shows("Pane open")).toBe(true);
  expect(app.shows(outcome === "successful C" ? "2 recent two" : "1 recent two")).toBe(true);
});

for (const manual of [false, true]) test(`workspace pending offer after replacement ${manual ? "yields to a new manual choice" : "opens the newer grant"}`, async () => {
  const app = await open("./WorkbenchInstance.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open D");
  await app.waitFor("0 reads D");
  await app.press("Replace");
  await app.press("Delay offers");
  await app.press("Offer B");
  await app.press("Offer C");
  await app.press("Release B");
  await app.press("Inspect");
  expect(app.shows("Pane closed")).toBe(true);
  expect(app.shows("0 recent none")).toBe(true);
  if (manual) await app.press("Open A");
  await app.press("Release C");
  await app.press("Inspect");
  expect(app.shows(manual ? "1 reads A" : "0 reads C")).toBe(true);
  expect(app.shows("1 recent two")).toBe(true);
});

for (const choice of ["Cancel", "Discard", "replacement"]) test(`failed capture before application ${choice}`, async () => {
  const app = await open("./WorkbenchLeave.fixture.tsx", { platform: "macos", width: 1300, height: 900 });
  await app.press("Open loan");
  await app.waitFor("Loan summary");
  await app.press("Open A");
  await app.type("label:Draft", "private");
  await app.press("Select shape");
  await app.press("Break capture");
  await app.press("id:workspace-title");
  await app.press("loan · Version 1");
  await app.waitFor("Discard");
  expect(app.shows("Reads 1 writes 0")).toBe(true);
  if (choice === "replacement") {
    await app.press("Replace instance");
    expect(app.shows("Discard")).toBe(false);
  } else await app.press(choice);
  if (choice === "Discard") {
    await app.waitFor("Loan summary");
    expect(app.shows("Reads 2 writes 0")).toBe(true);
  } else {
    expect(app.shows("Reads 1 writes 0")).toBe(true);
    expect(app.shows("Editor A")).toBe(true);
    expect(app.value("label:Draft")).toBe("private");
    expect(app.shows("Selected shape")).toBe(true);
  }
});
