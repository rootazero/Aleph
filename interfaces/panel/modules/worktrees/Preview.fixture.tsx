import { createPanelI18n } from "../../i18n";
import { mount, signal, View, Text } from "nsh";
import { PanelAction } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import { Preview } from "./Preview";

function Fixture() {
  const i18n = createPanelI18n(() => "zh-Hans");
  const tree = signal("A"), status = signal("");
  const open = signal(true), memory = {};
  let expired = false, hold = false, release = () => {};
  let revoked = false, denied = false, allowed = false, retry = "";
  let settle = () => {}, revoke = () => {};
  const sdk = {
    active: () => true,
    connection: () => ({ state: "connected" }),
    connectionScope: () => "owner",
    subscribe: () => () => {},
    on(topic: string, fn: (event: unknown) => void) {
      if (topic === "projects.changed") revoke = () => fn({ data: { project_id: "project" } });
      return () => {};
    },
    async invokeOnConnection(method: string, params: any) {
      if (revoked) throw Error("revoked");
      if (method === "worktrees.get") return { id: params.worktree_id, project_id: "project" };
      if (method === "worktrees.settings.get") return { project_id: "project", revision: 2, default_parent: null, preview_presets: [{ name: "dev", executable: "dev", args: ["--port", "{port}"], cwd: ".", port: { kind: "argument", placeholder: "{port}" }, readiness_path: "/" }] };
      if (method === "worktrees.settings.set" && params.project_id === "project" && params.expected_revision === 2
          && params.preview_presets[0].args[1] === "{port}") return { ...params, revision: 3 };
      if (method === "worktrees.preview.list") return [];
      if (method === "worktrees.preview.start" && hold) {
        hold = false; status.set("Start held");
        await new Promise<void>(resolve => { release = resolve; });
        status.set("Start released");
        return { state: "approval_required", approval_id: "old", command: "old command", cwd: "/tree" };
      }
      if (method === "worktrees.preview.start" && params.command.port.argument === 1) return allowed ? { state: "ready", process_id: "active", url: "http://A/" } : denied ? { state: "denied" } : { state: "approval_required", approval_id: "approval", command: "dev --port 4100", cwd: "/tree" };
      if (method === "exec.approvals.pending") return { pending: expired ? [] : [{ record: { id: "old" }, remaining_ms: 30000 }, { record: { id: "approval" }, remaining_ms: 30000 }] };
      if (method === "exec.approval.resolve") {
        if (!params.idempotency_key) throw Error("missing idempotency key");
        if (params.decision === "deny") { denied = true; status.set("Denied A"); return { ok: true }; }
        if (!retry) { retry = params.idempotency_key; status.set("Retry A"); throw Error("reply lost"); }
        if (retry !== params.idempotency_key || params.decision !== "allow-once") throw Error("changed decision");
        allowed = true;
        return { ok: true };
      }
      if (method !== "worktrees.preview.viewer") throw Error(method);
      if (params.id === "offline") throw Error("isolation_unavailable");
      const id = params.id;
      const tab = { id, url: `http://${id}/`, generation: 1, engine: "chromium" };
      if (params.operation.action === "list") return { type: "tabs", tabs: [tab] };
      if (params.operation.command?.action === "close") { status.set("Closed B"); return { type: "closed" }; }
      if (allowed) status.set("Allowed A");
      if (id === "A" && !allowed) {
        status.set("Pending A");
        await new Promise<void>((resolve) => { settle = () => { resolve(); status.set("Settled A"); }; });
        tab.url = "http://A-late/";
      }
      return { type: "frame", tab, frame: { document_epoch: 1, viewport: { width: 20, height: 20 }, jpeg_base64_chunks: [] } };
    },
  } as unknown as PanelSdk;
  return <View class="flex-1"><View class="flex-row">
    <PanelAction label="Hold start" onPress={() => { hold = true; }} />
    <PanelAction label="Release start" onPress={() => release()} />
    <PanelAction label="Toggle" onPress={() => open.set(!open())} />
    <PanelAction label="Expire" onPress={() => { expired = true; allowed = false; }} />
    <PanelAction label="Offline" onPress={() => tree.set("offline")} />
    <PanelAction label="English" onPress={() => i18n.setGatewayLanguage("en")} />
    <PanelAction label="Switch" onPress={() => tree.set("B")} />
    <PanelAction label="Settle" onPress={() => settle()} />
    <PanelAction label="Revoke" onPress={() => { revoked = true; revoke(); }} />
    <Text>{status()}</Text>
  </View><If when={open()}><Preview t={i18n.t} sdk={sdk} worktreeId={tree} memory={memory} /></If></View>;
}
mount(Fixture);
