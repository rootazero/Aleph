import { signal, type Signal } from "nsh";
import type { FileSelection } from "./Changes";
import { newIdempotencyKey } from "../chatIdempotency";
import type { PreviewMemory } from "./Preview";
import type { PanelEvent } from "../../shell/sdk";
import { sessions, type Snapshot } from "./selection";
import { TaskRuns, type RunRegistration } from "./runs";

export type CreateInput = {
  project_id: string; title: string; description: string | null; base_ref: string | null;
  branch: string | null; merge_target: string | null; path: string | null;
};
type PendingCreate = { input: CreateInput; key: string; digest: string; run: boolean };
export type Pane = "conversation" | "terminal" | "diff" | "preview";
function taskView() {
  return {
    ready: signal(false), session: signal(""), drafts: new Map<string, Signal<string>>(), checked: signal(false),
    width: signal<number | null>(null), height: signal(230), pane: signal<Pane>("conversation"),
    rail: signal(true), file: { id: "", scope: "cumulative" } as FileSelection, tab: null as string | null,
    preview: {} as PreviewMemory,
  };
}

// Owned by Shell, never serialized. Only the authorized list may expose a retained view.
export class TaskMemory {
  // Concurrent removals must all resolve before the workbench or composer can reopen.
  readonly pendingRemovals = signal(0);
  isolated() { return this.pendingRemovals() > 0; }
  readonly pendingCreate = signal<PendingCreate | null>(null);
  creation(input: CreateInput, run: boolean) {
    const digest = JSON.stringify(input), prior = this.pendingCreate();
    const key = prior?.digest === digest ? prior.key : newIdempotencyKey();
    const pending = { input, digest, key, run };
    this.pendingCreate.set(pending);
    return pending;
  }
  revoke() {
    this.pendingCreate.set(null);
    this.reconcile([]);
  }
  readonly selected = signal("");
  readonly listOpen = signal(true);
  readonly views = new Map<string, ReturnType<typeof taskView>>();
  readonly terminals = new Map<string, string>();
  readonly operations = new Map<string, string>();
  readonly runs = new TaskRuns();
  readonly drafts = new Map<string, Signal<string>>();
  constructor(readonly forgetComposer: (key: string) => void, readonly clearText: (key: string, text: string) => void) {}
  view(id: string) {
    let state = this.views.get(id);
    if (!state) { state = taskView(); this.views.set(id, state); }
    return state;
  }
  draft(id: string, key: string) {
    const drafts = this.view(id).drafts;
    let value = drafts.get(key);
    if (!value) { value = signal(""); drafts.set(key, value); this.drafts.set(key, value); }
    return value;
  }
  reconcile(rows: Snapshot[]) {
    for (const tree of rows) {
      const state = this.view(tree.id);
      const keys = sessions(tree);
      state.ready.set(tree.state === "ready");
      if (tree.state !== "ready") {
        state.checked.set(false); state.preview = {};
        for (const key of keys) this.runs.forget(key);
      }
      for (const key of keys) this.draft(tree.id, key);
      if (!keys.includes(state.session())) state.session.set(keys[0] ?? "");
    }
    for (const [id, state] of this.views) {
      const tree = rows.find(t => t.id === id);
      const keys = tree ? sessions(tree) : [];
      for (const key of state.drafts.keys()) if (!keys.includes(key)) {
        this.forgetComposer(key); this.drafts.delete(key); state.drafts.delete(key); this.runs.forget(key);
      }
      if (!tree) { state.ready.set(false); this.views.delete(id); this.terminals.delete(id); }
    }
    if (!rows.length) this.operations.clear();
    if (!this.views.has(this.selected())) { this.selected.set(""); this.listOpen.set(true); }
  }
  target(session: string) {
    if (this.isolated()) return;
    for (const [id, state] of this.views) if (state.drafts.has(session) && state.ready()) return id;
  }
  receive(event: PanelEvent) {
    const frame = event.data as { session_key?: string; run_id?: string; registrations?: Record<string, RunRegistration> };
    if (event.topic === "stream.running_set_changed") {
      for (const [key, entry] of Object.entries(frame?.registrations ?? {})) {
        if (this.drafts.has(key)) this.runs.restore(key, entry.run_id, entry.phase);
      }
    } else if (!frame?.session_key || this.drafts.has(frame.session_key)) {
      const session = this.runs.eventSession(frame);
      this.runs.receive(event);
      return session;
    }
  }
}

export type ProjectChange = { project_id?: string; affected_user?: string };
const REMOVAL_IDENTITY_TIMEOUT_MS = 5000;
async function resolveRemovalUser(user: Promise<string | undefined>) {
  let timeout: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([user, new Promise<undefined>(resolve => {
      timeout = setTimeout(() => resolve(undefined), REMOVAL_IDENTITY_TIMEOUT_MS);
    })]);
  } catch { return undefined; }
  finally { clearTimeout(timeout); }
}

export async function revalidateTaskAccess(
  tasks: Map<string, TaskMemory>, read: () => Promise<unknown>, change?: ProjectChange,
  user?: string | Promise<string | undefined>,
) {
  const project = change?.project_id;
  const cached = [...tasks].filter(([id]) => !project || project === id);
  if (!cached.length) return;
  function discard(id: string, memory: TaskMemory) {
    if (tasks.get(id) !== memory) return;
    memory.revoke();
    tasks.delete(id);
  }
  // A later directory may already include a removed and readmitted user.
  if (project && change?.affected_user) {
    const memory = cached[0][1];
    const pending = typeof user !== "string";
    if (pending) memory.pendingRemovals.update(n => n + 1);
    try {
      const id = pending && user ? await resolveRemovalUser(user) : user;
      if (typeof id !== "string" || !id.trim() || change.affected_user === id) {
        discard(project, memory);
        return;
      }
    } finally {
      if (pending) memory.pendingRemovals.update(n => n - 1);
    }
  }
  const result = await read() as { projects: { id: string }[] };
  const visible = new Set(result.projects.map(row => row.id));
  for (const [id, memory] of cached) if (!visible.has(id)) discard(id, memory);
}
