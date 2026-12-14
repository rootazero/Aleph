// Personal preferences: read and write them, and apply appearance to the
// running app. The rules (defaults, repair, the theme tokens) live in Rust
// (`PanelModel.prefs`, `shared_ui_logic::prefs`); this file only wires them.
import { host, platform, setColorScheme, setTheme, signal, Storage, type Theme } from "nsh";
import { PanelModel } from "aleph/panel";

// One per device, not per Gateway: same as `shared_ui_logic::prefs::PREFS_STORAGE_KEY`.
export const PREFS_KEY = "aleph.panel.prefs.v1";

export type Scheme = "system" | "light" | "dark";
export type LightAltitude = "sunrise" | "cloudLine" | "cruising";
export type DarkAltitude =
  | "stratosphere" | "karmanLine" | "lowOrbit" | "pleiades" | "orionNebula" | "andromeda" | "edgeOfLight";
export type Translucency = "solid" | "frosted" | "clear";

export const SCHEMES = [
  { value: "system", label: "System", chinese: "跟随系统" },
  { value: "light", label: "Light", chinese: "浅色" },
  { value: "dark", label: "Dark", chinese: "深色" },
] as const;

export const TRANSLUCENCIES = [
  { value: "solid", label: "Solid", chinese: "实色" },
  { value: "frosted", label: "Frosted", chinese: "磨砂" },
  { value: "clear", label: "Clear", chinese: "通透" },
] as const;

/** One entry of `PanelModel.altitudes()`: a gradient the Panel can stand on. */
export type Altitude = {
  id: LightAltitude | DarkAltitude;
  name: string;
  height: string;
  scheme: "light" | "dark";
  stops: [string, string, string, string];
};

// Chinese names; the English name and height come from the Rust table.
export const ALTITUDE_CHINESE: Record<LightAltitude | DarkAltitude, string> = {
  sunrise: "日出",
  cloudLine: "云线",
  cruising: "巡航高度",
  stratosphere: "平流层",
  karmanLine: "卡门线",
  lowOrbit: "近地轨道",
  pleiades: "昴星团",
  orionNebula: "猎户座星云",
  andromeda: "仙女座",
  edgeOfLight: "光之边缘",
};

/**
 * Whether this renderer draws `backdropFilter`. Linux does not, so its panes
 * are made more opaque by the theme rather than showing a sharp gradient.
 */
export function backdropBlurred(): boolean {
  return platform.os !== "linux";
}

// Measured in the altitude run (docs/superpowers/runs): 24 px keeps chat
// scrolling free of hitches on the Mac mini M4.
const PANE_BLUR = "blur(24px) saturate(1.5)";
const backdrop = signal<string | null>(null);

/** The backdrop filter of structural panes; `null` when panes are solid or nothing is blurred. */
export const paneBackdrop = () => backdrop();

export type FontScale = "compact" | "default" | "cozy" | "large" | "largest";
export type Roundness = "sharp" | "slight" | "default" | "round" | "extra";
export type Density = "compact" | "cozy" | "spacious";

export type Appearance = {
  scheme: Scheme;
  light: LightAltitude;
  dark: DarkAltitude;
  translucency: Translucency;
  fontFamily?: string;
  fontScale: FontScale | { custom: number };
  roundness: Roundness;
  density: Density;
  pixelCompanion: "on" | "off";
};

export type DiffViewMode = "auto" | "unified" | "split";

export type Binding = { key: string } | "cleared";

// The shape `PanelModel.prefs` returns (`src/lib.rs`).
export type Prefs = {
  appearance: Appearance;
  diffViewMode: DiffViewMode;
  workspaceWidth: number | null;
  rightWorkspaceSlot: string | null;
  typingSpeed: number;
  keybindings: Record<string, Binding>;
  stored: string;
  repair: "corrupt" | "unknown_version" | null;
  theme: Theme;
  fontFactor: number | null;
  density: Density;
};

// Row padding and gaps per density. NSH fixes its spacing unit at build
// time, so density is a class choice rather than a theme token.
export const DENSITY_CLASSES: Record<Density, { row: string; gap: string }> = {
  compact: { row: "px-2 py-1", gap: "gap-1" },
  cozy: { row: "px-3 py-1.5", gap: "gap-1.5" },
  spacious: { row: "px-3 py-2", gap: "gap-2" },
};

