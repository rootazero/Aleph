import { expect, open, test } from "nsh/test";
import { availableActions, nativeApprovalActions, readNativeApprovals } from "./ExecutionApprovals";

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

const guided = {
  id: "request", session_key: "s-1", revision: 0, status: "AwaitingConsent", device: Array(32).fill(7),
  ingress: "DesktopIpc", impact: "On desktop: Install Fixture 1.0 from vendor", remaining_ms: 60000,
  requester: true, operator: true, can_decide: true, actions: ["approve", "refuse", "delegate", "future"],
};

test("guided_discards_late_session_response", () => {
  expect(readNativeApprovals([guided], "s-2")).toEqual([]);
  expect(readNativeApprovals([guided], "s-1").length).toBe(1);
});

test("guided_no_actions_for_unknown_revision", () => {
  for (const revision of [undefined, -1, 0.5, Number.MAX_SAFE_INTEGER + 1]) {
    expect(readNativeApprovals([{ ...guided, revision }], "s-1").flatMap(availableActions)).toEqual([]);
  }
  expect(readNativeApprovals([guided], "s-1").flatMap(availableActions)).toEqual(["approve", "refuse", "delegate"]);
  expect(readNativeApprovals([{ ...guided, can_decide: false }], "s-1").flatMap(availableActions)).toEqual([]);
});

async function guidedAlerts(width: number, events: boolean, invoke: (method: string, params: Record<string, unknown>) => unknown, chinese = false) {
  const endpoint = "https://aleph.test";
  const subject = "0123456789abcdef0123456789abcdef";
  const app = await open("../../App.tsx", {
    platform: "macos", width, height: 844, locale: chinese ? "zh-Hans" : "en-US", clock: events ? undefined : {}, reducedMotion: true,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({
      version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
    }) },
    host: { handlers: {
      "aleph.shellEnrollment": () => ({ opened: invoke("aleph.shellEnrollment", {}) === true }),
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false, live_events: events, shell_enrollment: true }),
      "aleph.rpc": ({ method, params }: { method: string; params: Record<string, unknown> }) => {
        switch (method) {
          case "health": return { result: { status: "healthy" } };
          case "general_config.get": return { result: { language: chinese ? "zh-Hans" : null } };
          case "panel.capabilities.snapshot": return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
          default: return { result: invoke(method, params) };
        }
      },
    } },
  });
  await app.waitFor(chinese ? "label:通知" : "label:Alerts");
  await app.press(chinese ? "label:通知" : "label:Alerts");
  await app.waitFor(chinese ? "管理委托" : "Manage delegations");
  return app;
}

test("guided_idle_has_no_polling", async () => {
  let requests = 0;
  let enrollments = 0;
  const app = await guidedAlerts(390, false, method => {
    if (method === "aleph.shellEnrollment") { enrollments++; return true; }
    if (method !== "exec.approvals.pending") return null;
    requests++;
    return { guided_version: 1, pending: [], guided: [], guidance: "unavailable", native_available: false };
  });
  await app.waitFor("Connect this device");
  await app.press("label:Open local bindings");
  expect(enrollments).toBe(1);
  const initial = requests;
  app.clock!.pause();
  await app.clock!.runFor(6500);
  expect(requests - initial).toBe(0);
});

