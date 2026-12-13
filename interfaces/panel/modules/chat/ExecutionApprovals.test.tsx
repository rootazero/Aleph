import { expect, open, test } from "nsh/test";
import { nativeApprovalActions, readNativeApprovals } from "./ExecutionApprovals";

const fixture = {
  id: "native-1", session_key: "s-1", host: "local-host", operation: "install",
  source: "vendor", scope: "fixture 1.0", origin: "paired_panel", status: "needs_operator",
};

const requestDetails = {
  requester: "paired-requester", target: "Fixture package 1.0",
  impact: "Installs the package with two dependencies and one package script.",
};
const privateDetail = "private-authorization-fixture";
const recoveryGuidance = "Ask the operator to open the trusted desktop on the execution host, then retry from your paired Panel.";

test("Native approval cards project public request details and keep older records", () => {
  expect(readNativeApprovals([
    { ...fixture, ...requestDetails, consent_url: privateDetail, device_code: privateDetail },
    { ...fixture, id: "legacy", origin: "channel" },
    { ...fixture, id: "malformed-details", requester: {}, target: null, impact: 42 },
  ], "s-1")).toEqual([
    { ...fixture, ...requestDetails },
    { ...fixture, id: "legacy", origin: "channel" },
    { ...fixture, id: "malformed-details" },
  ]);
});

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
    let readFails = false;
    let retryRejected = false;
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
            case "exec.approvals.pending": return readFails
              ? { error: { code: -32000, message: privateDetail } }
              : { result: { pending: [], native: [{ ...fixture, ...requestDetails, status, device_code: privateDetail }] } };
            case "exec.native.control": {
              controls.push({ id: params.id, action: params.action });
              if (!retryRejected) {
                retryRejected = true;
                readFails = true;
                return { error: { code: -32000, message: privateDetail } };
              }
              status = params.action === "retry" ? "awaiting_consent" : "denied";
              return { result: { ok: true } };
            }
            default: return { error: { code: -32601, message: "fixture RPC unavailable" } };
          }
        },
      } },
    });
    await app.waitFor("Gateway: healthy");
    await app.press("label:Alerts");
    await app.waitFor("Install package");
    expect(app.shows("Shell authorization request")).toBe(true);
    expect(app.shows("Host: local-host")).toBe(true);
    expect(app.shows("Requester: paired-requester")).toBe(true);
    expect(app.shows("Source: vendor")).toBe(true);
    expect(app.shows("Target: Fixture package 1.0")).toBe(true);
    expect(app.shows("Scope: fixture 1.0")).toBe(true);
    expect(app.shows(`Impact: ${requestDetails.impact}`)).toBe(true);
    expect(app.shows("Requested via Paired Panel")).toBe(true);
    expect(app.shows("Waiting for the bound desktop operator.")).toBe(true);
    expect(app.shows(recoveryGuidance)).toBe(true);
    expect(app.shows("Allow once")).toBe(false);
    expect(app.shows(privateDetail)).toBe(false);
    await app.press("label:Retry desktop handoff");
    await app.waitFor("Could not confirm execution approvals.");
    expect(app.shows("Retry desktop handoff")).toBe(false);
    expect(app.shows(privateDetail)).toBe(false);
    readFails = false;
    await app.press("label:Refresh approvals");
    await app.waitFor("Waiting for the bound desktop operator.");
    expect(app.shows("Could not confirm execution approvals.")).toBe(false);
    await app.press("label:Retry desktop handoff");
    await app.waitFor("Waiting for the bound operator to respond on the trusted desktop.");
    expect(app.shows("Retry desktop handoff")).toBe(false);
    expect(app.shows(recoveryGuidance)).toBe(false);
    await app.press("label:Cancel native authorization");
    await app.waitFor("Native authorization declined or canceled.");
    expect(app.shows("Cancel native authorization")).toBe(false);
    expect(controls).toEqual([
      { id: fixture.id, action: "retry" },
      { id: fixture.id, action: "retry" },
      { id: fixture.id, action: "cancel" },
    ]);
  });
}
