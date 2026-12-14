import { cleanup, effect, host, lifecycle, signal } from "nsh";
import { PanelModel } from "aleph/panel";
import { applyPrefs, loadStored, persistPrefs, readPrefs, type Appearance, type FontResult, type Prefs } from "./prefs";

type Target = "desktop" | "tui";
type Snapshot = {
  revision: number;
  target: Target;
  canEditTui: boolean;
  watching: boolean;
  appearance: Appearance | null;
  family: string | null;
  points: number | null;
  theme: string | null;
};
type Command = { kind: "list" } | { kind: "error"; message: string } | { kind: "reopenTui" }
  | { kind: "query"; target: Target; category: "font" | "theme" }
  | { kind: "edit"; target: Target; edit: unknown };

function localPrefs(stored: string) {
  const data = JSON.parse(stored);
  data.appearance = { pixelCompanion: data.appearance.pixelCompanion };
  return JSON.stringify(data);
}

function merge(stored: string, appearance: Appearance) {
  const data = JSON.parse(stored);
  data.appearance = { ...appearance, pixelCompanion: data.appearance.pixelCompanion };
  return readPrefs(JSON.stringify(data));
}

/** One controller per surface. A native record supersedes legacy data only after import. */
export function appearanceController(native: boolean, current: () => Prefs | null, show: (p: Prefs) => void,
  failed: (value: boolean) => void, report: (message: string) => void, generation: () => number, chinese: () => boolean) {
  const fonts = signal<FontResult>({ factor: null, family: "inherited", size: "inherited" });
  const t = (en: string, zh: string) => chinese() ? zh : en;
  let disposed = false;
  let revision = -1;
  let rendering = 0;
  let saved = true;
  let nativeStore = false;
  let nativeError = "";
  let preserveLegacy = false;
  let pending: Promise<unknown> = Promise.resolve();
  cleanup(() => { disposed = true; });

  async function present(next: Prefs) {
    const ticket = ++rendering;
    show(next);
    const result = await applyPrefs(next);
    if (disposed || ticket !== rendering) return;
    fonts.set(result);
    if (result.factor !== next.fontFactor) show({ ...next, fontFactor: result.factor });
  }
  function save(stored: string) {
    if (preserveLegacy) return Promise.resolve(false);
    return persistPrefs(nativeStore ? localPrefs(stored) : stored).then(ok => {
      if (!disposed) { saved = ok; failed(!ok); }
      return ok;
    });
  }
  function keep(stored: string) {
    void present(readPrefs(stored));
    return save(stored);
  }
  async function call(data: object): Promise<Snapshot> {
    const result = await host.call("aleph.appearance", data) as Snapshot;
    if (!result || !Number.isSafeInteger(result.revision)) throw new Error("Invalid local appearance response");
    return result;
  }
  async function accept(snapshot: Snapshot, initial?: Prefs) {
    if (disposed || !snapshot.appearance || snapshot.revision <= revision) return;
    const base = current() ?? initial;
    if (!base) return;
    revision = snapshot.revision;
    await present(merge(base.stored, snapshot.appearance));
  }
  async function refresh() {
    if (!nativeStore || disposed) return;
    try { await accept(await call({ op: "read", target: "desktop" })); }
    catch (e) { if (!disposed) report(String(e)); }
  }
  if (native && host.available()) {
    cleanup(host.on("aleph.appearance.changed", () => { void refresh(); }));
    effect(() => { generation(); if (lifecycle() === "active") void refresh(); });
  }
  const ready = loadStored().then(async stored => {
    if (disposed) return;
    const loaded = readPrefs(stored ?? null);
    preserveLegacy = stored === undefined || loaded.repair === "unknown_version";
    if (preserveLegacy) {
      saved = false;
      failed(true);
      report(t("Could not read preferences. Restore them and reopen the Panel.", "无法读取偏好，请恢复数据后重新打开面板。"));
    }
    if (native && host.available()) {
      try {
        if (loaded.repair === "corrupt") preserveLegacy = true;
        const snapshot = await call(preserveLegacy ? { op: "read", target: "desktop" }
          : { op: "import", appearance: loaded.appearance });
        if (disposed) return;
        nativeStore = true;
        await accept(snapshot, loaded);
        if (!snapshot.watching) report(t("Live appearance updates unavailable", "外观实时更新不可用"));
        if (stored !== null && !loaded.repair && localPrefs(loaded.stored) !== stored) await save(loaded.stored);
        await refresh();
        return;
      } catch (e) {
        nativeError = String(e);
        // Old and test hosts may lack the new handler. A real storage error
        // keeps the original data for recovery, and is visible to the user.
        if (!nativeError.includes('handles no "aleph.appearance"')) {
          failed(true); report(nativeError);
        } else {
          nativeError = "";
          if (loaded.repair === "corrupt") preserveLegacy = false;
        }
      }
    }
    await present(loaded);
    if (!nativeError && stored !== null && loaded.stored !== stored) await save(loaded.stored);
  });

  function enqueue<T>(job: () => Promise<T>): Promise<T> {
    const run = pending.then(() => ready).then(() => {
      if (disposed) throw new Error("Panel closed");
      return job();
    });
    pending = run.catch(() => undefined);
    return run;
  }
  function change(axis?: string, value?: string) {
    const edit = async () => {
      const p = current();
      if (!p) return;
      if (nativeError && axis !== "pixelCompanion") throw new Error(nativeError);
      if (nativeStore && axis !== "pixelCompanion") {
        await accept(await call(axis ? { op: "axis", axis, value } : { op: "reset" }));
        return;
      }
      const stored = axis ? PanelModel.setAppearance(p.stored, axis, value!) : PanelModel.resetAppearance(p.stored);
      if (stored) await keep(stored);
    };
    void enqueue(edit).catch(e => { failed(true); report(String(e)); });
  }
  function describe(a: Appearance) {
    const size = a.fontSize != null ? a.fontSize + " pt" : a.fontScale === "default" && !a.fontScaleExplicit ? "system" : a.fontScale;
    const status = fonts();
    return `desktop · font ${a.fontFamily ?? "system"} (${status.family}) · ${size} (${status.size}) · theme ${a.scheme} (${a.light} / ${a.dark})`;
  }
  async function run(input: string) {
    const cmd = PanelModel.parseConfig(input) as Command | null;
    if (!cmd || cmd.kind === "error") return cmd?.message ?? "Invalid /config";
    if (cmd.kind === "reopenTui") return t("Reopen from the local TUI", "请在本机 TUI 中执行重开命令");
    const at = generation();
    return enqueue(async () => {
      const p = current()!;
      const target = cmd.kind === "list" ? "desktop" : cmd.target;
      if (target === "tui" && (!nativeStore || at !== generation())) return t("TUI requires a local Desktop connection", "仅本机 Desktop 连接可访问 TUI 外观");
      if (nativeError) throw new Error(nativeError);
      let peer = false;
      if (nativeStore) {
        const snapshot = await call(cmd.kind === "edit" ? { op: "edit", target, edit: cmd.edit } : { op: "read", target });
        if (disposed || (target === "tui" && at !== generation())) return t("Connection changed", "连接已切换");
        if (target === "tui") return `tui · font ${snapshot.family ?? "system"} · ${snapshot.points ? snapshot.points + " pt" : "system"} · theme ${snapshot.theme ?? "amber"} · ${t("saved settings, check TUI for active values", "保存值，生效情况请在 TUI 查看")}`;
        peer = snapshot.canEditTui;
        await accept(snapshot);
      } else if (cmd.kind === "edit") {
        const stored = PanelModel.editConfig(p.stored, input);
        if (!stored) return "Invalid /config";
        await Promise.all([present(readPrefs(stored)), save(stored)]);
      }
      const usage = cmd.kind === "list" ? `/config font|theme desktop${peer ? "|tui" : ""} · ` : "";
      return usage + describe(current()!.appearance) + (saved ? "" : t(" · session only", " · 仅本次生效"));
    }).catch(e => String(e));
  }
  return { keep, change, run, fonts };
}
