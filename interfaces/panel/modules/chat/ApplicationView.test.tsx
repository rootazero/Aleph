import { expect, open, test } from "nsh/test";
import { connectionChanged, readConnection } from "../../shell/panelRpc";
import { readApplications } from "./ApplicationView";

const host = { state: "connected", endpoint: "ipc", subject: "owner", pairing: false,
  live_events: true, workspace_v1: true, workspace_apps_v1: true };
test("application summaries require a live negotiated workspace and change generation", () => {
  const ready = readConnection(host)!;
  expect(ready.workspace_apps_v1).toBe(true);
  for (const change of [{ state: "disconnected" }, { live_events: false }, { workspace_v1: false },
    { workspace_apps_v1: false }, { workspace_apps_v1: 1 }, { workspace_apps_v1: undefined }]) {
    const other = readConnection({ ...host, ...change })!;
    expect(other.workspace_apps_v1 === true).toBe(false);
    expect(connectionChanged(ready, other)).toBe(true);
  }
});

for (const width of [390, 1100]) for (const zh of [true, false]) {
  test(`application summary history ${width} ${zh}`, async () => {
    const app = await open("./ApplicationView.fixture.tsx", { platform: "macos", width, height: 900, locale: zh ? "zh-Hans" : "en-US" });
    await app.waitFor("Head");
    expect(app.shows(zh ? "模拟应用" : "Simulated applications")).toBe(true);
    expect(app.shows(zh ? "远程连接只读" : "Read-only on remote connections")).toBe(true);
    await app.press(zh ? "更多应用" : "More applications");
    await app.waitFor("Next page");
    await app.press(zh ? "查看 A" : "View A");
    await app.waitFor("Current");
    await app.press(zh ? "版本历史" : "Version history");
    await app.waitFor("history 3");
    await app.press(zh ? "更早版本" : "Older versions");
    await app.waitFor("Earlier");
    expect(app.shows("Current")).toBe(true);
    await app.press(zh ? "查看版本 2" : "View version 2");
    await app.waitFor("Historical");
    expect(app.shows(zh ? "返回应用列表" : "Back to applications")).toBe(true);
    await app.press("empty");
    await app.waitFor(zh ? "此版本已失效或不可访问" : "This version is no longer available");
    expect(app.shows("Head")).toBe(false);
    expect(app.shows("Historical")).toBe(false);
  });
}
for (const change of ["normal", "revoke", "replace", "disconnect"]) test(`application ignores delayed summaries on ${change}`, async () => {
  const app = await open("./ApplicationView.fixture.tsx", { platform: "macos", width: 390, height: 900, locale: "en-US" });
  await app.waitFor("Head");
  await app.press("delay");
  await app.waitFor("2 reads");
  expect(app.shows("Head")).toBe(false);
  await app.press(change);
  const current = change === "normal" || change === "replace";
  if (current) await app.waitFor("Head");
  await app.press("release");
  expect(app.shows("Late")).toBe(false);
  expect(app.shows("Head")).toBe(current);
});
test("application retry and empty state", async () => {
  const app = await open("./ApplicationView.fixture.tsx", { platform: "macos", width: 390, height: 900, locale: "en-US" });
  await app.waitFor("Head");
  await app.press("error");
  await app.waitFor("Retry");
  expect(app.shows("secret")).toBe(false);
  await app.press("Retry");
  await app.waitFor("Head");
  await app.press("empty");
  await app.waitFor("No applications available");
});


