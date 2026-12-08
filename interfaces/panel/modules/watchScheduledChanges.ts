import { cleanup } from "nsh";
import type { PanelSdk } from "../shell/sdk";

export function watchScheduledChanges(sdk: PanelSdk, topic: string, busy: () => boolean, refresh: () => void) {
  let pending = false;
  let connected = sdk.connection().state === "connected";
  function flush() {
    if (!pending || !connected || !sdk.active() || busy()) return;
    pending = false;
    refresh();
  }
  function invalidate() {
    pending = true;
    flush();
  }
  const changes = sdk.on(topic, (event) => {
    if (event.topic === topic) invalidate();
  });
  const gaps = sdk.on("connection.", (event) => {
    if (event.topic === "connection.stale" || event.topic === "connection.warning") invalidate();
  });
  const connection = sdk.subscribe((state) => {
    const reconnecting = !connected && state.state === "connected";
    connected = state.state === "connected";
    if (reconnecting) invalidate();
  });
  cleanup(() => {
    changes();
    gaps();
    connection();
  });
  return flush;
}
