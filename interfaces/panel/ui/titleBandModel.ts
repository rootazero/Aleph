import { cleanup, computed, createAnimatedValue, effect, host, linkedSignal, pixelRatio, platform, reduceMotion, signal, untracked, type ViewRef } from "nsh";
import { SPRINGS } from "./motion";
import { touchLayout } from "./Surface";

export type WindowChrome = { top: number; left: number; right: number };

export const TITLE_BAND_HEIGHT = 40;
export const BAND_EDGE_GAP = 8;
export const EDGE_FADE_DISTANCE = 12;
const MAX_CHROME_POINTS = 4096;
const ZERO_CHROME: WindowChrome = { top: 0, left: 0, right: 0 };

export function desktopRail(width: number, preferred?: number): number {
  if (preferred !== undefined && Number.isFinite(preferred) && preferred > 0 && preferred < width) return preferred;
  return Math.max(246, Math.min(305, Math.round(width * 0.21)));
}

export function foldPosition(chrome: WindowChrome, rail: number, button: number): number {
  const safe = chrome.left + BAND_EDGE_GAP;
  return Math.max(safe, rail - button - BAND_EDGE_GAP);
}

// NSH can animate a transform directly, but layout and hit testing need the same numeric edge.
export function railEdge(width: () => number, shown: () => boolean, { heldWidth, deferClose }: {
  heldWidth?: () => number | null;
  deferClose?: () => boolean;
}) {
  const animate = computed(() => width() > 0 && !touchLayout() && !reduceMotion());
  // Keep the last held position on release, even if two gestures stop at the same width.
  const origin = heldWidth && computed<number | undefined>((previous) => {
    if (!animate()) return undefined;
    const held = heldWidth();
    return held === null ? previous : held / width();
  }, { equals: false });
  const progress = linkedSignal(() => animate() ? origin?.() ?? Number(untracked(shown)) : Number(shown()));
  const value = createAnimatedValue(progress());
  let moving = false;
  let reading = false;
  effect(() => {
    const target = Number(shown());
    const enabled = animate();
    const position = origin?.();
    if (position !== undefined && heldWidth?.() != null) {
      value.set(position);
      moving = position !== target;
      return;
    }
    const jump = !moving;
    moving = enabled;
    if (jump || !enabled) {
      value.set(target);
      return;
    }
    let active = true;
    let frame: number;
    function start() {
      if (!active) return;
      void value.spring(target, SPRINGS.glide).then(finish, finish);
      frame = requestAnimationFrame(sample);
    }
    function cancel() {
      active = false;
      cancelAnimationFrame(frame);
    }
    function finish() {
      if (!active) return;
      cancel();
      progress.set(target);
    }
    async function sample() {
      if (!active) return;
      if (!reading) {
        reading = true;
        try {
          const current = await value.getValue();
          if (active) progress.set(Math.max(0, Math.min(1, current)));
        } catch {
          finish();
        } finally {
          reading = false;
        }
      }
      if (active) frame = requestAnimationFrame(sample);
    }
    // The composer takes focus next frame. Let macOS activate its input method before the spring starts.
    if (!target && deferClose && untracked(deferClose) && untracked(progress) === 1) {
      frame = requestAnimationFrame(() => { if (active) frame = requestAnimationFrame(start); });
    } else start();
    return cancel;
  });
  cleanup(() => { void value.stop(); });
  return computed(() => Math.round(width() * progress() * pixelRatio()) / pixelRatio());
}

function chromePoints(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= MAX_CHROME_POINTS;
}

export function parseWindowChrome(value: unknown): WindowChrome | null {
  if (!value || typeof value !== "object") return null;
  const { top, left, right } = value as Partial<WindowChrome>;
  return chromePoints(top) && chromePoints(left) && chromePoints(right) ? { top, left, right } : null;
}

export function bandLayout(chrome: WindowChrome, width: number, clusters: { left: number; right: number }, workspace = 0): {
  left: number; right: number; draggable: boolean; leftOnTop: boolean;
} {
  const left = chrome.left + BAND_EDGE_GAP;
  const right = Math.max(chrome.right, workspace) + BAND_EDGE_GAP;
  // Keep the sidebar toggle reachable if the host allows the clusters to overlap.
  const leftOnTop = left + clusters.left > width - right - clusters.right;
  return { left, right, draggable: chrome.top > 0, leftOnTop };
}

const chromeState = signal<WindowChrome>(ZERO_CHROME);
export const windowChrome = () => chromeState();

export function watchWindowChrome(): void {
  if (platform.os === "web" || !host.available()) return;
  let active = true;
  let receivedChange = false;
  void host.call("aleph.windowChrome", null).then((value) => {
    const next = parseWindowChrome(value);
    if (active && !receivedChange && next) chromeState.set(next);
  }, () => {});
  const unsubscribe = host.on("aleph.windowChrome.changed", (value) => {
    const next = parseWindowChrome(value);
    if (!next) return;
    receivedChange = true;
    chromeState.set(next);
  });
  cleanup(() => {
    active = false;
    unsubscribe();
    chromeState.set(ZERO_CHROME);
  });
}

const acceptedScheme = signal<"light" | "dark" | null>(null);
export const windowScheme = () => acceptedScheme();

export function reportWindowScheme(scheme: () => "light" | "dark"): void {
  if (platform.os === "web" || !host.available()) return;
  effect(() => {
    const next = scheme();
    let active = true;
    // Keep the opaque fallback until the host accepts this exact scheme.
    void host.call("aleph.windowScheme", { scheme: next }).then(() => {
      if (active) acceptedScheme.set(next);
    }).catch(() => {});
    return () => {
      active = false;
      acceptedScheme.set(null);
    };
  });
}

export function bandInset(): number {
  return touchLayout() ? 0 : TITLE_BAND_HEIGHT;
}

export function compactSidebarInset(): number {
  const { left, top } = windowChrome();
  return left > 0 ? Math.max(0, top - bandInset()) : 0;
}

export function bandScrollOffset(offsetY: number, inset: number, web: boolean): number {
  return Math.max(offsetY + (web ? 0 : inset), 0);
}

const pageTitle = signal<(() => string) | null>(null);
export const bandTitle = () => pageTitle()?.();

export function claimBandTitle(title: () => string): void {
  pageTitle.set(title);
  cleanup(() => {
    if (pageTitle() === title) pageTitle.set(null);
  });
}

export type BandWorkspace = {
  floatingChat?: () => boolean;
  mainHandlesWindowDrag?: () => boolean;
  onMainInsets?: (left: number, right: number) => void;
  onOverlayInsets?: (left: number, right: number) => void;
  edge: () => number;
  open: () => boolean;
  unread: () => number;
  toggle: () => void;
  composing?: () => boolean;
  buttonRef?: (node: ViewRef) => void;
  openLabel?: string;
  closeLabel?: string;
};

const workspaceClaims: { spec: BandWorkspace }[] = [];
const workspaceState = signal<BandWorkspace | null>(null);
export const bandWorkspace = () => workspaceState();

export function claimBandWorkspace(spec: BandWorkspace): void {
  const claim = { spec };
  workspaceClaims.push(claim);
  workspaceState.set(spec);
  cleanup(() => {
    workspaceClaims.splice(workspaceClaims.indexOf(claim), 1);
    workspaceState.set(workspaceClaims.at(-1)?.spec ?? null);
  });
}
