import { cleanup, computed, effect, linkedSignal, signal, type Signal } from "nsh";
import { type PanelSdk, RpcError } from "../../shell/sdk";

export function parseDirectoryCommand(input: string): string | null {
  const match = /^\s*\/cwd(?=\s|$) *(.*?) *$/is.exec(input);
  return match ? match[1] : null;
}

export function directoryPath(input: string): string | null {
  if (/[\x00-\x1f\x7f-\x9f]/.test(input)) return null;
  const path = /^['"]/.test(input) && input.at(-1) === input[0] ? input.slice(1, -1)
    : /['"]$/.test(input) ? "" : input;
  return /^(?:\/|[a-z]:[\\/]|\\\\[^\\]+\\[^\\]+)/i.test(path) ? path : null;
}

type Directory = {
  revision: number;
  state: "default" | "selected" | "restricted" | "unavailable";
  cwd?: string;
};
type Reply = Directory & { error?: string; suggestions?: string[]; confirmation?: string };
export type DirectoryChoice = { action: "reset" } | { action: "switch" | "check_create"; path: string };
type Action = DirectoryChoice | { action: "inspect" }
  | { action: "create"; path: string; confirmation: string };
type Correction = { message: string; creating?: boolean; suggestions?: string[]; target?: string; confirmation?: string; command?: string };

const errors: Record<string, [string, string]> = {
  invalid_path: ["Enter an absolute path on the Core host.", "请输入 Core 主机上的绝对路径。"],
  not_found: ["Folder not found. Check the path on the Core host.", "未找到目录，请检查 Core 主机上的路径。"],
  not_directory: ["Choose a folder instead of a file.", "请选择目录，不能选择文件。"],
  permission_denied: ["You do not have access to this folder.", "你没有访问此目录的权限。"],
  unavailable: ["Directory unavailable. Choose another folder or reset.", "目录不可用，请重新选择或重置。"],
  conflict: ["The working directory changed. Check the current folder and try again.", "工作目录已变更，请核对后重试。"],
  confirmation_expired: ["Confirmation expired. Select the folder again.", "确认已过期，请重新选择目录。"],
  parent_changed: ["The parent folder changed. Select it again.", "上级目录已变更，请重新选择。"],
  already_exists: ["This name is already in use. Check the path and try again.", "此名称已被使用，请核对路径后重试。"],
  created_but_not_selected: ["Folder created but not selected. Choose the existing folder to retry.", "目录已创建，切换失败。请从现有目录中重新选择。"],
};

export function createSessionDirectory(sdk: PanelSdk, session: () => string | null, draft: Signal<string>, chinese: () => boolean) {
  const snapshot = signal<Directory | null>(null);
  const clearPath = () => snapshot.update(current => current?.state === "restricted" ? current : null);
  const showDefaultPath = linkedSignal(() => {
    draft();
    return false;
  });
  const correction = signal<Correction | null>(null);
  const registrationFailure = signal<number | null>(null);
  const pendingRead = signal<number | null>(null);
  const changing = signal(false);
  const busy = computed(() => pendingRead() !== null || changing());
  const key = computed(session);
  let generation = 0;
  let minimumRevision = 0;
  let lastRead = 0;
  const failed = () => chinese() ? "无法读取或更改工作目录，请重试。" : "Could not read or change the working directory. Try again.";

  async function prepareSession(session_key: string, path: string, current: () => boolean) {
    const before = await sdk.invoke("sessions.directory", { session_key, action: "inspect" }) as Reply;
    if (!current()) return;
    if (before?.error || before?.state !== "default" || !Number.isSafeInteger(before.revision)) throw new Error(failed());
    const reply = await sdk.invoke("sessions.directory", {
      session_key, action: "switch", path, expected_revision: before.revision,
    }) as Reply;
    if (reply?.error) throw new Error(errors[reply.error]?.[chinese() ? 1 : 0] ?? failed());
    if (reply?.state !== "selected" || !reply.cwd || !Number.isSafeInteger(reply.revision)) throw new Error(failed());
  }

  function guardSubmission() {
    const epoch = generation;
    const revision = minimumRevision;
    return () => !busy() && epoch === generation && revision === minimumRevision;
  }

  async function request(action: Action, command?: string, background = false) {
    const session_key = key();
    if (!session_key || !sdk.active() || (!background && busy())) return;
    const epoch = generation;
    const read = action.action === "inspect" ? ++lastRead : null;
    const current = () => sdk.active() && epoch === generation && session_key === key() &&
      (read === null || read === pendingRead());
    if (read === null) changing.set(true);
    else pendingRead.set(read);
    if (background) clearPath();
    else correction.set(null);
    try {
      const revision = read === null ? snapshot()?.revision : undefined;
      if (read === null && (revision === undefined || revision < minimumRevision)) {
        correction.set({ message: errors.conflict[chinese() ? 1 : 0] });
        if (revision === undefined) void request({ action: "inspect" }, undefined, true);
        return;
      }
      const reply = await sdk.invoke("sessions.directory", {
        session_key, ...action, ...(read === null ? { expected_revision: revision } : {}),
      }) as Reply;
      if (!current()) return;
      if (!Number.isSafeInteger(reply?.revision) || !["default", "selected", "restricted", "unavailable"].includes(reply.state)) throw new Error();
      if (reply.revision < minimumRevision) return;
      minimumRevision = reply.revision;
      if (read === null) pendingRead.set(null);
      snapshot.set({ revision: reply.revision, state: reply.state, cwd: reply.state === "restricted" ? undefined : reply.cwd });
      if (reply.state === "restricted") {
        correction.set(null);
        return;
      }
      if (reply.error || reply.confirmation) {
        const creating = action.action === "check_create" && !!reply.confirmation && reply.error === "not_found";
        const message = creating ? (chinese() ? "在 Core 主机上新建此目录？" : "Create this folder on the Core host?")
          : reply.error ? errors[reply.error]?.[chinese() ? 1 : 0] ?? reply.error : failed();
        correction.set({ message, creating, suggestions: creating ? [] : reply.suggestions?.slice(0, 5),
          target: "path" in action ? action.path : undefined, confirmation: reply.confirmation, command });
      } else if (command && draft() === command) draft.set("");
      showDefaultPath.set(!background && reply.state === "default");
    } catch (error) {
      if (!current()) return;
      if (read !== null) clearPath();
      correction.set({ message: error instanceof RpcError ? error.message : failed() });
    } finally {
      if (current()) {
        if (read === null) changing.set(false);
        else pendingRead.set(null);
      }
    }
  }

  effect(() => {
    const active = key();
    ++generation;
    minimumRevision = 0;
    registrationFailure.set(null);
    snapshot.set(null);
    correction.set(null);
    pendingRead.set(null);
    changing.set(false);
    if (active) void request({ action: "inspect" }, undefined, true);
  });
  cleanup(sdk.on("sessions.directory.changed", ({ data }) => {
    const update = data as { session_key?: string; revision?: number; recents_failed?: boolean } | null;
    if (!update?.session_key || update.session_key !== key() || typeof update.revision !== "number" ||
      !Number.isSafeInteger(update.revision) || update.revision < minimumRevision) return;
    if (update.recents_failed) registrationFailure.set(update.revision);
    if (update.revision === minimumRevision) return;
    minimumRevision = update.revision;
    correction.set(null);
    void request({ action: "inspect" }, undefined, true);
  }));
  const recentsFailed = () => snapshot()?.state === "selected" && registrationFailure() === snapshot()?.revision;
  return { snapshot, showDefaultPath, busy, correction, recentsFailed, request, guardSubmission, prepareSession };
}