const context = { session: "s", instance: "live" };
const key = { session: "s", kind: "application", id: "A" };
const row = { key, revision: "9", summary: "<p>Hello</p>", runnable: true };
const page = (...items: unknown[]) => ({ session_instance: "live", items });
const heads = { kind: "heads" } as const;
const versions = { kind: "versions", id: "A" } as const;
const exact = { kind: "exact", id: "A", revision: "9" } as const;
function reader(result: unknown, state = host) {
  const calls: unknown[] = [];
  return { active: () => true, connection: () => readConnection(state)!, workspaceGeneration: () => 1, calls,
    async invokeOnConnection(method: string, params?: Record<string, unknown>) { calls.push({ method, params }); return result; } };
}
async function rejected(request: Promise<unknown>) {
  let failed = false;
  try { await request; } catch { failed = true; }
  expect(failed).toBe(true);
}
test("application reads only the requested identity with lossless cursors", async () => {
  const sdk = reader(page());
  const max = "18446744073709551615";
  for (const query of [heads, { ...heads, after: "A" }, versions, { ...versions, before: max }, { ...exact, revision: max }]) {
    expect(await readApplications(sdk, context, query)).toEqual([]);
  }
  expect(sdk.calls).toEqual([{ action: "summary" }, { action: "summary", after: "A" }, { action: "versions", key },
    { action: "versions", key, before: max }, { action: "summary", key, revision: max }]
    .map(params => ({ method: "workbench.application", params: { ...context, ...params } })));
  const summary = "中".repeat(682) + "ab";
  const result = await readApplications(reader(page({ ...row, revision: max, summary })), context, { ...exact, revision: max });
  expect(result[0].summary).toBe(summary);
  expect(result[0].revision).toBe(max);
  expect((await readApplications(reader(page({ ...row, revision: "10" }, row)), context, versions)).length).toBe(2);
});
test("application rejects invalid contexts and revisions before RPC", async () => {
  const sdk = reader(page());
  for (const revision of ["", "0", "01", "-1", "1.2", "1e1", "18446744073709551616", "9 "]) {
    await rejected(readApplications(sdk, context, { ...exact, revision }));
    await rejected(readApplications(sdk, context, { ...versions, before: revision }));
    await rejected(readApplications(reader(page({ ...row, revision })), context, heads));
  }
  await rejected(readApplications(sdk, context, { ...heads, after: "bad/id" }));
  await rejected(readApplications(sdk, context, { ...versions, id: "a".repeat(65) }));
  await rejected(readApplications(sdk, { ...context, instance: " " }, heads));
  await rejected(readApplications(sdk, { ...context, instance: "中".repeat(86) }, heads));
  expect(sdk.calls).toEqual([]);
  for (const change of [{ endpoint: "" }, { subject: "" }, { workspace_apps_v1: false }, { live_events: false }, { workspace_v1: false }]) {
    const denied = reader(page(), { ...host, ...change });
    await rejected(readApplications(denied, context, heads));
    expect(denied.calls).toEqual([]);
  }
});
test("application refuses malformed pages, bundles, mismatched identities and repeated cursors", async () => {
  const other = { ...row, key: { ...key, id: "B" } };
  const newer = { ...row, revision: "10" };
  for (const bad of [null, [], {}, { ...page(), session_instance: "old" }, { ...page(), html: "<p>" },
    page(...Array.from({ length: 17 }, (_, i) => ({ ...row, key: { ...key, id: `a${i + 10}` } }))),
    page(other, row), page(row, row), page({ ...row, assets: [] }), page({ ...row, revision: 1 }),
    page({ ...row, summary: "中".repeat(683) }), page({ ...row, summary: "  " }), page({ ...row, runnable: false }),
    page({ ...row, reason: "runtime_unavailable" }), page({ ...row, runnable: false, reason: "secret" }),
    page({ ...row, key: { ...key, session: "other" } }), page({ ...row, key: { ...key, kind: "document" } })]) {
    await rejected(readApplications(reader(bad), context, heads));
  }
  for (const bad of [page(other), page(row, other), page(row, row), page(row, newer)]) {
    await rejected(readApplications(reader(bad), context, versions));
  }
  for (const bad of [page(other), page(newer), page(row, row)]) await rejected(readApplications(reader(bad), context, exact));
  await rejected(readApplications(reader(page(row)), context, { ...heads, after: "A" }));
  await rejected(readApplications(reader(page(row)), context, { ...versions, before: "9" }));
  await rejected(readApplications(reader(page(newer)), context, { ...versions, before: "9" }));
});

test("application refresh cancels history and retains the exact selection", async () => {
  const app = await open("./ApplicationView.fixture.tsx", { platform: "macos", width: 390, height: 900, locale: "en-US" });
  await app.waitFor("Head");
  await app.press("View A");
  await app.waitFor("Current");
  await app.press("delay next");
  await app.press("Version history");
  await app.waitFor("3 reads");
  await app.press("normal");
  await app.waitFor("4 reads");
  await app.waitFor("Current");
  await app.press("release");
  expect(app.shows("Late")).toBe(false);
  await app.press("Version history");
  await app.waitFor("history 17");
  expect(app.shows("history 18")).toBe(false);
  expect(app.shows("Current")).toBe(true);
  await app.press("Back to applications");
  await app.waitFor("Head");
  expect(app.shows("6 reads")).toBe(true);
});

test("application displays a long summary as literal text", async () => {
  const app = await open("./ApplicationView.fixture.tsx", { platform: "macos", width: 390, height: 900, locale: "zh-Hans" });
  await app.waitFor("Head");
  await app.press("long");
  await app.waitFor("<strong>Summary</strong>\n" + "摘要 ".repeat(280));
  await app.press("查看 A");
  await app.waitFor("Current");
});

for (const accept of [true, false]) test(`application snapshots delayed queries, original response ${accept}`, async () => {
  const query = { ...versions, id: "A", before: "9" };
  const result = { ...row, key: { ...key, id: accept ? "A" : "B" }, revision: accept ? "8" : "15" };
  let release!: (result: unknown) => void;
  const sdk = reader(new Promise(resolve => { release = resolve; }));
  const request = readApplications(sdk, context, query);
  expect(sdk.calls).toEqual([{ method: "workbench.application", params: { ...context, action: "versions", key, before: "9" } }]);
  query.id = "B";
  query.before = "20";
  release(page(result));
  if (accept) expect((await request)[0].revision).toBe("8");
  else await rejected(request);
});

