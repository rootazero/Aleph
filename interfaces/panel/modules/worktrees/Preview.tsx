import { resolveMessage, type MessageRef, type Translator } from "../../i18n";
import { cleanup, effect, linkedSignal, Text, View, type JSX } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput } from "../../ui";
import { BrowserWorkspace } from "../chat/BrowserWorkspace";
import { retryDelay, retryMessage } from "./selection";
import { newIdempotencyKey } from "../chatIdempotency";

type Preset = { name: string; executable: string; args: string[]; cwd: string; readiness_path: string;
  port: { kind: "fixed"; port: number } | { kind: "environment"; variable: string } | { kind: "argument"; placeholder: string } };
type Settings = { project_id: string; revision: number; default_parent: string | null; preview_presets: Preset[] };
type Service = { state: "ready"; process_id: string; url: string; tab?: { id: string }; warning?: string };
type Approval = { state: "approval_required"; approval_id: string; command: string; cwd: string };
type Decision = { id: string; decision: string; key: string };
export type PreviewMemory = {
  operation?: string;
  pending?: { request: Record<string, unknown>; approval: Approval; retry?: Decision };
};
type Result = Approval | Service | { state: "denied" | "exited" | "failed"; reason?: string };
type Scope = { key: number; id: string; selected: string | null };

function previewFailure(reason: string): MessageRef {
  switch (reason) {
    case "invalid_directory": return { key: "worktrees.panel.invalid_directory", args: undefined };
    case "port_unavailable": return { key: "worktrees.panel.port_unavailable", args: undefined };
    case "port_conflict": return { key: "worktrees.panel.port_conflict", args: undefined };
    case "process_isolation_unavailable": return { key: "worktrees.panel.process_isolation_unavailable", args: undefined };
    case "spawn_failed": return { key: "worktrees.panel.spawn_failed", args: undefined };
    case "proxy_unavailable": return { key: "worktrees.panel.proxy_unavailable", args: undefined };
    case "readiness_unconfirmed": return { key: "worktrees.panel.readiness_unconfirmed", args: undefined };
    case "exited": return { key: "worktrees.panel.exited", args: undefined };
    case "stop_unconfirmed": return { key: "worktrees.panel.stop_unconfirmed", args: undefined };
    case "failed": return { key: "worktrees.panel.preview_failed", args: undefined };
    default: return { key: "worktrees.panel.preview_failed_reason", args: { reason } };
  }
}

