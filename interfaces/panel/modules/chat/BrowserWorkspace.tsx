import { cleanup, Image, signal, Text, View, type Modifiers } from "nsh";
import { PanelAction, PanelInput, PanelStatus } from "../../ui";
import type { PanelSdk } from "../../shell/sdk";
import type { DesignCapture } from "./DesignPreview";
import { viewportPoint } from "./viewportPoint";

export type BrowserWorkspaceTab = { id: string; generation: number; engine: string; url: string; warning?: string | null };
type Tab = BrowserWorkspaceTab;
type Frame = { document_epoch: number; viewport: { width: number; height: number }; jpeg_base64_chunks: string[] };
type Reply =
  | { type: "tabs"; tabs: Tab[] }
  | { type: "tab"; tab: Tab }
  | { type: "frame"; tab: Tab; frame: Frame }
  | { type: "closed" };

const METHOD = "browser.workspace";
const FRAME_INTERVAL = 500;

function modifierBits(modifiers: Modifiers) {
  return (modifiers.alt ? 1 : 0) | (modifiers.control ? 2 : 0) |
    (modifiers.platform ? 4 : 0) | (modifiers.shift ? 8 : 0);
}

export function BrowserWorkspace(props: {
  sdk: PanelSdk;
  beginFeedback?: () => ((capture: DesignCapture) => boolean) | null;
  selectedTab: string | null;
  onSelectTab: (id: string | null) => void;
  initialTabs?: BrowserWorkspaceTab[];
  onBinding?: (available: boolean, tabs?: BrowserWorkspaceTab[]) => void;
}) {
  const browserScope = props.sdk.connectionScope();
  const reportBinding = (available: boolean, nextTabs?: Tab[]) => {
    if (props.sdk.connectionScope() === browserScope) props.onBinding?.(available, nextTabs);
  };
  const tabs = signal<Tab[]>(props.initialTabs ?? []);
  const initialTab = props.initialTabs?.find((tab) => tab.id === props.selectedTab) ?? props.initialTabs?.[0];
  const selected = signal<string | null>(initialTab?.id ?? props.selectedTab ?? null);
  const active = () => tabs().find(tab => tab.id === selected());
  const frame = signal<Frame | null>(null);
  const capturing = signal(false);
  const address = signal(initialTab?.url ?? "");
  const problem = signal("");
  const busy = signal(false);
  const box = signal({ width: 0, height: 0 });
  let disposed = false;
  let pendingInput = 0;
  let inputTail = Promise.resolve();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let selection = 0;

  cleanup(() => {
    disposed = true;
    if (timer !== undefined) clearTimeout(timer);
  });

  const rpc = (params: Record<string, unknown>) => props.sdk.invokeOnConnection(METHOD, params) as Promise<Reply>;
  const command = (tab: Tab, action: string, args: Record<string, unknown> = {}) =>
    rpc({ action: "tab", tab: tab.id, generation: tab.generation, command: { action, ...args } });
  const showError = (error: unknown) => problem.set(error instanceof Error ? error.message : String(error));

  function select(tab?: Tab) {
    selection++;
    selected.set(tab?.id ?? null);
    props.onSelectTab(tab?.id ?? null);
    address.set(tab?.url ?? "");
    frame.set(null);
    problem.set("");
  }

  function publish(reply: Reply) {
    if (reply.type !== "tab" && reply.type !== "frame") return;
    const tab = reply.tab;
    const displayed = active();
    if (tab.id === selected() && displayed && address() === displayed.url) address.set(tab.url);
    tabs.set(tabs().some(item => item.id === tab.id)
      ? tabs().map(item => item.id === tab.id ? tab : item)
      : [...tabs(), tab]);
    if (tab.id === selected() && reply.type === "frame") frame.set(reply.frame);
    problem.set(tab.warning ?? "");
  }

  async function attachFeedback() {
    const tab = active();
    const painted = frame();
    if (!tab || !painted || capturing() || busy()) return;
    if (pendingInput) {
      problem.set("Wait for the page to finish handling input before attaching feedback.");
      return;
    }
    const finish = props.beginFeedback?.();
    if (!finish) {
      problem.set("Cannot attach feedback to the current draft.");
      return;
    }
    const epoch = selection;
    const current = () => !disposed && epoch === selection && props.sdk.connectionScope() === browserScope;
    capturing.set(true);
    try {
      // Frame rechecks the owner, generation and URL and samples the document epoch across capture.
      const reply = await command(tab, "frame");
      if (!current()) return;
      if (!Number.isSafeInteger(painted.document_epoch) || !Number.isSafeInteger(tab.generation) ||
          reply.type !== "frame" || reply.tab.id !== tab.id || reply.tab.generation !== tab.generation ||
          reply.tab.url !== tab.url || reply.frame.document_epoch !== painted.document_epoch ||
          active()?.generation !== tab.generation || active()?.url !== tab.url || frame()?.document_epoch !== painted.document_epoch) {
        problem.set("Page changed. Check the page before attaching feedback.");
        return;
      }
      // Attach only pixels the user actually saw, never a later animation or dialog.
      const { width, height } = painted.viewport;
      const attached = finish({ locator: ":root", page_url: tab.url, bounds: { x: 0, y: 0, width, height },
        screenshot: { status: "image", jpeg_base64: painted.jpeg_base64_chunks.join("") } });
      if (!attached) problem.set("The draft changed or is full. Try again.");
    } catch (error) {
      if (current()) showError(error);
    } finally {
      if (!disposed) capturing.set(false);
    }
  }

  async function reconcile(epoch: number) {
    const reply = await rpc({ action: "list" });
      if (disposed || epoch !== selection || reply.type !== "tabs") {
        if (!disposed && epoch === selection) reportBinding(false);
        return;
      }
      const previous = active();
      tabs.set(reply.tabs);
      reportBinding(true, reply.tabs);
    const current = active();
    if (previous?.id !== current?.id || previous?.generation !== current?.generation || previous?.url !== current?.url) {
      select(current ?? reply.tabs[0]);
    }
  }

  async function refreshFrame() {
    const epoch = selection;
    try {
      const tab = active();
      if (tab && !busy() && !capturing() && pendingInput === 0) {
        const reply = await command(tab, "frame");
        if (!disposed && epoch === selection && !busy()) publish(reply);
      }
    } catch (error) {
      if (!disposed && epoch === selection && !busy()) {
        showError(error);
        await reconcile(epoch).catch(() => {});
      }
    } finally {
      if (!disposed) timer = setTimeout(() => void refreshFrame(), FRAME_INTERVAL);
    }
  }

  async function run(action: () => Promise<void>) {
    if (busy()) return;
    const epoch = ++selection;
    busy.set(true);
    problem.set("");
    try {
      await action();
    } catch (error) {
      if (!disposed) {
        showError(error);
        reportBinding(false);
        await reconcile(epoch).catch(() => {});
      }
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  async function list() {
    const reply = await rpc({ action: "list" });
    if (disposed || reply.type !== "tabs") {
      if (!disposed) reportBinding(false);
      return;
    }
    tabs.set(reply.tabs);
    reportBinding(true, reply.tabs);
    select(reply.tabs.find(tab => tab.id === selected()) ?? reply.tabs[0]);
  }

  function navigate(value: string) {
    const url = value.trim();
    if (!url) return;
    const tab = active();
    void run(async () => {
      const reply = tab ? await command(tab, "navigate", { url }) : await rpc({ action: "open", url });
      if (disposed || reply.type !== "tab") return;
      select(reply.tab);
      publish(reply);
    });
  }

  function tabAction(action: "reload" | "recover_chromium" | "close") {
    const tab = active();
    if (!tab) return;
    void run(async () => {
      const reply = await command(tab, action);
      if (disposed) return;
      if (reply.type === "closed") {
        const remaining = tabs().filter(item => item.id !== tab.id);
        tabs.set(remaining);
        select(remaining[0]);
        reportBinding(remaining.length > 0, remaining);
      } else {
        if (reply.type === "frame" || reply.type === "tab") select(reply.tab);
        publish(reply);
      }
    });
  }

  function sendInput(...events: Record<string, unknown>[]) {
    const tab = active();
    const painted = frame();
    if (!tab || !painted || busy() || capturing() || pendingInput >= 12) return;
    const epoch = selection;
    pendingInput++;
    inputTail = inputTail.then(async () => {
      for (const event of events) {
        if (disposed || epoch !== selection || active()?.generation !== tab.generation) return;
        await command(tab, "input", { document_epoch: painted.document_epoch, event });
      }
    }).catch(error => {
      if (!disposed && epoch === selection) showError(error);
    }).finally(() => { pendingInput--; });
  }

  function pagePoint(position: { x: number; y: number }) {
    const current = frame();
    if (!current) return null;
    const point = viewportPoint(position, box(), current.viewport);
    return point && { x_css_px: point.x, y_css_px: point.y };
  }

  if (props.initialTabs) {
    props.onSelectTab(initialTab?.id ?? null);
    void refreshFrame();
  } else {
    void run(list);
    void refreshFrame();
  }

  return (
    <View class="flex-1 min-w-0 gap-2 p-4" testID="desktop-browser-workspace">
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={busy()} onPress={() => select()} label="New tab" />
        <If when={props.beginFeedback && active()}>
          <PanelAction disabled={!frame() || busy() || capturing()} onPress={() => void attachFeedback()}
            label="Website feedback" accessibilityHint="Attach a screenshot of the current page to this conversation" />
        </If>
        <Each of={tabs()} key={(tab) => tab.id}>{(tab) => (
          <PanelAction disabled={busy()} accessibilityState={{ selected: selected() === tab().id }} onPress={() => select(tab())} label={tab().url || "Blank tab"} />
        )}</Each>
      </View>
      <View class="flex-row items-center gap-2">
        <PanelInput class="flex-1" accessibilityLabel="Browser address" placeholder="https://example.com"
          value={address()} onChange={({ value }) => address.set(value)}
          onSubmit={({ text }) => navigate(text)} submitBehavior="submit" disabled={busy()} />
        <PanelAction onPress={() => navigate(address())} disabled={busy() || !address().trim()} label="Go" />
        <PanelAction onPress={() => tabAction("reload")} disabled={busy() || !active()} label="Reload" />
        <PanelAction onPress={() => tabAction("close")} disabled={busy() || !active()} label="Close tab" />
      </View>
      <View class="flex-row items-center gap-2">
        <If when={active()}>{(tab) => <Text class="text-sm text-muted-foreground">{tab().engine === "chromium" ? "Chromium" : "Obscura"}</Text>}</If>
        <If when={active()?.engine === "obscura"}>
          <PanelAction disabled={busy()} onPress={() => tabAction("recover_chromium")} label="Reopen in Chromium" />
        </If>
        <If when={problem()}><PanelStatus error message={problem()} /></If>
        <If when={busy()}><PanelStatus message="Loading…" /></If>
      </View>
      <View class="flex-1 min-h-0 overflow-hidden bg-muted" focusable captureKeys="all"
        onLayout={({ bounds }) => box.set(bounds.size)}
        onPress={(event) => {
          const point = pagePoint(event.position);
          if (point && event.clickCount > 0) {
            const details = { ...point, button: "left", modifiers: modifierBits(event.modifiers), click_count: Math.min(2, event.clickCount) };
            sendInput({ action: "pointer_down", ...details }, { action: "pointer_up", ...details });
          }
        }}
        onWheel={(event) => {
          const point = pagePoint(event.position);
          const unit = event.deltaMode === "lines" ? 16 : 1;
          if (point) sendInput({ action: "wheel", ...point, modifiers: modifierBits(event.modifiers), delta_x: event.delta.x * unit, delta_y: event.delta.y * unit });
        }}
        onKeyDown={(event) => {
          const modifiers = modifierBits(event.modifiers);
          const text = [...event.key].length === 1 && (modifiers & 7) === 0 ? event.key : undefined;
          sendInput({ action: "key_down", key: event.key, code: event.code, modifiers, text });
        }}
        onKeyUp={(event) => sendInput({ action: "key_up", key: event.key, code: event.code, modifiers: modifierBits(event.modifiers) })}>
        <If when={frame()}>{(painted) =>
          <Image class="flex-1 w-full" style={{ objectFit: "contain" }}
            accessibilityLabel="Browser page" testID="desktop-browser-frame"
            src={`data:image/jpeg;base64,${painted().jpeg_base64_chunks.join("")}`} />
        }</If>
      </View>
    </View>
  );
}