/** The stored preferences text, or `null` when there is none or it cannot be read. */
export async function loadStored(): Promise<string | null> {
  try {
    const stored = await Storage.getItem(PREFS_KEY);
    if (stored != null || platform.os !== "web" || !host.available()) return stored ?? null;
    const legacy = await host.call("aleph.legacyBrowserPrefs", null);
    if (!legacy || typeof legacy !== "object" || !Object.values(legacy).some((value) => typeof value === "string")) {
      return null;
    }
    // Prefer an existing NSH preference if another tab created it meanwhile.
    const current = await Storage.getItem(PREFS_KEY);
    if (current != null) return current;
    const imported = PanelModel.legacyBrowserPrefs(legacy);
    await persistPrefs(imported);
    return imported;
  } catch {
    return null;
  }
}

/** The preferences a stored text (or none) gives, repaired if needed. */
export function readPrefs(stored: string | null): Prefs {
  return PanelModel.prefs(stored, backdropBlurred()) as Prefs;
}

// Writes run one after another, so the last edit is the one that stays
// stored even when an earlier write is still pending.
let pendingWrite: Promise<unknown> = Promise.resolve();

/**
 * Store a stored form the model returned. Resolves `false` when the device
 * refused it (storage full, unavailable); the edit still shows until the
 * Panel restarts.
 */
export function persistPrefs(stored: string): Promise<boolean> {
  const write = pendingWrite.then(() => Storage.setItem(PREFS_KEY, stored)).then(
    () => true,
    () => false,
  );
  pendingWrite = write;
  return write;
}

/**
 * Apply colours, corners and light/dark to this app, and hand the text size
 * to the host. The answer says whether the host could apply the text size.
 */
async function applyPrefs(prefs: Prefs, resize: boolean): Promise<boolean | undefined> {
  setTheme(prefs.theme);
  setColorScheme(prefs.appearance.scheme);
  backdrop.set(prefs.appearance.translucency !== "solid" && backdropBlurred() ? PANE_BLUR : null);
  if (!resize) return;
  if (!host.available()) return false;
  try {
    await host.call("aleph.fontScale", prefs.fontFactor);
    return true;
  } catch {
    return false;
  }
}

type Target = "desktop" | "tui";
type Snapshot = {
  revision: number;
  desktop: unknown;
  tui: { family?: string; size?: number; theme: string };
  warnings: string[];
};
export type Browse = { step: "root" | "font" | "theme" }
  | { step: "typography" | "family" | "size" | "palette"; target: Target };
type Mutation = { edit: object; target: Target; stored?: string };
type Result = Mutation | { error: string } | { browse: Browse; themes: string[] };
export type AppearancePickerState = { browse: Browse; themes: string[]; finish: (saved: boolean) => void };