test("guided_combined_identity_keyboard_focus_delegation_and_refusal", async () => {
  let revision = 0;
  let revoked = false;
  const writes: unknown[] = [];
  const app = await guidedAlerts(1024, true, (method, params) => {
    if (method === "exec.approvals.pending") return { guided_version: params.guided_version, pending: [],
      guidance: "ready", guided: revision < 2 ? [{ ...guided, revision, secret: privateDetail }] : [] };
    if (method === "exec.native.delegations.list") return { history: [{ id: "grant", device: "fixture", impact: "Install reviewed package", issued_at_ms: Date.now(), used: 0, revoked_at_ms: revoked ? Date.now() : null, state: revoked ? "revoked" : "active" }], delegations: revoked ? [] : [{ id: "grant", scope: "ABCD", remaining: 1, expires_at_ms: Date.now() + 3600000 }] };
    if (method === "exec.native.delegations.revoke") { writes.push(params); revoked = true; return { ok: true }; }
    if (method === "exec.native.delegations.create") { writes.push(params); return { id: "grant", revision: ++revision }; }
    if (method === "exec.native.control") { writes.push(params); return { ok: true, revision: ++revision }; }
    return null;
  });
  await app.waitFor(guided.impact);
  expect(app.shows(privateDetail)).toBe(false);
  expect(app.shows("You are both the requester and the operator. One decision covers both roles.")).toBe(true);
  await app.press("label:Set up delegation");
  await app.press("label:Cancel");
  await app.keyboard.press("Enter");
  await app.waitFor("Create delegation");
  await app.press("label:Create delegation");
  await app.waitFor("Create delegation", { state: "gone" });
  await app.press("label:Manage delegations");
  await app.waitFor("Revoke delegation");
  await app.press("label:Revoke delegation");
  await app.waitFor("No active delegations.");
  await app.waitFor("Revoked");
  expect(app.shows("Install reviewed package")).toBe(true);
  await app.press("label:Deny");
  await app.waitFor(guided.impact, { state: "gone" });
  expect(writes).toEqual([
    { guided_version: 1, id: guided.id, revision: 0, uses: 1, ttl_seconds: 3600 },
    { guided_version: 1, id: "grant" },
    { guided_version: 1, id: guided.id, revision: 1, action: "refuse" },
  ]);
});

test("guided_revision_reconnect_and_verify_only", async () => {
  let revision = 0;
  let snapshots = 0;
  const controls: unknown[] = [];
  const app = await guidedAlerts(390, true, (method, params) => {
    if (method === "exec.approvals.pending") {
      snapshots++;
      return { guided_version: 1, guidance: "ready", pending: [], guided: [revision === 2
        ? { id: "check", session_key: "s-1", revision, status: "Unknown", actions: ["verify", "approve"] }
        : { ...guided, ingress: "GatewayPanel", revision, operator: false, can_decide: revision === 0 }] };
    }
    if (method === "exec.native.control") { controls.push(params); return { revision, status: "Verified" }; }
    return null;
  });
  await app.waitFor("Allow once");
  const changed = (revision: number) => app.host.send("aleph.event", { topic: "exec.native.changed", data: { session_key: "s-1", id: guided.id, revision } });
  const initial = snapshots;
  await changed(0);
  expect(snapshots).toBe(initial);
  revision = 1;
  await changed(1);
  await app.waitFor("Waiting for confirmation on the other device. Other work can continue.");
  revision = 2;
  await app.host.send("aleph.event", { topic: "connection.stale", data: {} });
  await app.waitFor("Check result only");
  expect(app.shows("Allow once")).toBe(false);
  await app.press("label:Check result only");
  await app.waitFor("Native operation verified.");
  expect(controls).toEqual([{ guided_version: 1, id: "check", revision: 2, action: "verify" }]);
});

test("guided_approve_once_chinese", async () => {
  const controls: unknown[] = [];
  const app = await guidedAlerts(390, true, (method, params) => {
    if (method === "exec.approvals.pending") return { pending: [], guided_version: 1, guidance: "ready",
      guided: controls.length ? [] : [{ ...guided, actions: ["approve", "refuse"] }] };
    if (method === "exec.native.control") { controls.push(params); return { ok: true, revision: 1 }; }
    return null;
  }, true);
  await app.waitFor("允许一次");
  expect(app.shows("设置委托")).toBe(false);
  await app.press("label:允许一次");
  await app.waitFor("允许一次", { state: "gone" });
  expect(controls).toEqual([{ guided_version: 1, id: guided.id, revision: 0, action: "approve" }]);
});

test("guided_without_events_backs_off_until_the_request_closes", async () => {
  let reads = 0;
  let pending = true;
  const app = await guidedAlerts(390, false, method => {
    if (method !== "exec.approvals.pending") return null;
    reads++;
    return { pending: [], guided_version: 1, guidance: "ready", guided: pending ? [guided] : [] };
  });
  await app.waitFor("Allow once");
  app.clock!.pause();
  const initial = reads;
  await app.clock!.runFor(3200);
  expect(reads - initial).toBe(1);
  await app.clock!.runFor(3200);
  expect(reads - initial).toBe(1);
  pending = false;
  await app.clock!.runFor(3200);
  expect(reads - initial).toBe(2);
  await app.clock!.runFor(15000);
  expect(reads - initial).toBe(2);
  expect(app.shows("Allow once")).toBe(false);
});

