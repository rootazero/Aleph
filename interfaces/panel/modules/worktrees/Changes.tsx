import { resolveMessage, type MessageRef, type Translator } from "../../i18n";
import { cleanup, computed, effect, linkedSignal, Scroll, Text, View, type JSX } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { retryDelay, retryMessage } from "./selection";
import { GitPatch } from "../chat/Diff";

const scopes = ["cumulative", "committed", "staged", "unstaged", "untracked"] as const;
export type Scope = typeof scopes[number];
export type FileSelection = { id: string; scope: Scope; key?: string; index?: number };
type File = { file_id: string; selection_key: string; path: string; old_path?: string; status: string; scope: Scope };
type Files = { id: string; generation: string; files: File[]; next_cursor: string | null };
type Patch = { id: string; generation: string; file_id: string; patch: string; binary: boolean; truncated: boolean; next_cursor: number | null };

export function Changes(props: { sdk: PanelSdk; worktreeId: () => string; t: Translator; memory?: FileSelection }): JSX.Element {
  const { sdk, t } = props;
  function fileLabel({ status, old_path, path }: File) {
    return old_path
      ? t("worktrees.panel.renamed_file", { status, previous: old_path, path })
      : t("worktrees.panel.changed_file", { status, path });
  }
  function scopeLabel(key: Scope) {
    switch (key) {
      case "cumulative": return t("worktrees.panel.cumulative");
      case "committed": return t("worktrees.panel.committed");
      case "staged": return t("worktrees.panel.staged");
      case "unstaged": return t("worktrees.panel.unstaged");
      case "untracked": return t("worktrees.panel.untracked");
    }
  }
  const blocked = linkedSignal(() => { props.worktreeId(); return false; });
  let retry: ReturnType<typeof setTimeout> | undefined;
  function throttle(reason: unknown, resume: () => void) {
    const delay = retryDelay(reason);
    if (!delay) return false;
    blocked.set(true);
    error.set(retryMessage(delay));
    clearTimeout(retry);
    retry = setTimeout(() => { blocked.set(false); if (!disposed) resume(); }, delay);
    return true;
  }
  // Reset synchronously with the tree identity, including A → B → A switches.
  const scoped = <T,>(initial: T) => linkedSignal(() => { props.worktreeId(); return initial; });
  const projectId = scoped("");
  const scope = scoped<Scope>(props.memory?.scope ?? "cumulative");
  const list = scoped<Files | null>(null);
  const files = computed(() => list()?.files.filter((file) => file.scope === scope()) ?? []);
  const selected = scoped("");
  const patch = scoped<Patch | null>(null);
  const error = scoped<MessageRef | "">("");
  const loading = scoped(false);
  const reading = scoped(false);
  let epoch = 0, selection = 0, serial = 0;
  let disposed = false;
  const live = (id: string, view: number) => !disposed && sdk.active() && epoch === view &&
    props.worktreeId() === id && sdk.connection().state === "connected";

  function clearPatch() {
    selection++;
    selected.set("");
    patch.set(null);
    reading.set(false);
  }

  function forgetSelection() {
    clearPatch();
    if (props.memory) {
      props.memory.id = "";
      props.memory.key = undefined;
      props.memory.index = undefined;
    }
  }

  function reset(message: MessageRef | "" = "") {
    epoch++;
    clearPatch();
    list.set(null);
    loading.set(false);
    error.set(message);
  }

  async function load(cursor?: string) {
    if (blocked() || (cursor && cursor !== list()?.next_cursor)) return;
    const id = props.worktreeId(), view = epoch, ticket = ++serial;
    if (!id || !live(id, view)) return;
    const current = () => live(id, view) && ticket === serial;
    loading.set(true);
    try {
      const tree = await sdk.invoke("worktrees.get", { worktree_id: id }) as { id: string; project_id: string; revision: number };
      if (!current()) return;
      if (tree.id !== id) throw new Error("worktree mismatch");
      projectId.set(tree.project_id);
      const page = await sdk.invoke("worktrees.changes", { id, revision: tree.revision, cursor }) as Files;
      if (!current()) return;
      const prior = list();
      if (page.id !== id || (cursor && prior?.generation !== page.generation)) throw new Error("stale list");
      error.set("");
      if (cursor && prior) list.set({ ...page, files: prior.files.concat(page.files) });
      else {
        if (prior?.generation === page.generation) return;
        clearPatch();
        list.set(page);
      }
      const saved = props.memory;
      if (saved?.key && saved.scope === scope()) {
        const matches = page.files.filter(file => file.scope === saved.scope && file.selection_key === saved.key);
        // A second match can also arrive on a later page.
        if (matches.length > 1 || (selected() && matches.length)) return forgetSelection();
        if (selected()) return;
        if (matches.length) void read(matches[0].file_id);
        // Revisit only previously loaded pages and one boundary page after insertions.
        else if (page.next_cursor && page.files.length && (list()?.files.length ?? 0) <= (saved.index ?? 0) + page.files.length) {
          await load(page.next_cursor);
        }
      }
    } catch (reason) {
      if (current() && !throttle(reason, () => void load(cursor))) reset({ key: "worktrees.panel.changes_unavailable", args: undefined });
    } finally {
      if (current()) loading.set(false);
    }
  }

  async function read(file_id: string, cursor?: number) {
    const page = list();
    if (!page || blocked()) return;
    const { id, generation } = page;
    const view = epoch, request = ++selection;
    const current = () => live(id, view) && request === selection && list()?.generation === generation;
    selected.set(file_id);
    if (props.memory) {
      const index = page.files.findIndex(file => file.file_id === file_id);
      props.memory.id = file_id;
      props.memory.index = index;
      props.memory.key = page.files[index]?.selection_key;
    }
    if (cursor === undefined) patch.set(null);
    reading.set(true);
    try {
      const value = await sdk.invoke("worktrees.diff", { id, generation, file_id, cursor }) as Patch;
      if (!current()) return;
      if (value.id !== id || value.file_id !== file_id || value.generation !== generation) throw new Error("stale patch");
      patch.set({ ...value, patch: (patch()?.patch ?? "") + value.patch });
      reading.set(false); error.set("");
    } catch (reason) {
      if (!current()) return;
      reading.set(false);
      if (!throttle(reason, () => { if (current()) void read(file_id, cursor); else void load(); })) {
        reset({ key: "worktrees.panel.patch_unavailable", args: undefined });
      }
    }
  }

  function reconnect() {
    clearTimeout(retry); blocked.set(false); reset();
    void load();
  }
  effect(() => {
    props.worktreeId();
    clearTimeout(retry);
    const view = ++epoch;
    void Promise.resolve().then(() => { if (!disposed && epoch === view) void load(); });
  });
  const stop = sdk.subscribe(reconnect);
  const stopEvents = sdk.on("worktrees.changed", ({ data }) => {
    if ((data as { worktree_id?: string })?.worktree_id === props.worktreeId()) reconnect();
  });
  const stopProjects = sdk.on("projects.changed", ({ data }) => {
    // A removal can arrive before the initial worktrees.get completes.
    const changed = (data as { project_id?: string })?.project_id;
    if (!projectId() || !changed || changed === projectId()) reconnect();
  });
  // External Git writes have no Core event. Poll only the mounted, active view.
  const timer = setInterval(() => { if (!loading() && list()) void load(); }, 15000);
  cleanup(() => { disposed = true; clearInterval(timer); clearTimeout(retry); stop(); stopEvents(); stopProjects(); });

  return <View class="min-h-0 flex-1 gap-2">
    <View class="flex-row flex-wrap gap-1">
      <Each of={scopes}>{(key) => <PanelAction label={scopeLabel(key())} selected={scope() === key()}
        tone={scope() === key() ? "neutral" : "quiet"} onPress={() => { forgetSelection(); scope.set(key()); if (props.memory) props.memory.scope = key(); }} />}</Each>
      <PanelAction label={t("worktrees.panel.refresh")} disabled={blocked() || loading()} onPress={reconnect} />
    </View>
    <If when={error()}><Text class="text-destructive">{resolveMessage(t, error())}</Text></If>
    <If when={loading() && !list()}><Text>{t("worktrees.panel.loading_changes")}</Text></If>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-1">
        <Each of={files()}>{(file) => <PanelAction class="self-start" selected={selected() === file().file_id}
          tone={selected() === file().file_id ? "neutral" : "quiet"}
          label={fileLabel(file())}
          onPress={() => void read(file().file_id)} />}</Each>
        <If when={list()?.next_cursor}>
          <PanelAction label={t("worktrees.panel.more_files")} disabled={loading()} onPress={() => void load(list()?.next_cursor ?? undefined)} />
        </If>
        <If when={list() && !list()?.next_cursor && !files().length}><Text>{t("worktrees.panel.no_changes")}</Text></If>
      </View>
    </Scroll>
    <If when={reading()}><Text>{t("worktrees.panel.loading_patch")}</Text></If>
    <If when={patch()}>{(detail) => <Scroll class="flex-1" scrollbar>
      <View class="gap-1">
        <If when={detail().binary} else={<GitPatch patch={() => detail().patch} />}><Text>{t("worktrees.panel.binary_file")}</Text></If>
        <If when={detail().truncated}><Text>{t("worktrees.panel.patch_truncated")}</Text></If>
        <If when={detail().next_cursor != null}>
          <PanelAction label={t("worktrees.panel.more_patch")} disabled={reading()} onPress={() => void read(detail().file_id, detail().next_cursor ?? undefined)} />
        </If>
      </View>
    </Scroll>}</If>
  </View>;
}
