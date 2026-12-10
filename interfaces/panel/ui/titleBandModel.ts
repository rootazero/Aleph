import { cleanup, effect, host, platform, signal, type ViewRef } from "nsh";
import { touchLayout } from "./Surface";

export type WindowChrome = { top: number; left: number; right: number };

export const TITLE_BAND_HEIGHT = 40;
export const BAND_EDGE_GAP = 8;
export const EDGE_FADE_DISTANCE = 12;
const MAX_CHROME_POINTS = 4096;
const ZERO_CHROME: WindowChrome = { top: 0, left: 0, right: 0 };

function chromePoints(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= MAX_CHROME_POINTS;
}

export function parseWindowChrome(value: unknown): WindowChrome | null {
  if (!value || typeof value !== "object") return null;
  const { top, left, right } = value as Partial<WindowChrome>;
  return chromePoints(top) && chromePoints(left) && chromePoints(right) ? { top, left, right } : null;
}

export function bandLayout(chrome: WindowChrome, width: number, clusters: { left: number; right: number }): {
  left: number; right: number; draggable: boolean; leftOnTop: boolean;
} {
  const left = chrome.left + BAND_EDGE_GAP;
  const right = chrome.right + BAND_EDGE_GAP;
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

export function reportWindowScheme(scheme: () => "light" | "dark"): void {
  if (platform.os === "web" || !host.available()) return;
  effect(() => {
    void host.call("aleph.windowScheme", { scheme: scheme() }).catch(() => {});
  });
}

export function bandInset(): number {
  return touchLayout() ? 0 : TITLE_BAND_HEIGHT;
}

export function bandScrollOffset(offsetY: number, inset: number, web: boolean): number {
  return Math.max(offsetY + (web ? 0 : inset), 0);
}

export type BandWorkspace = {
  open: () => boolean;
  unread: () => number;
  toggle: () => void;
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