test("guided_waiting_cancel_and_original_card_reapply_are_distinct", () => {
  const actions = (state: object) => readNativeApprovals([{ ...guided, ...state }], "s-1").flatMap(availableActions);
  expect(actions({ can_decide: false, actions: ["approve", "refuse", "cancel"] })).toEqual(["cancel"]);
  expect(actions({ status: "Denied", actions: ["approve", "reapply"] })).toEqual(["reapply"]);
  expect(actions({ status: "Denied", requester: false, actions: ["reapply"] })).toEqual([]);
  const cancelled = { status: "Denied", device_choice: true, device: undefined, remaining_ms: undefined, actions: ["approve", "select_device", "reapply"] };
  expect(actions(cancelled)).toEqual(["reapply"]);
  expect(actions({ ...cancelled, requester: false })).toEqual([]);
});

test("guided_transient_snapshot_failure_preserves_backoff", async () => {
  let fail = false;
  const app = await guidedAlerts(390, false, method => method !== "exec.approvals.pending" || fail ? null
    : { pending: [], guided_version: 1, guidance: "ready", guided: [guided] });
  await app.waitFor("Allow once");
  app.clock!.pause();
  fail = true;
  await app.clock!.runFor(3200);
  expect(app.shows("Allow once")).toBe(false);
  fail = false;
  await app.clock!.runFor(6200);
  expect(app.shows("Allow once")).toBe(true);
});

test("guided_unknown_arrives_after_approval_removal", async () => {
  let cards: object[] = [guided];
  const app = await guidedAlerts(390, true, method => method === "exec.approvals.pending" ?
    { pending: [], guided_version: 1, guidance: "ready", guided: cards } : null);
  const changed = (revision: number | null) => app.host.send("aleph.event", { topic: "exec.native.changed", data: { session_key: guided.session_key, id: guided.id, revision } });
  await app.waitFor("Allow once");
  cards = [];
  await changed(null);
  await app.waitFor("Allow once", { state: "gone" });
  cards = [{ ...guided, revision: 3, status: "Unknown", actions: ["verify"] }];
  await changed(3);
  await app.waitFor("Check result only");
});

test("guided_device_choice_reapply_and_cancel_send_only_offered_controls", async () => {
  const controls: unknown[] = [];
  const states = [
    { status: "SelectDevice", actions: ["select_device", "cancel"], devices: [{ id: "opaque", impact: "Local device", enrolled: true, device: guided.device }] },
    { status: "Denied", actions: ["reapply"] },
    { can_decide: false, actions: ["cancel"] },
  ];
  const app = await guidedAlerts(390, true, (method, params) => {
    const revision = controls.length;
    if (method === "exec.approvals.pending") return { guided_version: 1, guidance: "ready", pending: [],
      guided: states[revision] ? [{ ...guided, revision, ...states[revision] }] : [] };
    if (method === "exec.native.control") { controls.push(params); return { ok: true, revision: revision + 1 }; }
    return null;
  });
  for (const label of ["Choose this device", "Apply again", "Cancel native authorization"]) {
    await app.waitFor(label);
    await app.press(`label:${label}`);
  }
  expect(controls).toEqual([
    { guided_version: 1, id: guided.id, revision: 0, action: "select_device", device: "opaque" },
    { guided_version: 1, id: guided.id, revision: 1, action: "reapply" },
    { guided_version: 1, id: guided.id, revision: 2, action: "cancel" },
  ]);
});

test("guided_cancelled_device_choice_keeps_original_card_without_a_host_identity", async () => {
  const controls: unknown[] = [];
  const denied = { id: guided.id, session_key: guided.session_key, status: "Denied", revision: 1,
    device_choice: true, requester: true, impact: "Install git", actions: ["reapply"] };
  const app = await guidedAlerts(390, true, (method, params) => {
    if (method === "exec.approvals.pending") return { guided_version: 1, guidance: "ready", pending: [],
      guided: controls.length ? [] : [denied] };
    if (method === "exec.native.control") { controls.push(params); return { ok: true, revision: 2 }; }
    return null;
  });
  await app.waitFor("Install git");
  await app.waitFor("Apply again");
  await app.press("label:Apply again");
  expect(controls).toEqual([{ guided_version: 1, id: guided.id, revision: 1, action: "reapply" }]);
});