export function createPreferences(chinese: () => boolean) {
  const native = platform.os !== "web";
  const prefs = signal<Prefs | null>(null);
  const snapshot = signal<Snapshot | null>(null);
  const picker = signal<AppearancePickerState | null>(null);
  const status = signal("");
  const saveFailed = signal(false);
  const fontScaleSupported = signal(true);
  const t = (en: string, zh: string) => chinese() ? zh : en;
  let resizeId = 0;
  let operation = 0;
  let legacy: string | null = null;
  let repairPending = false;
  const requireRepair = (loaded: Prefs) => {
    if (!native || !loaded.repair) return false;
    repairPending = true;
    const reason = loaded.repair === "corrupt" ? t("Invalid data", "数据损坏") : t("Unsupported version", "版本不受支持");
    status.set(`${reason} · ${t("Repair local preferences and retry. Original data preserved.", "请修复本机偏好后重试，原始数据已保留。")}`);
    return true;
  };

  const show = (next: Prefs) => {
    const resize = prefs()?.fontFactor !== next.fontFactor;
    prefs.set(next);
    if (resize) ++resizeId;
    const id = resizeId;
    void applyPrefs(next, resize).then(supported => {
      if (supported !== undefined && id === resizeId) fontScaleSupported.set(supported);
    });
  };
  const write = async (stored: string) => {
    // Device updates can run even while the Panel is showing temporary defaults.
    if (repairPending) return false;
    const saved = await persistPrefs(native && snapshot() ? PanelModel.devicePrefs(stored) : stored);
    saveFailed.set(!saved);
    return saved;
  };
  const keep = (stored: string) => {
    show(readPrefs(stored));
    return write(stored);
  };
  const reconcile = (next: Snapshot) => {
    if (!Number.isSafeInteger(next.revision)) throw new Error("Invalid appearance revision");
    if (next.revision <= (snapshot()?.revision ?? -1)) return;
    const stored = PanelModel.withDesktop(prefs()?.stored ?? readPrefs(legacy).stored, next.desktop);
    if (!stored) throw new Error("Invalid desktop appearance");
    snapshot.set(next);
    if (stored !== prefs()?.stored) show(readPrefs(stored));
  };
  const refresh = async () => {
    if (!native) return;
    if (repairPending) {
      // A failed storage read also returns null. Keep the original protected in that case.
      const restored = await loadStored() ?? legacy;
      const loaded = readPrefs(restored);
      if (requireRepair(loaded)) return;
      legacy = restored;
      repairPending = false;
      status.set("");
      show(loaded);
    }
    if (!host.available()) return;
    const initial = !snapshot();
    try {
      const next = await host.call("aleph.appearance.read", initial ? { legacy } : {}) as Snapshot;
      reconcile(next);
      if (initial && legacy !== null && PanelModel.devicePrefs(prefs()!.stored) !== legacy) {
        await write(prefs()!.stored);
      }
    } catch (error) {
      status.set(`${t("Could not read local appearance", "无法读取本机外观")} · ${String(error)}`);
    }
  };
  const load = async () => {
    legacy = await loadStored();
    const loaded = readPrefs(legacy);
    if (requireRepair(loaded)) {
      show(loaded);
      return;
    }
    await refresh();
    if (snapshot()) return;
    show(loaded);
    if (legacy !== null && loaded.stored !== legacy) await write(loaded.stored);
  };
  const save = async (mutation: Mutation) => {
    const id = ++operation;
    const before = prefs();
    const tui = mutation.target === "tui";
    const preview = t("Preview only · not saved", "仅预览 · 未保存");
    status.set(t("Saving appearance…", "正在保存外观…"));
    try {
      if (native) {
        if (!snapshot()) {
          await refresh();
          if (!snapshot()) return false;
        }
        const next = await host.call("aleph.appearance.edit", mutation.edit) as Snapshot;
        reconcile(next);
      } else if (!mutation.stored || !await keep(mutation.stored)) {
        if (id === operation) status.set(preview);
        return false;
      }
      if (id === operation) {
        const saved = native ? t("Saved Desktop appearance", "已保存桌面外观") : t("Saved in this browser", "已保存到此浏览器");
        const family = prefs()?.appearance.fontFamily;
        status.set(tui ? t("Saved TUI appearance · check each terminal for results", "已保存 TUI 外观 · 实际效果请查看各终端")
          : family ? saved + t(" · requested family unverified", " · 请求的字体未验证") : saved);
      }
      return true;
    } catch (error) {
      if (id === operation) {
        const canPreview = mutation.stored && before === prefs() && snapshot();
        if (canPreview && mutation.stored) show(readPrefs(mutation.stored));
        const failed = tui ? t("TUI appearance not saved", "未保存 TUI 外观") : t("Desktop appearance not saved", "未保存桌面外观");
        status.set(`${canPreview ? preview : failed} · ${String(error)}`);
      }
      return false;
    }
  };
  const apply = async (result: Result): Promise<boolean> => {
    if ("error" in result) {
      status.set(result.error);
      return false;
    }
    if ("browse" in result) {
      status.set("");
      picker()?.finish(false);
      return new Promise(resolve => picker.set({ ...result, finish: resolve }));
    }
    return save(result);
  };
  const select = async (text: string | null) => {
    const current = picker();
    if (!current) return;
    const result = text && PanelModel.appearanceCommand(prefs()!.stored, text, native) as Result;
    if (result && "browse" in result) {
      picker.set({ ...result, finish: current.finish });
      return;
    }
    picker.set(null);
    current.finish(result ? await apply(result) : false);
  };
  const command = async (text: string, saved?: () => void) => {
    const result = PanelModel.appearanceCommand(prefs()!.stored, text, native) as Result | null;
    if (!result) return false;
    if (await apply(result)) saved?.();
    return true;
  };
  const edit = (data: object) => apply(PanelModel.appearanceEdit(prefs()!.stored, data, native) as Result);
  const change = (axis: string, value: string) => {
    switch (axis) {
      case "scheme": case "light": case "dark": return void edit({ op: axis, value });
      case "fontScale": return void edit({ op: "desktopSize", value });
      case "fontFamily": return void edit({ op: "family", target: "desktop", value: value || null });
      case "size": return void command(`/config font desktop size ${value || "system"}`);
      case "resetFont": return void edit({ op: "resetFont", target: "desktop" });
      default: {
        const stored = PanelModel.setAppearance(prefs()!.stored, axis, value);
        if (stored) void keep(stored);
      }
    }
  };
  const reset = async () => {
    if (!await edit({ op: "resetTheme", target: "desktop" })) return;
    if (!await edit({ op: "resetFont", target: "desktop" })) return;
    const defaults = PanelModel.resetAppearance(prefs()!.stored);
    const latest = snapshot();
    await keep(latest ? PanelModel.withDesktop(defaults, latest.desktop)! : defaults);
  };
  return { prefs, saveFailed, fontScaleSupported, keep, load, refresh, change, reset, command, picker, select, status, snapshot };
}
