import type { Translator } from "../../i18n";
import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput, PanelRow } from "../../ui";
import type { TaskMemory } from "./memory";
import { sessions, type Snapshot } from "./selection";

type Settings = { project_id: string; revision: number; default_parent: string | null; preview_presets: unknown[] };

export type FirstTurn = "run" | "draft" | "recover";

export function TaskEditor(props: {
  sdk: PanelSdk; memory: TaskMemory; projectId: string; t: Translator; manageable: boolean; cancel: () => void;
  created: (tree: Snapshot, description: string, firstTurn: FirstTurn) => void; failed: (error: unknown) => void;
}): JSX.Element {
  const { sdk, t, memory } = props;
  const prior = memory.pendingCreate(), savedInput = prior?.input;
  const title = signal(savedInput?.title ?? ""), description = signal(savedInput?.description ?? ""), run = signal(prior?.run ?? false), advanced = signal(false);
  const base = signal(savedInput?.base_ref ?? ""), branch = signal(savedInput?.branch ?? ""), target = signal(savedInput?.merge_target ?? "");
  const path = signal(savedInput?.path ?? ""), parent = signal("");
  const busy = signal(false), settings = signal<Settings | null>(null), saved = signal(false);
  const scope = { project_id: props.projectId };
  let disposed = false;
  cleanup(() => { disposed = true; });
  const live = () => !disposed && sdk.active() && sdk.connection().state === "connected";
  async function configure(save: boolean) {
    const current = settings();
    if (busy() || (save && (!current || !props.manageable))) return;
    busy.set(true);
    try {
      const next = await (save && current ? sdk.invoke("worktrees.settings.set", { ...scope,
        expected_revision: current.revision, default_parent: parent().trim() || null, preview_presets: current.preview_presets,
      }) : sdk.invoke("worktrees.settings.get", scope)) as Settings;
      if (!live() || next.project_id !== props.projectId) return;
      settings.set(next); parent.set(next.default_parent ?? ""); saved.set(save);
    } catch (error) { if (live()) { settings.set(null); props.failed(error); } }
    finally { if (live()) busy.set(false); }
  }
  async function create() {
    if (busy() || !title().trim() || (run() && !description().trim())) return;
    const input = { ...scope, title: title().trim(), description: description().trim() || null, base_ref: base().trim() || null,
      branch: branch().trim() || null, merge_target: target().trim() || null, path: path().trim() || null };
    const previousKey = memory.pendingCreate()?.key;
    const pending = memory.creation(input, run());
    const connection = sdk.connectionScope();
    busy.set(true);
    try {
      const tree = await sdk.invoke("worktrees.create", { ...input, operation_id: pending.key }) as Snapshot;
      if (!live() || sdk.connectionScope() !== connection || memory.pendingCreate() !== pending) return;
      if (tree.project_id !== props.projectId || tree.state !== "ready" || !sessions(tree)[0]) throw Error("Task not ready");
      memory.pendingCreate.set(null);
      props.created(tree, input.description ?? "", pending.key === previousKey ? "recover" : pending.run ? "run" : "draft");
    } catch (error) { if (live()) props.failed(error); }
    finally { if (live()) busy.set(false); }
  }
  const field = (name: string, value: typeof title, hint = name) => <View class="gap-1">
    <Text class="text-sm text-muted-foreground">{name}</Text>
    <PanelInput accessibilityLabel={name} placeholder={hint} readonly={busy()} value={value()} onChange={e => value.set(e.value)} />
  </View>;
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-2">
    <If when={memory.pendingCreate() && !busy()}>
      <Text>{t("worktrees.panel.creation_unconfirmed")}</Text>
    </If>
    {field(t("worktrees.panel.task_title"), title)}
    {field(t("worktrees.panel.description"), description)}
    <Text>{t("worktrees.panel.creation_hint")}</Text>
    <PanelRow>
      <PanelAction label={t("worktrees.panel.run_first_turn")} selected={run()} disabled={busy()} onPress={() => run.set(!run())} />
      <PanelAction label={t("worktrees.panel.advanced")} selected={advanced()} disabled={busy()} onPress={() => {
        advanced.set(!advanced()); if (advanced() && !settings()) void configure(false);
      }} />
    </PanelRow>
    <If when={advanced()}>
      {field(t("worktrees.panel.base_ref"), base, "HEAD")}
      {field(t("worktrees.panel.task_branch"), branch, "task/…")}
      {field(t("worktrees.panel.local_merge_target"), target)}
      {field(t("worktrees.panel.parent_directory"), path, settings()?.default_parent ?? ".worktrees/")}
      <If when={props.manageable}>
        {field(t("worktrees.panel.default_parent"), parent, ".worktrees/")}
        <PanelRow>
          <PanelAction label={t("worktrees.panel.save_location")} disabled={busy() || !settings()} onPress={() => void configure(true)} />
          <PanelAction label={t("worktrees.panel.reload_settings")} disabled={busy()} onPress={() => void configure(false)} />
          <If when={saved()}><Text>{t("worktrees.panel.saved")}</Text></If>
        </PanelRow>
      </If>
    </If>
    <PanelRow>
      <PanelAction tone="primary" label={t("worktrees.panel.create_task")} disabled={busy() || !title().trim() || (run() && !description().trim())} onPress={() => void create()} />
      <PanelAction label={t("worktrees.panel.cancel")} disabled={busy()} onPress={props.cancel} />
    </PanelRow>
  </View></Scroll>;
}