test("application snapshots head cursor and exact revision", async () => {
  const list = { ...heads, after: "A" };
  const one = { ...exact, revision: "8" };
  const fromList = readApplications(reader(page(row)), context, list);
  const fromExact = readApplications(reader(page(row)), context, one);
  list.after = "0";
  one.revision = "9";
  await rejected(fromList);
  await rejected(fromExact);
});

for (const field of ["summary", "session", "instance"]) test(`application matches Rust Unicode whitespace for ${field}`, async () => {
  for (const value of ["\u0085", "\uFEFF"]) {
    const owner = field === "summary" ? context : { ...context, [field]: value };
    const item = { ...row, key: { ...key, session: owner.session }, summary: field === "summary" ? value : "Summary" };
    const sdk = reader({ session_instance: owner.instance, items: [item] });
    const request = readApplications(sdk, owner, heads);
    if (value === "\u0085") {
      await rejected(request);
      if (field !== "summary") expect(sdk.calls.length).toBe(0);
    } else expect((await request)[0].summary).toBe(item.summary);
  }
});

const fixture = () => open("./ApplicationView.fixture.tsx", { platform: "macos", width: 1100, height: 900, locale: "en-US" });
for (const change of ["grant", "generation"]) test(`application drops old response after ${change}`, async () => {
  const app = await fixture();
  await app.waitFor("Head");
  await app.press("delay");
  await app.waitFor("2 reads");
  if (change === "grant") await app.press("revoke");
  await app.press(change);
  await app.waitFor("3 reads");
  await app.waitFor("Head");
  await app.press("release");
  expect(app.shows("Late")).toBe(false);
  expect(app.shows("Head")).toBe(true);
});

for (const label of ["Back to applications", "Version history", "Older versions", "Retry", "More applications", "View A"]) {
  test(`application ignores old ${label} after renewed authorization`, async () => {
    const app = await fixture();
    const list = label === "More applications" || label === "View A";
    const history = label === "Older versions" || label === "Retry";
    await app.waitFor("Head");
    if (!list) await app.press("View A");
    for (const renewed of [false, true]) {
      if (renewed) {
        await app.press("revoke");
        await app.press("grant");
      }
      await app.waitFor(list ? "Head" : "Current");
      if (history) {
        await app.press("Version history");
        await app.waitFor("Older versions");
        if (label === "Retry") {
          await app.press("fail next");
          await app.press("Older versions");
          await app.waitFor("Retry");
        }
      }
      if (!renewed) await app.press(`save ${label}`);
    }
    const reads = list ? 2 : !history ? 3 : label === "Retry" ? 7 : 5;
    await app.waitFor(`${reads} reads`);
    await app.press("replay");
    expect(app.shows(`${reads} reads`)).toBe(true);
    expect(app.shows(label)).toBe(true);
    await app.press(label);
    await app.waitFor(`${reads + 1} reads`);
  });
}

test("application retries history page with original before and keeps selected version", async () => {
  const app = await fixture();
  await app.waitFor("Head");
  await app.press("View A");
  await app.waitFor("Current");
  await app.press("Version history");
  await app.waitFor("history 3");
  await app.press("fail next");
  await app.press("Older versions");
  await app.waitFor("Retry");
  expect(app.shows("versions 3")).toBe(true);
  expect(app.shows("history 3")).toBe(true);
  await app.press("Retry");
  await app.waitFor("Earlier");
  expect(app.shows("versions 3")).toBe(true);
  expect(app.shows("5 reads")).toBe(true);
  expect(app.shows("Current")).toBe(true);
});

test("application ignores back retained across instance replacement", async () => {
  const app = await fixture();
  await app.waitFor("Head");
  await app.press("View A");
  await app.waitFor("Current");
  await app.press("save Back to applications");
  await app.press("replace");
  await app.waitFor("3 reads");
  await app.waitFor("Current");
  await app.press("replay");
  expect(app.shows("Current")).toBe(true);
  expect(app.shows("3 reads")).toBe(true);
  await app.press("Back to applications");
  await app.waitFor("Head");
});

test("application consumes each retry only once even for a repeated failure", async () => {
  const app = await fixture();
  await app.waitFor("Head");
  await app.press("error");
  await app.waitFor("Retry");
  await app.press("save Retry");
  await app.press("fail next");
  await app.press("Retry");
  await app.waitFor("3 reads");
  await app.waitFor("Retry");
  await app.press("replay");
  expect(app.shows("3 reads")).toBe(true);
  expect(app.shows("Retry")).toBe(true);
  await app.press("Retry");
  await app.waitFor("Head");
  expect(app.shows("4 reads")).toBe(true);
});
