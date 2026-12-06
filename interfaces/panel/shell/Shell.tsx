// The Panel shell: a fixed two-column frame (menu on the left, the mounted
// module or Settings on the right), connection, the capability snapshot, the
// user's layout and personal preferences. Layout, projection and preference
// rules live in the Rust `aleph/panel` module.
import { batch, cleanup, colorScheme, computed, effect, horizontalSizeClass, host, locale, platform, signal, Storage, Text, View, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import { AlertModel, PanelModel } from "aleph/panel";
import { Agents } from "../modules/Agents";
import { Capabilities } from "../modules/Capabilities";
import { Chat } from "../modules/Chat";
import { createExecutionApprovals } from "../modules/chat/ExecutionApprovals";
import { MemoryNebula } from "../modules/MemoryNebula";
import { Overview } from "../modules/Overview";
import { Projects } from "../modules/Projects";
import { CommunityModule } from "../modules/CommunityModule";
import { BrowserPanelButton } from "./BrowserPanelButton";
import { Sessions } from "../modules/Sessions";
import { Teams } from "../modules/Teams";
import { Terminal } from "../modules/Terminal";
import { Voice } from "../modules/Voice";
import { VOICE_CAPTURE_HOST_TIMEOUT_MS } from "../modules/voiceHostAudio";
import { CommandPalette } from "./CommandPalette";
import { bindCommands, type Command, type KeyedCommand, menuCommands, resolveKeys, shellCommands } from "./commands";
import { connectRemote } from "./auth";
import { PairingForm } from "./PairingForm";
import { applyPrefs, type Binding, loadStored, persistPrefs, type Prefs, readPrefs } from "./prefs";
import { connectionChanged, createPanelRpc, readConnection } from "./panelRpc";
import { createReembedJob } from "./reembedJob";
import { type CommandSpec, type ConnectionState, createSdk, type DashboardSection, type Intent, type ObservationPosition, type PanelEvent, type PanelRoute, type PanelSdk, type ShellAccess } from "./sdk";
import { Settings } from "./Settings";
import { SettingsSidebar } from "./SettingsSidebar";
import { isSettingsSection, type SettingsSection } from "./settingsSections";
import { ChatSidebar, type ChatSidebarContent } from "./ChatSidebar";
import { PANEL_CONTENT, PanelWorkspace, tabLabel, windowTopColors } from "./panelLook";
import { Sidebar, SidebarModules } from "./Sidebar";
import { MoreDrawer } from "./MoreDrawer";
import { PhoneAlerts, type SystemAlert } from "./PhoneAlerts";
import type { LayoutSave, PanelTab, PanelView, Slot } from "./view";

const INITIAL: ConnectionState = { state: "connecting", endpoint: "", subject: null, pairing: false };
const OVERVIEW = "aleph:overview";
const CHAT = "aleph:chat";
const NATIVE_DESKTOP = platform.os === "macos" || platform.os === "windows" || platform.os === "linux";
const DASHBOARD_SECTIONS = new Set<DashboardSection>(["overview", "runtimes", "jobs", "usage", "logs", "subagents", "heartbeat", "trace", "tasks", "extensions"]);

type PhoneOverlay = "more" | "alerts";
type WebRoute = PanelRoute | { overlay: PhoneOverlay } | { settings: SettingsSection };

function readWebRoute(route: unknown): WebRoute | null {
  const settings = (route as { settings?: unknown } | null)?.settings;
  if (isSettingsSection(settings)) return { settings };
  const overlay = (route as { overlay?: unknown } | null)?.overlay;
  if (overlay === "more" || overlay === "alerts") return { overlay };
  const section = (route as { section?: unknown } | null)?.section;
  if (typeof section === "string" && DASHBOARD_SECTIONS.has(section as DashboardSection)) {
    return { section: section as DashboardSection };
  }
  const community = (route as { community?: unknown } | null)?.community;
  if (typeof community === "string" && PanelModel.communityKey(community)) return { community };
  const canvas = (route as { canvas?: unknown } | null)?.canvas;
  if (typeof canvas === "string" && /^[a-zA-Z0-9_-]{1,128}$/.test(canvas)) return { canvas };
  const value = route as { module?: unknown; view?: unknown } | null;
  if ((value?.module === "aleph:agents" || value?.module === "aleph:chat"
    || value?.module === "aleph:projects" || value?.module === "aleph:sessions"
    || value?.module === "aleph:teams" || value?.module === "aleph:terminal") && value.view === undefined) {
    return { module: value.module };
  }
  if (value?.module === "aleph:memory-nebula" && (value.view === undefined || value.view === "table")) {
    return { module: value.module, ...(value.view ? { view: value.view } : {}) };
  }
  return null;
}

const rpc = createPanelRpc((topic, envelope) => host.call(topic, envelope,
  envelope.voice_binding !== undefined && envelope.method === "voice.turn.capture"
    ? { timeout: VOICE_CAPTURE_HOST_TIMEOUT_MS } : undefined));

export function Shell() {
  const connection = signal<ConnectionState>(INITIAL);
  const generation = signal(0);
  let alertModel = new AlertModel();
  const alerts = signal<SystemAlert[]>([]);
  const publishAlerts = () => alerts.set(alertModel.visible() as SystemAlert[]);
  const view = signal<PanelView | null>(null);
  const notice = signal<string | null>(null);
  const settingsSection = signal<SettingsSection | null>(null);
  const gatewayLanguage = signal<string | null>(null);
  let languageRevision = 0;
  const chinese = () => (gatewayLanguage() ?? locale()).toLowerCase().startsWith("zh");
  const settingsOpen = () => settingsSection() !== null;
  const phoneOverlay = signal<PhoneOverlay | null>(null);
  const prefs = signal<Prefs | null>(null);
  const fontScaleSupported = signal(true);
  const prefsSaveFailed = signal(false);
  const paletteOpen = signal(false);
  const readerMode = signal(false);
  const chatSidebarOpen = signal(true);
  // Commands the mounted module registered (already prefixed with its key).
  const moduleCommands = signal<CommandSpec[]>([]);
  // Every module command seen this session, kept after its module unmounts
  // so Settings (which unmounts the module) can still list and rebind it.
  // Only names and default keys are kept, never the callbacks.
  const seenModuleCommands = signal<Map<string, KeyedCommand>>(new Map());
  // Keys the platform refused to bind, by command id.
  const keyFailures = signal<Map<string, string>>(new Map());
  const listeners = new Set<(state: ConnectionState) => void>();
  const eventListeners = new Set<(event: PanelEvent) => void>();
  // Keep only the last confirmed identity, never a cache of previous identities.
  const intents = new Map<string, Intent>();
  let identity: { endpoint: string; subject: string } | null = null;
  const observationPositions = new Map<string, ObservationPosition>();
  const sendUnknown = signal(false);
  const reembed = createReembedJob();
  let pendingSend: ((unknown: boolean) => void) | null = null;
  const clearContinuity = () => {
    reembed.clear();
    gatewayLanguage.set(null);
    intents.clear();
    observationPositions.clear();
    sendUnknown.set(false);
    identity = null;
  };
  // The snapshot and storage key the current view was made from.
  let snapshot: unknown = null;
  let storageKey: string | null = null;
  const layoutSave = signal<LayoutSave>("idle");
  type LayoutDraft = { stored: string; pending: Promise<boolean>; state: "saving" | "failed" };
  const layoutDrafts = new Map<string, LayoutDraft>();
  let applyingLayout = false;

  function saveLayout(key: string, stored: string, feedback = false) {
    if (layoutSave() === "unread" || applyingLayout) return;
    const durable = connection().durable_layout_storage;
    if (feedback || layoutDrafts.has(key)) layoutSave.set("saving");
    const previous = layoutDrafts.get(key)?.pending ?? Promise.resolve(true);
    const pending = previous.then(async () => {
      if (durable) await host.call("aleph.layout.write", { key, value: stored });
      else await Storage.setItem(key, stored);
    }).then(() => true, () => false);
    const draft: LayoutDraft = { stored, pending, state: "saving" };
    layoutDrafts.set(key, draft);
    void pending.then((saved) => {
      if (layoutDrafts.get(key) !== draft) return;
      if (saved) layoutDrafts.delete(key);
      else draft.state = "failed";
      if (storageKey === key && (!saved || layoutSave() === "saving")) {
        layoutSave.set(saved ? "saved" : "failed");
      }
    });
  }

  function retryLayout() {
    const current = view();
    if (layoutSave() === "unread") {
      void load(generation());
    } else if (storageKey && current && layoutSave() === "failed") {
      saveLayout(storageKey, current.stored, true);
    }
  }
  const webRoute = signal<PanelRoute | null>(null);
  let initialRoute = platform.os === "web" && host.available()
    ? host.call("aleph.initialRoute", null).then(readWebRoute, () => null)
    : null;

  function applyWebRoute(value: unknown): boolean {
    if (platform.os !== "web") return false;
    const cleared = value == null || (value as { section?: unknown }).section === null;
    const route = cleared ? null : readWebRoute(value) ?? { section: "overview" };
    if (!view()) {
      initialRoute = Promise.resolve(route);
      return false;
    }
    if (route && "settings" in route) {
      phoneOverlay.set(null);
      settingsSection.set(route.settings);
      return false;
    }
    settingsSection.set(null);
    if (route && "overlay" in route) {
      phoneOverlay.set(route.overlay);
      return false;
    }
    phoneOverlay.set(null);
    if (!route) {
      webRoute.set(null);
      return false;
    }
    const community = "community" in route ? PanelModel.communityKey(route.community) : undefined;
    if ("community" in route && !view()?.tabs.some((tab) => tab.key === community && tab.renderer === "dom" && tab.status === "enabled")) {
      notice.set("The community module is unavailable.");
      return false;
    }
    const target = "section" in route ? OVERVIEW
      : "community" in route ? community ?? OVERVIEW
      : "canvas" in route ? "aleph:chat"
      : route.module === "aleph:sessions" && horizontalSizeClass() !== "compact" ? "aleph:chat"
      : route.module;
    const navigated = access.navigate(target, "section" in route ? route : undefined);
    if (navigated) webRoute.set(route);
    return navigated;
  }

  let snapshotRequest = 0;
  const load = async (loading: number) => {
    const request = ++snapshotRequest;
    const current = () => loading === generation() && request === snapshotRequest;
    let next: unknown = null;
    let failure: string | null = null;
    try {
      next = await rpc("panel.capabilities.snapshot", {});
    } catch (error) {
      failure = `Capabilities unavailable: ${(error as Error).message}`;
    }
    if (!current()) return;
    const state = connection();
    const key = PanelModel.layoutKey(state.endpoint, state.subject);
    const readStorage = storageKey !== key || !view() || layoutSave() === "unread";
    let disk: string | null = null;
    let storageReadFailed = false;
    const pendingDraft = readStorage ? layoutDrafts.get(key) : undefined;
    if (readStorage && !pendingDraft) {
      try {
        const value = state.durable_layout_storage
          ? await host.call("aleph.layout.read", { key })
          : await Storage.getItem(key);
        if (value != null && typeof value !== "string") throw new Error("Invalid stored layout");
        disk = value ?? null;
      } catch {
        storageReadFailed = true;
      }
    }
    if (!current()) return;
    const route = identity && initialRoute ? await initialRoute : null;
    if (!current()) return;
    if (identity) initialRoute = null;
    // A layout edit may have happened during the snapshot or route read.
    const draft = layoutDrafts.get(key);
    const stored = draft?.stored ?? pendingDraft?.stored ?? (!readStorage && storageKey === key ? view()?.stored : null) ?? disk;
    const made = PanelModel.view(next, stored) as PanelView;
    snapshot = next;
    storageKey = key;
    if (readStorage) layoutSave.set(draft?.state ?? (storageReadFailed ? "unread" : "idle"));
    applyingLayout = true;
    try {
      batch(() => {
        view.set(made);
        notice.set(failure ?? (made.projectionError ? `Capabilities rejected: ${made.projectionError}` : null));
        const navigated = route !== null && next !== null && !made.projectionError && applyWebRoute(route);
        if (!navigated && NATIVE_DESKTOP && stored == null && made.slots.some((slot) => slot.key === CHAT && slot.state === "live")) {
          access.navigate(CHAT);
        }
      });
    } finally {
      applyingLayout = false;
    }
    const projected = view();
    if (projected && projected.stored !== stored) saveLayout(key, projected.stored);
  };

  function loadLanguage() {
    const revision = ++languageRevision;
    void rpc("general_config.get", {}).then((result) => {
      if (languageRevision !== revision) return;
      const language = (result as { language?: unknown } | null)?.language;
      gatewayLanguage.set(typeof language === "string" ? language : null);
    }, () => {});
  }

  const applyConnection = (state: unknown) => {
    const next = readConnection(state) ?? { ...INITIAL, state: "unavailable" } as const;
    const changed = connectionChanged(connection(), next);
    batch(() => {
      if (changed) {
        pendingSend?.(true);
        if (identity) reembed.interrupt();
        if (!identity || (next.endpoint && next.endpoint !== identity.endpoint)) clearContinuity();
        if (next.state === "connected") {
          if (next.subject !== identity?.subject || next.endpoint !== identity?.endpoint) clearContinuity();
          identity = next.subject && next.endpoint ? { endpoint: next.endpoint, subject: next.subject } : null;
        }
        generation.update((value) => value + 1);
        languageRevision += 1;
        gatewayLanguage.set(null);
        layoutSave.set("idle");
        alertModel = new AlertModel();
        alerts.set([]);
        phoneOverlay.set(null);
        snapshot = null;
        storageKey = null;
        webRoute.set(null);
        view.set(null);
        notice.set(null);
        settingsSection.set(null);
      }
      connection.set(next);
    });
    for (const listener of [...listeners]) listener(next);
    if (changed && next.state === "connected") {
      void load(generation());
      loadLanguage();
    }
  };

  const edit = (change: (stored: string) => string | null | undefined) => {
    const current = view();
    if (!current || !storageKey || layoutSave() === "unread") return;
    const stored = change(current.stored);
    if (!stored) return;
    if (stored === current.stored) return;
    const next = PanelModel.view(snapshot, stored) as PanelView;
    view.set(next);
    saveLayout(storageKey, next.stored, true);
  };

  function navigateWeb(route: WebRoute | { section: null }, replace = false) {
    const generationAtNavigation = generation();
    void host.call("aleph.navigate", replace ? { ...route, replace: true } : route).then((response) => {
      if (generationAtNavigation !== generation()) return;
      const error = (response as { error?: { message?: string } } | null)?.error;
      if (error) notice.set(error.message ?? "Web navigation failed");
      else applyWebRoute(route);
    }, (error) => {
      if (generationAtNavigation === generation()) notice.set(`Web navigation failed: ${(error as Error).message}`);
    });
  }

  const access: ShellAccess = {
    rpc,
    generation: () => generation(),
    connection: () => connection(),
    navigate(key, intent) {
      const current = view();
      if (!current || !storageKey || connection().state !== "connected") return false;
      const stored = PanelModel.select(current.stored, key);
      if (!stored) return false;
      const next = PanelModel.view(snapshot, stored) as PanelView;
      if (next.layout.active !== key) return false;
      if (intent && !next.slots.some((slot) => slot.key === key && slot.state === "live")) return false;
      const route = webRoute();
      const openedFromHistory = route && "module" in route && route.module === "aleph:sessions"
        && current.layout.active === "aleph:sessions" && key === "aleph:chat"
        && (typeof intent?.session_key === "string" || typeof intent?.team_id === "string");
      if (intent) intents.set(key, intent);
      view.set(next);
      if (next.stored !== current.stored) saveLayout(storageKey, next.stored);
      if (openedFromHistory) navigateWeb({ module: "aleph:chat" });
      return true;
    },
    navigateSection(section) {
      if (platform.os !== "web" || !host.available()) {
        if (settingsOpen() || view()?.layout.active !== OVERVIEW) {
          access.navigate(OVERVIEW, { section: section ?? "overview" });
        }
        return;
      }
      navigateWeb({ section });
    },
    intent(key) {
      if (connection().state !== "connected") return null;
      const intent = intents.get(key) ?? null;
      // Landing intents are consumed once. Chat retains its session target.
      if (key === OVERVIEW || key === "aleph:sessions" || key === "aleph:projects") intents.delete(key);
      return intent;
    },
    rememberChat(sessionKey) {
      if (connection().state !== "connected") return false;
      if (sessionKey === null) intents.delete("aleph:chat");
      else if (intents.get("aleph:chat")?.session_key !== sessionKey) {
        intents.set("aleph:chat", { session_key: sessionKey });
      }
      if (observationPositions.get("aleph:chat")?.target !== sessionKey) observationPositions.delete("aleph:chat");
      return true;
    },
    observationPosition(module) {
      return identity ? observationPositions.get(module) ?? null : null;
    },
    rememberObservation(module, position) {
      if (!identity || connection().state !== "connected") return;
      if (position) observationPositions.set(module, position);
      else observationPositions.delete(module);
    },
    beginChatSend() {
      if (connection().state !== "connected" || pendingSend) return null;
      const finish = (unknown: boolean) => {
        if (pendingSend !== finish) return;
        pendingSend = null;
        if (unknown) sendUnknown.set(true);
      };
      pendingSend = finish;
      return finish;
    },
    chatSendUnknown: () => sendUnknown(),
    dismissChatSendUnknown: () => sendUnknown.set(false),
    onConnection(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    onEvent(listener) {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    registerCommand(spec) {
      moduleCommands.update((list) => [...list.filter((command) => command.id !== spec.id), spec]);
      seenModuleCommands.update((seen) =>
        new Map(seen).set(spec.id, { id: spec.id, label: spec.label, defaultKey: spec.defaultKey }),
      );
      return () => moduleCommands.update((list) => list.filter((command) => command !== spec));
    },
  };

  const applyEvent = (event: PanelEvent) => {
    if (identity && connection().state === "connected") {
      if (event?.topic === "connection.stale" || event?.topic === "connection.warning") reembed.interrupt();
      else if (event?.topic?.startsWith("memory.reembed.")) reembed.receive(event);
    }
    if (event?.topic?.startsWith("alerts.") && connection().state === "connected" &&
        alertModel.receive(event.topic, event.data ?? null)) publishAlerts();
    if (event?.topic === "capabilities.changed" && connection().state === "connected") {
      void load(generation());
    }
    for (const listener of [...eventListeners]) listener(event);
  };

  const showPrefs = async (next: Prefs) => {
    prefs.set(next);
    const applied = await applyPrefs(next);
    fontScaleSupported.set(applied.fontScale === "applied");
  };

  // An edit shows at once and is then stored; the next edit starts from it,
  // not from what storage holds yet.
  const keepPrefs = (stored: string) => {
    void showPrefs(readPrefs(stored));
    void persistPrefs(stored).then((saved) => prefsSaveFailed.set(!saved));
  };

  const changeAppearance = (axis: string, value: string) => {
    const current = prefs();
    if (!current) return;
    const stored = PanelModel.setAppearance(current.stored, axis, value);
    if (stored) keepPrefs(stored);
  };

  const themePicker = {
    mode: () => prefs()?.appearance.mode ?? "system" as const,
    material: () => prefs()?.appearance.material,
    chinese,
    select: (mode: Prefs["appearance"]["mode"]) => changeAppearance("mode", mode),
  };

  const changeDiffViewMode = (mode: Prefs["diffViewMode"]) => {
    const current = prefs();
    if (!current) return;
    const stored = PanelModel.setDiffViewMode(current.stored, mode);
    if (stored) keepPrefs(stored);
  };

  const changeWorkspaceWidth = (width: number | null) => {
    const current = prefs();
    if (!current || current.workspaceWidth === width) return;
    keepPrefs(PanelModel.setWorkspaceWidth(current.stored, width));
  };

  // A stored form that needed repair is written back, but the Panel shows
  // either way: storage that refuses the write must not leave it blank.
  void loadStored().then((stored) => {
    const loaded = readPrefs(stored);
    void showPrefs(loaded);
    if (stored !== null && loaded.stored !== stored) keepPrefs(loaded.stored);
  });

  const openModule = (key: string) => {
    const replaceRoute = settingsOpen() || phoneOverlay() !== null;
    settingsSection.set(null);
    if (platform.os === "web" && host.available()) {
      // Clear a consumed deep link before remounting a module. The URL update
      // is asynchronous and must not briefly reopen the previous module.
      if (key === OVERVIEW) {
        webRoute.set({ section: "overview" });
        access.navigate(OVERVIEW, { section: "overview" });
      } else {
        webRoute.set(null);
        access.navigate(key);
      }
      navigateWeb({ section: null }, replaceRoute);
    } else access.navigate(key);
    phoneOverlay.set(null);
  };

  function setSettingsOpen(open: boolean) {
    if (open === settingsOpen()) return;
    const replace = phoneOverlay() !== null || !open;
    phoneOverlay.set(null);
    const section = "all";
    settingsSection.set(open ? section : null);
    if (platform.os === "web" && host.available() && view()) {
      navigateWeb(open ? { settings: section } : { section: null }, replace);
    }
  }

  function selectSettingsSection(section: SettingsSection) {
    settingsSection.set(section);
    if (platform.os === "web" && host.available()) navigateWeb({ settings: section });
  }

  function toggleSettings() {
    setSettingsOpen(!settingsOpen());
  }

  function showPhoneOverlay(overlay: PhoneOverlay | null, replace = overlay === null) {
    if (phoneOverlay() === overlay) return;
    phoneOverlay.set(overlay);
    if (platform.os === "web" && host.available()) {
      navigateWeb(overlay ? { overlay } : { section: null }, replace);
    }
  }

  const changeBinding = (id: string, binding: Binding | null) => {
    const current = prefs();
    if (!current) return;
    const stored = PanelModel.setBinding(current.stored, id, binding);
    if (stored) keepPrefs(stored);
  };

  const commands = computed<Command[]>(() => [
    ...shellCommands(
      {
        palette: () => paletteOpen.update((open) => !open),
        settings: toggleSettings,
        toggleScheme: () => void changeAppearance("mode", colorScheme() === "dark" ? "light" : "dark"),
        reconnect: () => {
          if (host.available()) void host.call("aleph.connect", null);
        },
        openSlot: (index) => {
          const live = (view()?.slots ?? []).filter((slot) => slot.state === "live");
          const slot = live[index];
          if (slot) openModule(slot.key);
        },
      },
      platform.os === "web",
    ),
    ...menuCommands(view(), openModule),
    ...moduleCommands().map((command) => ({ ...command, group: "module" as const })),
  ]);
  // Keys resolve over the live commands and the module commands seen
  // earlier, once, so Settings and the bound keys agree on every conflict.
  const keyedCommands = computed<KeyedCommand[]>(() => {
    const live = commands();
    const liveIds = new Set(live.map((command) => command.id));
    const away = [...seenModuleCommands().values()].filter((command) => !liveIds.has(command.id));
    return [...live, ...away];
  });
  const keys = computed(() => {
    const current = prefs();
    return current ? resolveKeys(keyedCommands(), current.stored) : [];
  });
  const labelOf = (id: string) => keyedCommands().find((command) => command.id === id)?.label ?? id;
  const keyOf = (id: string) => {
    const entry = keys().find((candidate) => candidate.id === id);
    return entry?.key && !entry.problem && !keyFailures().has(id) ? entry.key : null;
  };
  // Rebind whenever the commands or the user's keys change.
  effect(() => {
    const bound = bindCommands(commands(), keys());
    keyFailures.set(bound.failures);
    return () => bound.unbind();
  });

  const applyInitialConnection = (state: unknown) => {
    // A real transition may arrive before the initial query returns.
    if (generation() === 0) applyConnection(state);
  };
  if (host.available()) {
    cleanup(host.on<unknown>("aleph.route.changed", applyWebRoute));
  cleanup(host.on<unknown>("aleph.connection", applyConnection));
    cleanup(host.on<PanelEvent>("aleph.event", applyEvent));
    void host.call("aleph.connection", null).then(
      applyInitialConnection,
      () => applyInitialConnection({ ...INITIAL, state: "unavailable" }),
    );
  } else {
    connection.set({ ...INITIAL, state: "unavailable" });
  }

  const tabOf = (key: string): PanelTab | undefined => view()?.tabs.find((tab) => tab.key === key);
  // The active slot, keyed by tab and generation: a switch or a new socket
  // unmounts the old module (its SDK disposes) before the next one mounts.
  const mounted = computed(() => {
    const current = view();
    const active = current?.layout.active;
    const slot = active ? current?.slots.find((candidate) => candidate.key === active) : undefined;
    if (!current || !slot) return [];
    const declaration = slot.renderer === "dom" ? `#${current.projectGeneration}#${current.revision}` : "";
    const epoch = generation();
    return [{ slot, generation: epoch, key: `${slot.key}#${slot.renderer}#${epoch}${declaration}` }];
  });

  effect(() => {
    const selected = mounted()[0];
    if (selected?.slot.renderer !== "dom") return;

    // Match the published module's lifetime. An outstanding read cannot
    // update the next tab or connection after this owner is disposed.
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      try {
        const next = await rpc("panel.capabilities.snapshot", {});
        if (disposed || selected.generation !== generation()) return;
        const current = view();
        if (!current || current.layout.active !== selected.slot.key) return;
        const made = PanelModel.view(next, current.stored) as PanelView;
        if (made.revision !== current.revision || made.projectGeneration !== current.projectGeneration || made.projectionError) {
          snapshot = next;
          view.set(made);
          if (made.projectionError) notice.set(`Capabilities rejected: ${made.projectionError}`);
        }
      } catch (error) {
        if (disposed || selected.generation !== generation()) return;
        const current = view();
        if (!current || current.layout.active !== selected.slot.key) return;
        snapshot = null;
        view.set(PanelModel.view(null, current.stored) as PanelView);
        notice.set(`Capabilities unavailable: ${(error as Error).message}`);
      }
      if (!disposed) timer = setTimeout(() => void refresh(), 2_000);
    };
    timer = setTimeout(() => void refresh(), 2_000);
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  });

  const phoneApprovals = signal<{
    generation: number;
    approvals: ReturnType<typeof createExecutionApprovals>;
    sdk: PanelSdk;
  } | null>(null);
  const phoneApprovalCount = () => phoneApprovals()?.approvals.entries().length ?? 0;
  const phoneApprovalsEnabled = computed(() =>
    (horizontalSizeClass() === "compact" || phoneOverlay() !== null) &&
    view()?.slots.some((slot) => slot.state === "live") === true && connection().state === "connected");
  effect(() => {
    if (!phoneApprovalsEnabled()) {
      phoneApprovals.set(null);
      return;
    }
    const activeGeneration = generation();
    const sdk = createSdk("shell:alerts", activeGeneration, access);
    phoneApprovals.set({ generation: activeGeneration, approvals: createExecutionApprovals(sdk), sdk });
    return () => sdk.dispose();
  });

  // The Panel's shortcuts only hear keys while the keyboard focus is in the
  // Panel. On Desktop it is embedded in the shell's window, whose own root
  // has the focus at launch, so the Panel takes it once it is laid out in
  // that window (its first render comes earlier, when a `focus()` does
  // nothing). A focused field that goes away hands it back to the Panel's
  // root.
  let root: ViewRef | undefined;
  let focusTaken = false;
  const takeFocus = (bounds: { size: { width: number; height: number } }) => {
    if (focusTaken || !root || bounds.size.width === 0 || bounds.size.height === 0) return;
    focusTaken = true;
    root.focus();
  };

  // Nothing until preferences are read, so the first frame has the user's
  // colours and density.
  const sidebarWidth = signal(0);
  const desktopWorkbench = () => NATIVE_DESKTOP && horizontalSizeClass() !== "compact" && connection().state === "connected";
  const chatSelected = () => !settingsOpen() && view()?.layout.active === CHAT;
  const showWorkbenchSidebar = () => desktopWorkbench() && !readerMode() && (!chatSelected() || chatSidebarOpen());
  const chatSidebarContent = signal<ChatSidebarContent | null>(null);
  const desktopChatControls = {
    chinese,
    showSidebar: chatSidebarOpen,
    toggleSidebar: () => chatSidebarOpen.update((open) => !open),
    openAlerts: () => showPhoneOverlay("alerts"),
    voiceAvailable: () => view()?.tabs.some((tab) => tab.key === "aleph:voice" && tab.status === "enabled" && tab.renderer === "tsx") ?? false,
    setSidebarContent: (content: ChatSidebarContent | null) => chatSidebarContent.set(content),
  };
  const currentSidebarLabel = () => {
    if (settingsOpen()) return chinese() ? "设置" : "Settings";
    const active = view()?.layout.active;
    const tab = active && tabOf(active);
    return tab && active !== CHAT ? tabLabel(tab.key, tab.label, chinese()) : undefined;
  };
  if (platform.os !== "web" && host.available()) {
    effect(() => {
      const width = prefs() && !readerMode() && (!desktopWorkbench() || showWorkbenchSidebar()) ? sidebarWidth() : 0;
      const dark = colorScheme() === "dark";
      const colors = windowTopColors(prefs()?.theme, dark);
      void host.call("aleph.windowTop", { sidebarWidth: width, dark, colors }).catch(() => {});
    });
  }
  return (
    <If when={prefs()} else={<View class="flex-1 bg-background" />}>
      {(current) => (
        <View
          ref={(node) => (root = node)}
          focusable
          onLayout={({ bounds }) => takeFocus(bounds)}
          class="flex-1 flex-row bg-background"
        >
          <If when={showWorkbenchSidebar()}>
            <ChatSidebar view={view} chinese={chinese} navigate={(key) => { chatSidebarOpen.set(true); openModule(key); }}
              chat={() => chatSelected() ? chatSidebarContent() : null} currentLabel={currentSidebarLabel}
              openHub={() => access.navigateSection("extensions")} openSettings={() => setSettingsOpen(true)}
              toggleSettings={toggleSettings} settingsOpen={settingsOpen} theme={themePicker}
              openAlerts={() => showPhoneOverlay("alerts")} pendingApprovals={phoneApprovalCount} alertCount={() => alerts().length}
              onWidth={(width) => sidebarWidth.set(width)}>
              <If when={settingsOpen()} else={
                <SidebarModules view={view} settingsOpen={settingsOpen} compact={() => false}
                  density={() => current().density} chinese={chinese} onOpen={openModule} />
              }>
                <SettingsSidebar section={() => settingsSection() ?? "all"} chinese={chinese} select={selectSettingsSection} />
              </If>
            </ChatSidebar>
          </If>
          <If when={!readerMode() && !desktopWorkbench()}>
            <Sidebar
              view={view}
              connection={connection}
              settingsOpen={settingsOpen}
              compact={() => horizontalSizeClass() === "compact"}
              density={() => current().density}
              chinese={chinese}
              onOpen={openModule}
              onSettings={toggleSettings}
              theme={themePicker}
              onMore={() => showPhoneOverlay("more")}
              pendingApprovals={phoneApprovalCount}
              onWidth={(width) => sidebarWidth.set(width)}
            />
          </If>
          <View class={PANEL_CONTENT}>
            <If when={!readerMode() && notice()}>
              <Text class="px-3 py-2 text-destructive">{notice()}</Text>
            </If>
            <If
              when={settingsOpen()}
              else={
                <If when={connection().state === "connected"} else={<Offline connection={connection} />}>
                  <View class="flex-1">
                    <Each of={mounted()} key={(item) => item.key}>
                      {(item) => {
                        const sdk = createSdk(item().slot.key, item().generation, access);
                        cleanup(() => sdk.dispose());
                        return <ModuleSlot slot={item().slot} tab={tabOf(item().slot.key)} tabs={view()?.tabs ?? []} sdk={sdk}
                          revision={view()?.revision ?? 0} projectGeneration={view()?.projectGeneration ?? 0}
                          chinese={chinese} appearance={() => prefs()?.appearance} diffViewMode={() => prefs()?.diffViewMode ?? "auto"}
                          workspaceWidth={() => prefs()?.workspaceWidth ?? null} changeWorkspaceWidth={changeWorkspaceWidth}
                          fontFactor={() => prefs()?.fontFactor ?? 1} route={webRoute} setReaderMode={(active) => readerMode.set(active)}
                          desktopChat={NATIVE_DESKTOP ? desktopChatControls : undefined} />;
                      }}
                    </Each>
                  </View>
                </If>
              }
            >
              <Each of={[{ section: settingsSection() ?? "all", generation: generation(), connected: connection().state === "connected" }]}
                key={(item) => `${item.section}:${item.generation}:${item.connected}`}>
                {(item) => <Settings
                section={() => item().section}
                chinese={chinese}
                sidebarVisible={showWorkbenchSidebar}
                openSection={selectSettingsSection}
                prefs={current}
                fontScaleSupported={fontScaleSupported}
                saveFailed={prefsSaveFailed}
                onAppearance={changeAppearance}
                onResetAppearance={() => {
                  const current = prefs();
                  if (current) keepPrefs(PanelModel.resetAppearance(current.stored));
                }}
                onDiffViewMode={changeDiffViewMode}
                view={view}
                onMove={(key, forward) => edit((stored) => PanelModel.moveTab(stored, key, forward))}
                onHidden={(key, hidden) => edit((stored) => PanelModel.setHidden(stored, key, hidden))}
                shortcuts={() =>
                  keys().map((resolved) => ({
                    id: resolved.id,
                    label: labelOf(resolved.id),
                    resolved,
                    failure: keyFailures().get(resolved.id) ?? null,
                  }))
                }
                labelOf={labelOf}
                onBinding={changeBinding}
                gatewaySdk={() => connection().state === "connected" ? createSdk("shell:settings", generation(), access) : null}
                reembed={reembed}
                layoutSave={layoutSave}
                onRetryLayout={retryLayout}
                onGatewayLanguage={(language) => {
                  languageRevision += 1;
                  gatewayLanguage.set(language);
                }}
                onArchiveChatOpened={() => {
                  settingsSection.set(null);
                  if (platform.os === "web" && host.available()) navigateWeb({ module: CHAT }, true);
                }}
                openRuntimes={() => {
                  access.navigateSection("runtimes");
                  settingsSection.set(null);
                }}
              />}
              </Each>
            </If>
          </View>
          <If when={phoneOverlay() === "more" && !readerMode()}>
            <MoreDrawer view={view} chinese={chinese} navigate={openModule} openAlerts={() => showPhoneOverlay("alerts")}
              pendingApprovals={phoneApprovalCount} alertCount={() => alerts().length} close={() => showPhoneOverlay(null)} />
          </If>
          <If when={phoneOverlay() === "alerts" && !readerMode() ? phoneApprovals() : null}>
            {(state) => (
              <Each of={[state()]} key={(item) => item.generation}>
                {(item) => <PhoneAlerts approvals={item().approvals} sdk={item().sdk} alerts={alerts}
                  dismiss={(key) => { alertModel.dismiss(key); publishAlerts(); }}
                  dismissAll={() => { alertModel.dismissAll(); publishAlerts(); }}
                  back={desktopWorkbench() ? undefined : () => showPhoneOverlay("more", true)}
                  close={() => showPhoneOverlay(null)} />}
              </Each>
            )}
          </If>
          <If when={paletteOpen()}>
            <CommandPalette commands={commands} keyOf={keyOf} onClose={() => paletteOpen.set(false)} />
          </If>
        </View>
      )}
    </If>
  );
}

// Only live slots mount (`PanelModel` never makes an unavailable tab active);
// a slot's key and renderer are fixed for its row.
function ModuleSlot(props: {
  slot: Slot; tab: PanelTab | undefined; tabs: PanelTab[]; sdk: PanelSdk;
  revision: number; projectGeneration: number;
  chinese: () => boolean;
  appearance: () => Prefs["appearance"] | undefined;
  diffViewMode: () => Prefs["diffViewMode"];
  workspaceWidth: () => number | null;
  changeWorkspaceWidth: (width: number | null) => void;
  fontFactor: () => number;
  route: () => PanelRoute | null;
  setReaderMode: (active: boolean) => void;
  desktopChat?: Parameters<typeof Chat>[0]["desktop"];
}) {
  const { slot, tab, sdk } = props;
  if (slot.renderer === "dom") {
    if (!tab?.integrity) return <Unavailable title={tab?.label ?? slot.key} detail="The module source is unavailable." />;
    if (platform.os === "web") {
      return <CommunityModule tab={tab} sdk={sdk} revision={props.revision} projectGeneration={props.projectGeneration}
        appearance={props.appearance} fontFactor={props.fontFactor} />;
    }
    const path = `/panel/${tab.key.replace(":", "/")}`;
    return <View class="gap-3 p-4">
      <Text class="text-lg font-semibold">{tab.label}</Text>
      <BrowserPanelButton sdk={sdk} path={path} label="Open community module in browser" />
    </View>;
  }
  const workspace = (content: Parameters<typeof PanelWorkspace>[0]["children"]) => tab
    ? <PanelWorkspace title={() => tabLabel(tab.key, tab.label, props.chinese())}>{content}</PanelWorkspace>
    : content;
  switch (slot.key) {
    case OVERVIEW:
      return workspace(<Overview sdk={sdk} route={platform.os === "web" && host.available() ? props.route : undefined} />);
    case "aleph:sessions":
      return workspace(<Sessions sdk={sdk} chinese={props.chinese} />);
    case "aleph:chat":
      return <Chat sdk={sdk} chinese={props.chinese} desktop={props.desktopChat} setReaderMode={props.setReaderMode} diffViewMode={props.diffViewMode}
        workspaceWidth={props.workspaceWidth} changeWorkspaceWidth={props.changeWorkspaceWidth}
        fontFactor={props.fontFactor} canvasRoute={() => {
        const route = props.route();
        return route && "canvas" in route ? route.canvas : null;
      }} showPixelCompanion={() => props.appearance()?.pixelCompanion !== "off"} />;
    case "aleph:agents":
      return workspace(<Agents sdk={sdk} chinese={props.chinese} />);
    case "aleph:teams":
      return workspace(<Teams sdk={sdk} chinese={props.chinese} />);
    case "aleph:projects":
      return workspace(<Projects sdk={sdk} />);
    case "aleph:terminal":
      return workspace(<Terminal sdk={sdk} />);
    case "aleph:voice":
      return <Voice sdk={sdk} />;
    case "aleph:capabilities":
      return workspace(<Capabilities tabs={props.tabs} chinese={props.chinese} />);
    case "aleph:memory-nebula":
      return workspace(<MemoryNebula sdk={sdk} route={props.route} canMutate={() => props.tab?.permissions.includes("graph.mutate_note") === true} />);
    default:
      return <Unavailable title={slot.key} detail="This renderer has no module for this tab." />;
  }
}

function Unavailable(props: { title: string; detail: string }) {
  return (
    <View class="flex-1 items-center justify-center gap-2 p-6">
      <Text class="text-foreground">{props.title} is unavailable</Text>
      <Text class="text-muted-foreground">{props.detail}</Text>
    </View>
  );
}

const OFFLINE_LABELS: Record<ConnectionState["state"], string> = {
  connecting: "Connecting to Aleph…",
  connected: "Connected",
  disconnected: "Disconnected from Aleph",
  unavailable: "Aleph is not reachable from here",
};

function Offline(props: { connection: () => ConnectionState }) {
  const { connection } = props;
  return (
    <If when={!connection().pairing} else={<PairingForm remote={connection().token_authorization === true} />}>
      <View class="flex-1 items-center justify-center gap-3 p-6">
        <Text class="text-foreground">{OFFLINE_LABELS[connection().state]}</Text>
        <If when={connection().state === "disconnected" && host.available()}>
          <Button onPress={() => void (connection().token_authorization ? connectRemote() : host.call("aleph.connect", null))} class="rounded-(--radius) bg-primary px-4 py-2">
            <Text class="text-primary-foreground">Reconnect</Text>
          </Button>
        </If>
      </View>
    </If>
  );
}
