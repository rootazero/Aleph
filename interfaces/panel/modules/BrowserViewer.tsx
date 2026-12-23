import type { Translator } from "../i18n";
import { Image, Text, View, cleanup, host, signal } from "nsh";
import { ViewerModel } from "aleph/panel";

const notices = {
  opening: (t: Translator) => t("browser.panel.opening_viewer"),
  live: (t: Translator) => t("browser.panel.waiting_for_a_frame"),
  invalid: (t: Translator) => t("browser.panel.this_viewer_link_is_invalid_or_expired"),
  failed: (t: Translator) => t("browser.panel.could_not_connect_to_the_viewer"),
  closed: (t: Translator) => t("browser.panel.viewer_closed"),
};
type ViewerState = keyof typeof notices;
type Request = { url: string; body: unknown; timeout: number; limit: number };
type Reply = { status: number; body: string };
type Stream = { url: string; hello: string; timeout: number; binaryLimit: number; textLimit: number };
type Result<T> = T | { state: ViewerState };

export function BrowserViewer(props: { t: Translator }) {
  const model = new ViewerModel();
  const state = signal<ViewerState>("opening");
  const image = signal<string | null>(null);
  let disposed = false;

  const stop = () => { void host.call("aleph.viewer.stop", null).catch(() => {}); };
  function update(next: ViewerState) {
    if (disposed) return;
    state.set(next);
    if (next === "live") {
      void host.call("aleph.viewer.authenticated", null).catch(() => update("failed"));
    } else if (next !== "opening") {
      image.set(null);
      stop();
    }
  }
  cleanup(host.on<string>("aleph.viewer.text", (text) => {
    const result = model.text(text) as { state: ViewerState } | null;
    if (result) update(result.state);
  }));
  cleanup(host.on<string>("aleph.viewer.frame", (base64) => {
    if (disposed || state() !== "live") return;
    const frame = model.frame(base64) as { src: string } | null;
    if (frame) image.set(frame.src);
  }));
  cleanup(host.on("aleph.viewer.closed", () => {
    update((model.end() as { state: ViewerState }).state);
  }));
  cleanup(() => {
    disposed = true;
    model.end();
    stop();
  });

  async function open() {
    try {
      const location = await host.call<{ origin: string; fragment: string } | null>("aleph.viewer.begin", null);
      if (disposed) return;
      if (!location) { update("invalid"); return; }
      const consume = model.begin(location.origin, location.fragment) as Result<Request>;
      if ("state" in consume) { update(consume.state); return; }
      const ticket = await host.call<Reply>("aleph.viewer.request", consume, { timeout: consume.timeout + 1000 });
      if (disposed) return;
      const exchange = model.consumed(ticket.status, ticket.body) as Result<Request>;
      if ("state" in exchange) { update(exchange.state); return; }
      const grant = await host.call<Reply>("aleph.viewer.request", exchange, { timeout: exchange.timeout + 1000 });
      if (disposed) return;
      const stream = model.exchanged(grant.status, grant.body) as Result<Stream>;
      if ("state" in stream) { update(stream.state); return; }
      await host.call("aleph.viewer.stream", stream);
    } catch {
      model.end();
      update("failed");
    }
  }
  void open();

  return <View testID="browser-live-viewer" class="flex-1 gap-3 p-4" style={{ backgroundColor: "#17191d" }}>
    <View focusable role="header" accessibilityLevel={1} accessibilityLabel={props.t("browser.panel.browser_viewer")}
      ref={(ref) => { if (ref) requestAnimationFrame(() => { if (!disposed) ref.focus(); }); }}>
      <Text class="text-2xl" style={{ color: "#f2f3f4" }}>{props.t("browser.panel.browser_viewer")}</Text>
    </View>
    <If when={!image()}>
      <Text testID="browser-live-status" accessibilityLiveRegion="polite" style={{ color: "#d1d7df" }}>{notices[state()](props.t)}</Text>
    </If>
    <If when={image()}>
      <Image testID="browser-live-frame" src={image() ?? undefined} accessibilityLabel={props.t("browser.panel.live_browser_frame")}
        style={{ width: "100%", flex: 1, objectFit: "contain" }} />
    </If>
  </View>;
}
