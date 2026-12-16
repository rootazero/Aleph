import { openUrl, platform } from "nsh";
import type { PanelSdk } from "../../shell/sdk";

/** Never derive an origin from the launch URL or put a nonce in an error. */
export async function openPublishedBrowser(sdk: PanelSdk, resourceId: string, current: () => boolean) {
  if (sdk.connection().endpoint === "desktop-ipc") {
    throw new Error("Published resources require a paired Web connection. Desktop IPC is unsupported.");
  }
  // The Web host sets endpoint from location.origin. Native endpoints may be
  // private IPC paths, so only trust an explicitly exported browser origin.
  const browserOrigin = () => platform.os === "web" ? sdk.connection().endpoint : sdk.connection().browser_origin;
  const origin = browserOrigin();
  if (!origin || !/^https:\/\/[a-z0-9.\[\]:-]+$|^http:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/i.test(origin)) {
    throw new Error("Browser resource unavailable.");
  }
  const catalog = await sdk.invokeOnConnection("browser.viewer.resource.list", {}) as { resources: { resource_id: string; expires_at_ms: number }[] };
  if (!current() || !catalog?.resources?.some(r => r.resource_id === resourceId && r.expires_at_ms > Date.now())) {
    throw new Error("Browser resource unavailable.");
  }
  const grant = await sdk.invokeOnConnection("browser.viewer.grant.issue", { resource_id: resourceId, permissions: ["frames"] }) as { grant_id: string; launch_url: string };
  let launched = false;
  try {
    const prefix = `${origin}/viewer/browser#grant_id=${grant.grant_id}&nonce=`;
    if (current() && browserOrigin() === origin && /^[\w-]+$/.test(grant.grant_id) &&
        grant.launch_url.startsWith(prefix) && /^[\w-]+$/.test(grant.launch_url.slice(prefix.length))) {
      launched = (await openUrl(grant.launch_url)).opened;
    }
  } catch {
    // The host error may include the one-time URL.
  } finally {
    if (!launched && grant?.grant_id) await sdk.revokeViewerGrant(grant.grant_id).catch(() => {});
  }
  if (!launched) throw new Error("Could not open browser viewer.");
}
