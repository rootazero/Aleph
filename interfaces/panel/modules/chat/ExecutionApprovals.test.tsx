import { expect, open, test } from "nsh/test";
import { nativeApprovalActions, readNativeApprovals } from "./ExecutionApprovals";

const fixture = {
  id: "native-1", session_key: "s-1", host: "local-host", operation: "install",
  source: "vendor", scope: "fixture 1.0", origin: "channel", status: "needs_operator",
};

test("Native approval cards stay in the current session and require a typed state", () => {
  expect(readNativeApprovals([
    fixture,
    { ...fixture, id: "other", session_key: "s-2" },
    { ...fixture, id: "malformed", status: "allow-always" },
    { ...fixture, id: "untyped", operation: "command" },
  ], "s-1")).toEqual([fixture]);
  expect(readNativeApprovals(undefined, undefined)).toEqual([]);
  expect(readNativeApprovals([fixture], null)).toEqual([]);
});

test("Native approval offers recovery or cancellation without a grant action", () => {
  expect(nativeApprovalActions("needs_operator")).toEqual(["retry", "cancel"]);
  expect(nativeApprovalActions("awaiting_consent")).toEqual(["cancel"]);
  for (const status of ["verifying", "verified", "denied", "unavailable", "unknown"] as const) {
    expect(nativeApprovalActions(status)).toEqual([]);
  }
});

for (const width of [1024, 390]) {
  test(`Native approval displays scoped status and sends only recovery controls at ${width}px`, async () => {
    const endpoint = "https://aleph.test";
    const subject = "0123456789abcdef0123456789abcdef";
    const controls: unknown[] = [];
    let status = fixture.status;
    const app = await open("../../App.tsx", {
      platform: "macos", width, height: 844,
      storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({
        version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
      }) },
      host: { handlers: {
        "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false }),
        "aleph.rpc": ({ method, params }: { method: string; params: { id?: string; action?: string } }) => {
          switch (method) {
            case "health": return { result: { status: "healthy" } };
            case "general_config.get": return { result: { language: null } };
            case "panel.capabilities.snapshot": return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
            case "exec.approvals.pending": return { result: { pending: [], native: [{ ...fixture, status }] } };
            case "exec.native.control": {
              controls.push({ id: params.id, action: params.action });
              status = params.action === "retry" ? "awaiting_consent" : "denied";
              return { result: { ok: true } };
            }
            default: return { error: { code: -32601, message: "fixture RPC unavailable" } };
          }
        },
      } },
    });
    await app.waitFor("Gateway: healthy");
    if (width < 500) {
      await app.press("label:More");
      await app.press("label:More: Alerts");
    } else {
      await app.press("label:Alerts");
    }
    await app.waitFor("Install package");
    expect(app.shows("Host: local-host")).toBe(true);
    expect(app.shows("Source: vendor")).toBe(true);
    expect(app.shows("Scope: fixture 1.0")).toBe(true);
    expect(app.shows("Allow once")).toBe(false);
    await app.press("Retry on trusted desktop");
    await app.waitFor("Follow the prompt on the trusted desktop.");
    await app.press("Cancel native authorization");
    await app.waitFor("Native authorization declined or canceled.");
    expect(app.shows("Cancel native authorization")).toBe(false);
    expect(controls).toEqual([{ id: fixture.id, action: "retry" }, { id: fixture.id, action: "cancel" }]);
  });
}