export function Preview(props: { memory?: PreviewMemory; sdk: PanelSdk; worktreeId: () => string; t: Translator; selected?: () => string | null; select?: (id: string | null) => void }): JSX.Element {
  const { sdk, t } = props;
  let refresh: ReturnType<typeof setTimeout> | undefined;
  const scoped = <T,>(initial: T) => linkedSignal(() => { props.worktreeId(); return initial; });
  const viewers = scoped<Scope[]>([]), services = scoped<Service[]>([]), presets = scoped<Preset[]>([]);
  const presetName = scoped("");
  let settings: Settings | undefined;
  const executable = scoped(""), argv = scoped("[]"), cwd = scoped("."), readiness = scoped("/");
  const port = scoped("PORT"), mode = scoped<"env" | "fixed" | "argument">("env");
  const notice = scoped<MessageRef | string>(""), busy = scoped(false), approval = scoped<Approval | null>(null);
  let epoch = 0, viewerKey = 0, disposed = false;
  let request: Record<string, unknown> | undefined;
  let retry: Decision | undefined;
  const memory = props.memory ?? {};
  let expiry: ReturnType<typeof setTimeout> | undefined;
  function expire() {
    memory.pending = undefined; approval.set(null); request = undefined; retry = undefined;
    notice.set({ key: "worktrees.panel.approval_expired", args: undefined });
  }
  const live = (view: number) => !disposed && view === epoch && sdk.active() && sdk.connection().state === "connected";
  const invoke = (method: string, params: Record<string, unknown>) => sdk.invokeOnConnection(method, params);

  function preset(value: Preset) {
    executable.set(value.executable);
    presetName.set(value.name);
    const spec = value.port;
    argv.set(JSON.stringify(spec.kind === "argument" ? value.args.map(arg => arg.replace(spec.placeholder, "{port}")) : value.args));
    cwd.set(value.cwd);
    readiness.set(value.readiness_path);
    mode.set(spec.kind === "environment" ? "env" : spec.kind);
    port.set(spec.kind === "fixed" ? String(spec.port) : spec.kind === "environment" ? spec.variable : String(value.args.findIndex(arg => arg.includes(spec.placeholder))));
  }

  async function load(view: number, selected: string | null = props.selected?.() ?? null) {
    const id = props.worktreeId();
    if (!live(view) || !id) return;
    try {
      const tree = await invoke("worktrees.get", { worktree_id: id }) as { project_id: string; id: string };
      if (!live(view) || tree.id !== id) return;
      const [current, list] = await Promise.all([
        invoke("worktrees.settings.get", { project_id: tree.project_id }) as Promise<Settings>,
        invoke("worktrees.preview.list", { worktree_id: id }) as Promise<Service[]>,
      ]);
      if (!live(view)) return;
      settings = current;
      presets.set(current.preview_presets);
      services.set(list);
      viewers.set([{ key: ++viewerKey, id, selected }]);
      const saved = memory.pending;
      if (saved?.request.id === id) {
        const result = await invoke("exec.approvals.pending", {}) as { pending: { record: { id: string }; remaining_ms: number }[] };
        if (!live(view) || saved !== memory.pending) return;
        const item = result.pending.find(item => item.record.id === saved.approval.approval_id);
        if (!item || item.remaining_ms <= 0) { expire(); return; }
        request = saved.request; retry = saved.retry; approval.set(saved.approval);
        clearTimeout(expiry);
        expiry = setTimeout(() => { if (live(view) && saved === memory.pending) expire(); }, item.remaining_ms);
      }
    } catch (reason) {
      if (!live(view)) return;
      viewers.set([]); services.set([]);
      retryRead(view, reason, selected);
    }
  }

  function retryRead(view: number, reason: unknown, selected?: string | null) {
    const delay = retryDelay(reason);
    if (!delay) {
      services.set([]); approval.set(null); memory.pending = undefined;
      notice.set({ key: "worktrees.panel.preview_expired", args: undefined });
      return;
    }
    notice.set(retryMessage(delay));
    clearTimeout(refresh);
    refresh = setTimeout(() => { if (live(view)) { notice.set(""); void load(view, selected); } }, delay);
  }

  async function unavailable() {
    const view = epoch;
    viewers.set([]);
    try {
      await invoke("worktrees.get", { worktree_id: props.worktreeId() });
      if (live(view)) notice.set({ key: "worktrees.panel.browser_unavailable", args: undefined });
    } catch (reason) {
      if (live(view)) retryRead(view, reason);
    }
  }

  function reset() {
    const view = ++epoch;
    viewers.set([]); presets.set([]); services.set([]); approval.set(null); request = undefined; retry = undefined; settings = undefined; presetName.set("");
    executable.set(""); argv.set("[]"); cwd.set("."); readiness.set("/"); port.set("PORT"); mode.set("env");
    notice.set(""); busy.set(false);
    void Promise.resolve().then(() => load(view));
  }
  effect(() => {
    props.worktreeId();
    request = undefined; retry = undefined; settings = undefined;
    const view = ++epoch;
    void Promise.resolve().then(() => load(view));
  });
  const unsubscribe = sdk.subscribe(reset);
  const projects = sdk.on("projects.changed", reset);
  const expired = sdk.on("approval.expired", ({ data }) => {
    const card = approval();
    if (card && card.approval_id === (data as { approval_id?: string })?.approval_id) expire();
  });
  const trees = sdk.on("worktrees.changed", ({ data }) => {
    if ((data as { worktree_id: string }).worktree_id === props.worktreeId()) reset();
  });
  cleanup(() => { disposed = true; clearTimeout(refresh); clearTimeout(expiry); unsubscribe(); projects(); trees(); expired(); });

  function argumentsList(): string[] {
    const args: unknown = JSON.parse(argv());
    if (!Array.isArray(args) || args.some(arg => typeof arg !== "string")) throw Error("argv");
    return args;
  }

  async function savePreset() {
    const view = epoch, name = presetName().trim();
    if (!live(view) || busy() || !name || !settings) return;
    busy.set(true);
    try {
      const args = argumentsList();
      if (mode() === "argument") {
        const index = Number(port());
        if (!Number.isInteger(index) || args[index] === undefined) throw Error("argument");
        if (!args[index].includes("{port}")) args[index] = "{port}";
      }
      const spec: Preset["port"] = mode() === "argument" ? { kind: "argument", placeholder: "{port}" } :
        mode() === "fixed" ? { kind: "fixed", port: Number(port()) } : { kind: "environment", variable: port() };
      const value = { name, executable: executable(), args, cwd: cwd(), readiness_path: readiness(), port: spec };
      const updated = await invoke("worktrees.settings.set", {
        project_id: settings.project_id, expected_revision: settings.revision, default_parent: settings.default_parent,
        preview_presets: [...settings.preview_presets.filter(item => item.name !== name), value],
      }) as Settings;
      if (!live(view)) return;
      settings = updated; presets.set(updated.preview_presets); notice.set({ key: "worktrees.panel.preset_saved", args: undefined });
    } catch { if (live(view)) notice.set({ key: "worktrees.panel.preset_not_saved", args: undefined }); }
    finally { if (live(view)) busy.set(false); }
  }

  async function start(decision?: "allow-once" | "deny") {
    const view = epoch, id = props.worktreeId();
    if (!live(view) || busy()) return;
    busy.set(true); notice.set("");
    try {
      if (!decision) {
        const args = argumentsList();
        memory.operation = newIdempotencyKey();
        memory.pending = undefined;
        request = { id, operation_id: memory.operation, command: { executable: executable(), argv: args,
          relative_cwd: cwd(), readiness_path: readiness(), port: { [mode()]: mode() === "env" ? port() : Number(port()) } } };
      } else {
        const card = approval();
        if (!card || !request) return;
        const id = card.approval_id;
        if (retry?.id !== id || retry.decision !== decision) retry = { id, decision, key: newIdempotencyKey() };
        if (memory.pending) memory.pending.retry = retry;
        const result = await invoke("exec.approval.resolve", { id, decision, idempotency_key: retry.key }) as { ok?: boolean };
        if (result?.ok !== true) throw Error("Resolution rejected");
        if (!live(view)) return;
      }
      for (let poll = 0; poll < 20 && live(view); poll++) {
        const submitted = request!;
        const status = await invoke("worktrees.preview.start", submitted) as Result;
        if (submitted.operation_id !== memory.operation) return;
        if (status.state === "approval_required" && !decision) memory.pending = { request: submitted, approval: status };
        if (status.state !== "approval_required" && memory.pending?.request === submitted) memory.pending = undefined;
        if (!live(view)) return;
        if (status.state === "approval_required") {
          approval.set(status);
          if (!decision) return;
          await new Promise(resolve => setTimeout(resolve, 100));
          continue;
        }
        approval.set(null); retry = undefined;
        if (status.state === "ready") {
          notice.set(status.warning ?? "");
          await load(view, status.tab?.id ?? null);
        } else notice.set(status.state === "denied"
          ? { key: "worktrees.panel.start_denied", args: undefined }
          : previewFailure(status.reason ?? status.state));
        return;
      }
      if (live(view)) notice.set({ key: "worktrees.panel.approval_unconfirmed", args: undefined });
    } catch {
      if (live(view)) notice.set(decision
        ? { key: "worktrees.panel.approval_retry", args: undefined }
        : { key: "worktrees.panel.start_unconfirmed", args: undefined });
    } finally { if (live(view)) busy.set(false); }
  }

  async function stop(process_id: string) {
    const view = epoch;
    if (!live(view) || busy()) return;
    busy.set(true);
    try {
      const result = await invoke("worktrees.preview.stop", { id: props.worktreeId(), process_id, operation_id: newIdempotencyKey() }) as { stopped: boolean };
      if (!live(view)) return;
      if (!result.stopped) throw Error("stop");
      viewers.set([]); notice.set(""); await load(view);
    } catch { if (live(view)) notice.set({ key: "worktrees.panel.stop_unconfirmed", args: undefined }); }
    finally { if (live(view)) busy.set(false); }
  }

  return <View class="flex-1 min-h-0 gap-2">
    <View class="flex-row flex-wrap gap-1">
      <Each of={presets()}>{(item) => <PanelAction label={t("worktrees.panel.preset", { name: item().name })} onPress={() => preset(item())} />}</Each>
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.project_preset")} placeholder={t("worktrees.panel.project_preset")} value={presetName()} onChange={({ value }) => presetName.set(value)} />
      <PanelAction label={t("worktrees.panel.save_preset")} disabled={busy() || !presetName().trim()} onPress={() => void savePreset()} />
      <PanelAction label={t("worktrees.panel.refresh_preview")} onPress={reset} />
    </View>
    <View class="flex-row flex-wrap gap-1">
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.executable")} placeholder={t("worktrees.panel.executable")} value={executable()} onChange={({ value }) => executable.set(value)} />
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.json_arguments")} value={argv()} onChange={({ value }) => argv.set(value)} />
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.relative_directory")} value={cwd()} onChange={({ value }) => cwd.set(value)} />
    </View>
    <View class="flex-row flex-wrap gap-1">
      <PanelAction label={t("worktrees.panel.environment")} selected={mode() === "env"} onPress={() => mode.set("env")} />
      <PanelAction label={t("worktrees.panel.fixed_port")} selected={mode() === "fixed"} onPress={() => mode.set("fixed")} />
      <PanelAction label={t("worktrees.panel.argument")} selected={mode() === "argument"} onPress={() => mode.set("argument")} />
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.port_setting")} value={port()} onChange={({ value }) => port.set(value)} />
      <PanelInput class="min-w-16 flex-1" accessibilityLabel={t("worktrees.panel.readiness_path")} value={readiness()} onChange={({ value }) => readiness.set(value)} />
      <PanelAction label={t("worktrees.panel.start_preview")} disabled={busy() || !!approval() || !executable()} onPress={() => void start()} />
    </View>
    <If when={approval()}>{(card) => <View>
      <Text>{card().cwd}</Text><Text>{card().command}</Text>
      <View class="flex-row"><PanelAction label={t("worktrees.panel.allow_once")} disabled={busy()} onPress={() => void start("allow-once")} />
        <PanelAction label={t("worktrees.panel.deny")} disabled={busy()} onPress={() => void start("deny")} /></View>
    </View>}</If>
    <If when={notice()}><Text>{resolveMessage(t, notice())}</Text></If>
    <Each of={services()}>{(item) => <View class="flex-row flex-wrap gap-1"><Text>{item().url}</Text>
      <PanelAction label={t("worktrees.panel.stop_preview")} disabled={busy()} onPress={() => void stop(item().process_id)} /></View>}</Each>
    <Each of={viewers()} key={(viewer) => viewer.key}>{(viewer) => <BrowserWorkspace sdk={sdk} t={t}
      worktreeId={viewer().id} selectedTab={viewer().selected} onSelectTab={tab => props.select?.(tab)}
      onBinding={(ok) => { if (!ok) void unavailable(); }} />}</Each>
  </View>;
}
