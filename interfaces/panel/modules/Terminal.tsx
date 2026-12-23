import type { Density } from "../shell/prefs";
import { cleanup, effect, horizontalSizeClass, Scroll, signal, Text, token, View, type InputRef, type KeyEvent } from "nsh";
import { TerminalModel } from "aleph/panel";
import type { SetWorkbenchSidebarContent } from "../shell/Shell";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { navigationRowHeight, PANEL_PAGE_BODY, PanelAction, panelCard, PanelFloat, PanelInput, PanelStatus } from "../ui";
import { newIdempotencyKey } from "./chatIdempotency";

type Tab = { session_id: string; title: string; closed: boolean };
type Color = "Default" | { Indexed: number } | { Rgb: [number, number, number] };
type Run = { text: string; fg?: Color; bg?: Color; attrs?: number };
type Screen = { rows: Run[][]; cols: number; cursor: [number, number] | null; alt_screen: boolean };
type History = { loading: boolean; page: { rows: { index: string; text: string }[]; older_before?: string } | null; error: string | null };
type Appearance = { font_family: string; font_size_px: number };
type TerminalView = {
  tabs: Tab[]; appearance: Appearance | null; selected: string | null; screen: Screen | null;
  connected: boolean; covered: boolean;
  stopped: boolean; mutation_pending: boolean; error: string | null; history: History | null;
};
type Request = { serial: number; method: string; params: Record<string, unknown> };
type Target = { session_id: string; epoch: number; selection_revision: number };

const capturedKeys = [
  "tab", "escape", "arrowup", "arrowdown", "arrowleft", "arrowright", "home", "end", "insert", "delete",
  "pageup", "pagedown", "backspace", "shift+tab", ...Array.from({ length: 12 }, (_, index) => `f${index + 1}`),
  ..."abcdefghijklmnopqrstuvwxyz".split("").map((key) => `ctrl+${key}`),
  "ctrl+[", "ctrl+\\", "ctrl+]", "ctrl+space",
];
const defaultFontSize = 14;
const cellSample = "0000000000000000";
const ansi = ["#000000", "#cc3434", "#17a36b", "#c79c36", "#3977d7", "#a153ad", "#25a4a4", "#d4d4d4",
  "#737373", "#f45858", "#49cf92", "#f7cc65", "#749ffd", "#d488e2", "#60c9cb", "#ffffff"];

function color(value: Color | undefined, fallback: string) {
  if (!value || value === "Default") return fallback;
  if ("Rgb" in value) return `rgb(${value.Rgb.join(",")})`;
  const index = value.Indexed;
  if (index < 16) return ansi[index];
  if (index >= 232) {
    const shade = 8 + (index - 232) * 10;
    return `rgb(${shade},${shade},${shade})`;
  }
  const channel = (n: number) => n === 0 ? 0 : 55 + n * 40;
  return `rgb(${channel(Math.floor((index - 16) / 36))},${channel(Math.floor((index - 16) / 6) % 6)},${channel((index - 16) % 6)})`;
}

function textStyle(run: Run, foregroundDefault: string, backgroundDefault: string) {
  const attrs = run.attrs ?? 0;
  const reverse = (attrs & 8) !== 0;
  const foreground = color(run.fg, foregroundDefault);
  const background = color(run.bg, backgroundDefault);
  return {
    color: reverse ? background : foreground,
    backgroundColor: reverse ? foreground : background,
    fontWeight: (attrs & 1) !== 0 ? "bold" as const : "normal" as const,
    fontStyle: (attrs & 2) !== 0 ? "italic" as const : "normal" as const,
    textDecorationLine: (attrs & 4) !== 0 ? "underline" as const : "none" as const,
  };
}

