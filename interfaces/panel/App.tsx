// The Aleph Panel: one TSX source for the Desktop shell's embedded surface
// and the Web package served at `/v1/panel/`. The embedding host (Rust on
// Desktop, `web/host.js` on the Web) owns the Gateway connection.
import { host, mount, platform, signal } from "nsh";
import { BrowserViewer } from "./modules/BrowserViewer";
import { Shell } from "./shell/Shell";

function App() {
  const surface = signal<"panel" | "viewer" | null>(platform.os === "web" && host.available() ? null : "panel");
  if (surface() === null) {
    void host.call<"panel" | "viewer">("aleph.appSurface", null).then(
      (value) => surface.set(value === "viewer" ? "viewer" : "panel"),
      () => surface.set("panel"),
    );
  }
  return <>
    <If when={surface() === "viewer"}><BrowserViewer /></If>
    <If when={surface() === "panel"}><Shell /></If>
  </>;
}

mount(App);