export function Terminal(props: { density?: () => Density; sdk: PanelSdk; chinese: () => boolean; setSidebarContent?: SetWorkbenchSidebarContent }) {
  const sdk = props.sdk;
  const t = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const foreground = () => token("foreground");
  const background = () => token("background");
  const model = new TerminalModel();
  const state = signal(model.view() as TerminalView);
  const inputError = signal("");
  const resizeError = signal(false);
  const cell = signal<{ width: number; height: number } | null>(null);
  const font = () => {
    const appearance = state().appearance;
    const fontSize = Math.max(6, Math.min(96, appearance?.font_size_px ?? defaultFontSize));
    return { fontFamily: appearance?.font_family.trim() || "monospace", fontSize, lineHeight: Math.ceil(fontSize * 1.3) };
  };
  let inputRef: InputRef | undefined;
  let disposed = false;
  let composingTarget: Target | null | undefined;
  let reportedInput = "";
  let sentInput = "";
  let focusRequested = false;
  let connected = false;
  let connectionId: string | undefined;
  let epoch = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  let viewport: { width: number; height: number } | undefined;
  let lastSize = "";
  let queuedSize = "";
  let resizing = false;
  let resizeFailure: { target: Target; size: string; attempts: number } | undefined;
  let writeQueue: { target: Target; tail: Promise<void> } | undefined;

  function resize() {
    const target = model.inputTarget() as Target | null;
    const sizeOfCell = cell();
    if (!target || !viewport || !sizeOfCell || viewport.width <= 0 || viewport.height <= 0) {
      clearTimeout(resizeTimer);
      queuedSize = "";
      resizeFailure = undefined;
      resizeError.set(false);
      return;
    }
    const cols = Math.max(1, Math.min(65_535, Math.floor(viewport.width / sizeOfCell.width)));
    const rows = Math.max(1, Math.min(65_535, Math.floor(viewport.height / sizeOfCell.height)));
    const size = `${target.epoch}/${target.selection_revision}/${rows}/${cols}`;
    if (resizeFailure && !equalTarget(resizeFailure.target, target)) {
      resizeFailure = undefined;
      resizeError.set(false);
    }
    if (resizing || size === queuedSize || (size === lastSize && queuedSize === "")) return;
    clearTimeout(resizeTimer);
    queuedSize = "";
    if (size === lastSize || (resizeFailure?.attempts ?? 0) >= 2) return;
    queuedSize = size;
    resizeTimer = setTimeout(async () => {
      queuedSize = "";
      if (!sameTarget(target)) return;
      resizing = true;
      try {
        await sdk.invoke("pty.resize", {
          session_id: target.session_id, rows, cols, idempotency_key: newIdempotencyKey(),
        });
        if (sameTarget(target)) {
          lastSize = size;
          resizeFailure = undefined;
          resizeError.set(false);
        }
      } catch {
        if (sameTarget(target)) {
          const attempts = resizeFailure?.size === size ? resizeFailure.attempts + 1 : 1;
          resizeFailure = { target, size, attempts };
          resizeError.set(attempts >= 2);
        }
      } finally {
        resizing = false;
        if (!disposed) resize();
      }
    }, 80);
  }

  function publish() {
    const view = model.view() as TerminalView;
    state.set(view);
    resize();
    if (focusRequested && view.screen && view.covered) {
      focusRequested = false;
      setTimeout(() => { if (!disposed && state().screen && !state().history) inputRef?.focus(); }, 0);
    }
  }

  async function run(request: Request) {
    try {
      const params = request.method === "pty.list" ? request.params : {
        ...request.params, idempotency_key: newIdempotencyKey(),
      };
      const response = await sdk.invoke(request.method, params);
      if (disposed || !sdk.active()) return;
      model.complete(request.serial, response ?? null, null, Date.now());
    } catch (failure) {
      if (disposed || !sdk.active()) return;
      model.complete(request.serial, null, String(failure), Date.now());
    }
    advance();
  }

  function advance() {
    if (disposed || !sdk.active()) return;
    clearTimeout(timer);
    let next = model.next(Date.now()) as (Request | { serial: number; observe: true } | { retry_at: number | null });
    if ("observe" in next) {
      model.complete(next.serial, null, null, Date.now());
      next = model.next(Date.now()) as Request | { retry_at: number | null };
    }
    publish();
    if ("method" in next) void run(next);
    else if ("retry_at" in next && next.retry_at !== null) timer = setTimeout(advance, Math.max(0, next.retry_at - Date.now()));
  }

  function connectionChanged(connection: ReturnType<PanelSdk["connection"]>) {
    const live = connection.state === "connected";
    if (live !== connected || connection.voice_binding !== connectionId) {
      connectionId = connection.voice_binding;
      connected = live;
      epoch += 1;
      writeQueue = undefined;
      focusRequested = false;
      clearInput();
      inputError.set("");
      model.connect(live, epoch);
      advance();
    }
  }

  const receive = ({ topic, data }: { topic: string; data: unknown }) => {
    model.event(topic, data ?? null, Date.now());
    advance();
  };
  const stopPty = sdk.on("pty.", receive);
  const stopWarning = sdk.on("connection.warning", receive);
  const stopConnection = sdk.subscribe(connectionChanged);
  connectionChanged(sdk.connection());
  cleanup(() => {
    disposed = true;
    stopPty();
    stopWarning();
    stopConnection();
    clearTimeout(timer);
    clearTimeout(resizeTimer);
  });

  function gesture(session?: string) {
    const request = model.gesture(session ?? null) as Request | null;
    if (request) {
      if (!session) focusRequested = true;
      void run(request);
    }
    publish();
  }

  function equalTarget(left: Target | null, right: Target) {
    return left?.session_id === right.session_id && left.epoch === right.epoch &&
      left.selection_revision === right.selection_revision;
  }

  function sameTarget(target: Target) {
    return !disposed && sdk.active() && equalTarget(model.inputTarget() as Target | null, target);
  }

  function send(bytes: number[]) {
    const target = model.inputTarget() as Target | null;
    if (!target || !bytes.length) return;
    const chunks = [];
    for (let at = 0; at < bytes.length; at += 8192) chunks.push(String.fromCharCode(...bytes.slice(at, at + 8192)));
    const data = btoa(chunks.join(""));
    if (!writeQueue || !equalTarget(writeQueue.target, target)) {
      writeQueue = { target, tail: Promise.resolve() };
    }
    writeQueue.tail = writeQueue.tail.then(async () => {
      if (!sameTarget(target)) return;
      try {
        await sdk.invoke("pty.input", {
          session_id: target.session_id, data, base64: true, idempotency_key: newIdempotencyKey(),
        });
      } catch {
        if (sameTarget(target)) inputError.set(t("Terminal input could not be sent.", "无法发送终端输入。"));
      }
    });
  }

  function key(event: KeyEvent) {
    if (!event.defaultPrevented || composingTarget !== undefined || event.modifiers.altGraph) return;
    const { control, alt, shift, platform } = event.modifiers;
    const bytes = model.key(event.key, control, alt, shift, platform) as number[] | null;
    if (bytes) send(bytes);
  }

  function clearInput() {
    if (!reportedInput || composingTarget !== undefined) return;
    // Use a native edit so the empty buffer is reported in the same event stream as typing.
    inputRef?.setSelection(0, reportedInput.length);
    inputRef?.insertText("");
  }

  function commitInput() {
    // NSH reports the full editor buffer. Rapid edits can arrive before the next render.
    let shared = 0;
    for (const character of reportedInput) {
      if (!sentInput.startsWith(character, shared)) break;
      shared += character.length;
    }
    const typed = reportedInput.slice(shared);
    sentInput = reportedInput;
    if (typed) send(Array.from(new TextEncoder().encode(typed)));
  }

  async function history(older = false) {
    const read = model.openHistory(older) as { revision: number; params: Record<string, unknown> } | null;
    if (!read) return;
    publish();
    try {
      const response = await sdk.invoke("pty.history", read.params);
      if (disposed || !sdk.active()) return;
      model.completeHistory(read.revision, response ?? null, null, null);
    } catch (failure) {
      if (disposed || !sdk.active()) return;
      model.completeHistory(read.revision, null, String(failure), failure instanceof RpcError ? failure.code : null);
    }
    publish();
  }

  const sessionRows = (sidebar: boolean) => (
    <View class={sidebar ? "" : "flex-row items-center gap-2"}>
      <Each of={state().tabs} key={(tab) => tab.session_id}>{(tab) => (
        <View class={`${sidebar ? "min-w-0" : "shrink-0"} flex-row items-center gap-1`}
          style={sidebar ? { minHeight: navigationRowHeight(props.density?.()) } : undefined}>
          <PanelAction selected={state().selected === tab().session_id}
            accessibilityState={{ selected: state().selected === tab().session_id }}
            onPress={() => {
              focusRequested = true;
              model.select(tab().session_id);
              clearInput();
              inputError.set("");
              advance();
            }}
            class={sidebar ? "min-w-0 flex-1 justify-start selected:bg-accent" : "selected:bg-accent"}>
            <Text class="truncate text-sm text-foreground" style={sidebar ? undefined : { maxWidth: 240 }}>{tab().title}</Text>
          </PanelAction>
          <PanelAction tone="quiet" class="shrink-0" label={t("Close", "关闭")} disabled={state().mutation_pending || !state().covered || tab().closed}
            accessibilityLabel={t(`Close ${tab().title}`, `关闭 ${tab().title}`)} onPress={() => gesture(tab().session_id)} />
        </View>
      )}</Each>
    </View>
  );
  const controls = (sidebar: boolean) => (
    <View class="shrink-0 gap-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction label={t("New terminal", "新建终端")} disabled={!state().covered || state().mutation_pending} onPress={() => gesture()} />
        <PanelAction label={t("History", "历史记录")} disabled={!state().screen || state().screen?.alt_screen} onPress={() => void history()} />
      </View>
      <If when={state().tabs.length > 0}>
        {sidebar ? sessionRows(true) : (
          <Scroll horizontal style={{ flexGrow: 0 }} accessibilityLabel={t("Terminal sessions", "终端会话")}>
            {sessionRows(false)}
          </Scroll>
        )}
      </If>
    </View>
  );
  const useSidebar = () => !!props.setSidebarContent && horizontalSizeClass() !== "compact";
  effect(() => props.setSidebarContent?.(useSidebar() ? () => controls(true) : null));

  return (
    <View class={PANEL_PAGE_BODY}>
      <If when={!useSidebar()}>{controls(false)}</If>
      <If when={resizeError()}>
        <PanelStatus error message={t("Terminal size could not be changed.", "无法调整终端大小。")} />
        <PanelAction class="self-start" label={t("Retry resize", "重试调整大小")}
          onPress={() => { resizeFailure = undefined; resizeError.set(false); resize(); }} />
      </If>
      <If when={state().error || inputError()}>
        <Text class="text-destructive" accessibilityLiveRegion="assertive">{state().error || inputError()}</Text>
      </If>
      <If when={state().stopped}>
        <PanelAction class="self-start" label={t("Retry", "重试")} onPress={() => { lastSize = ""; model.retry(); advance(); }} />
      </If>
      <If when={!state().connected}><PanelStatus message={t("Reconnecting…", "正在重新连接…")} /></If>
      <If when={state().connected && !state().selected && state().covered && !state().error}>
        <PanelStatus message={t("No terminal sessions", "没有终端会话")} />
      </If>
      <View class={state().history ? "hidden" : `relative min-h-0 min-w-0 flex-1 overflow-hidden ${panelCard("inset")}`}
        accessibilityLabel={t("Terminal screen", "终端屏幕")} onPress={() => inputRef?.focus()}
        onLayout={({ bounds }) => { viewport = bounds.size; resize(); }}>
        <Text class="absolute left-0 top-0" accessibilityElementsHidden
          style={{ ...font(), opacity: 0, pointerEvents: "none" }}
          onLayout={({ bounds }) => {
            const { width, height } = bounds.size;
            if (width <= 0 || height <= 0) return;
            cell.set({ width: width / cellSample.length, height });
            resize();
          }}>{cellSample}</Text>
        <If when={state().screen}>{(screen) => (
          <>
            <Each of={screen().rows}>{(row) => (
              <Text style={{ ...font(), color: foreground() }}>
                {row().map((run) => <Text style={textStyle(run, foreground(), background())}>{run.text.replaceAll(" ", "\u00a0")}</Text>)}
              </Text>
            )}</Each>
            <If when={cell()}>{(measured) => (
              <If when={screen().cursor}>{(cursor) => (
                <View class="absolute" style={{ top: cursor()[0] * measured().height, left: cursor()[1] * measured().width,
                  width: measured().width, height: measured().height, backgroundColor: foreground(),
                  opacity: 0.6, pointerEvents: "none" }} />
              )}</If>
            )}</If>
          </>
        )}</If>
      </View>
      <PanelInput ref={(ref) => { inputRef = ref; }} disabled={!state().screen || !state().covered}
        captureKeys={capturedKeys} onKeyDown={key}
        onChange={({ value }) => {
          reportedInput = value;
          if (composingTarget === undefined) commitInput();
        }}
        onCompositionChange={({ composing }) => {
          if (composing) {
            if (composingTarget === undefined) composingTarget = model.inputTarget() as Target | null;
            return;
          }
          const target = composingTarget;
          composingTarget = undefined;
          if (target && sameTarget(target)) commitInput();
          else {
            sentInput = reportedInput;
            clearInput();
          }
        }}
        onSubmit={() => {
          if (composingTarget !== undefined) return;
          send([13]);
          clearInput();
        }}
        pasteBehavior="report" onPaste={({ text }) => { if (text) send(model.paste(text) as number[]); }}
        placeholder={t("Terminal input", "终端输入")} accessibilityLabel={t("Terminal input", "终端输入")} submitBehavior="submit"
        class={state().history ? "hidden" : undefined} style={font()} />
      <If when={state().history}>{(view) => (
        <PanelFloat inset class="min-h-0 flex-1 gap-2 p-2">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-sm font-semibold text-foreground">{t("Terminal history", "终端历史记录")}</Text>
            <PanelAction label={t("Older", "更早记录")} disabled={view().loading || !view().page?.older_before}
              onPress={() => void history(true)} />
            <PanelAction label={t("Close history", "关闭历史记录")}
              onPress={() => { focusRequested = true; model.closeHistory(); publish(); }} />
          </View>
          <If when={view().loading}><PanelStatus message={t("Loading history…", "正在加载历史记录…")} /></If>
          <If when={view().error}>{(message) => <PanelStatus error message={message()} />}</If>
          <Scroll class="flex-1"><Each of={view().page?.rows ?? []} key={(row) => row.index}>
            {(row) => <Text style={font()}>{row().text}</Text>}
          </Each></Scroll>
        </PanelFloat>
      )}</If>
    </View>
  );
}
