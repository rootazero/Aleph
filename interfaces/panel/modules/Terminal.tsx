import { cleanup, Scroll, signal, Text, View, type InputRef, type KeyEvent } from "nsh";
import { Button, Input } from "nsh/base";
import { TerminalModel } from "aleph/panel";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { PANEL_CONTROL, PANEL_FIELD } from "../shell/panelLook";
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
const screenBackground = "#161616";
const screenForeground = "#e6e6e6";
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

function textStyle(run: Run) {
  const attrs = run.attrs ?? 0;
  const reverse = (attrs & 8) !== 0;
  const foreground = color(run.fg, screenForeground);
  const background = color(run.bg, screenBackground);
  return {
    color: reverse ? background : foreground,
    backgroundColor: reverse ? foreground : background,
    fontWeight: (attrs & 1) !== 0 ? "bold" as const : "normal" as const,
    fontStyle: (attrs & 2) !== 0 ? "italic" as const : "normal" as const,
    textDecorationLine: (attrs & 4) !== 0 ? "underline" as const : "none" as const,
  };
}

export function Terminal({ sdk }: { sdk: PanelSdk }) {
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
        if (sameTarget(target)) inputError.set("Terminal input could not be sent.");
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

  return (
    <View class="min-h-0 min-w-0 flex-1 gap-2 p-3">
      <View class="shrink-0 flex-row items-center gap-2">
        <Button class={PANEL_CONTROL} disabled={!state().covered || state().mutation_pending}
          onPress={() => gesture()}><Text>New terminal</Text></Button>
        <Button class={PANEL_CONTROL} disabled={!state().screen || state().screen?.alt_screen}
          onPress={() => void history()}><Text>History</Text></Button>
      </View>
      <If when={state().tabs.length > 0}>
        <Scroll horizontal style={{ flexGrow: 0 }} accessibilityLabel="Terminal sessions">
          <View class="flex-row items-center gap-2">
            <Each of={state().tabs} key={(tab) => tab.session_id}>{(tab) => (
              <View class="shrink-0 flex-row items-center gap-1">
                <Button accessibilityState={{ selected: state().selected === tab().session_id }}
                  onPress={() => {
                    focusRequested = true;
                    model.select(tab().session_id);
                    clearInput();
                    inputError.set("");
                    advance();
                  }}
                  class={`${PANEL_CONTROL} selected:bg-accent`}>
                  <Text class="truncate" style={{ maxWidth: 240 }}>{tab().title}</Text>
                </Button>
                <Button class={PANEL_CONTROL} disabled={state().mutation_pending || !state().covered || tab().closed}
                  accessibilityLabel={`Close ${tab().title}`} onPress={() => gesture(tab().session_id)}><Text>Close</Text></Button>
              </View>
            )}</Each>
          </View>
        </Scroll>
      </If>
      <If when={resizeError()}>
        <Text class="text-destructive" accessibilityLiveRegion="polite">Terminal size could not be changed.</Text>
        <Button class={PANEL_CONTROL} onPress={() => { resizeFailure = undefined; resizeError.set(false); resize(); }}>
          <Text>Retry resize</Text>
        </Button>
      </If>
      <If when={state().error || inputError()}>
        <Text class="text-destructive" accessibilityLiveRegion="assertive">{state().error || inputError()}</Text>
      </If>
      <If when={state().stopped}><Button class={PANEL_CONTROL}
        onPress={() => { lastSize = ""; model.retry(); advance(); }}><Text>Retry</Text></Button></If>
      <If when={!state().connected}><Text class="text-muted-foreground">Reconnecting…</Text></If>
      <If when={state().connected && !state().selected && state().covered && !state().error}>
        <Text class="text-muted-foreground">No terminal sessions</Text>
      </If>
      <View class={state().history ? "hidden" : "relative min-h-0 min-w-0 flex-1 overflow-hidden"}
        style={{ backgroundColor: screenBackground }}
        accessibilityLabel="Terminal screen" onPress={() => inputRef?.focus()}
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
              <Text style={{ ...font(), color: screenForeground }}>
                {row().map((run) => <Text style={textStyle(run)}>{run.text.replaceAll(" ", "\u00a0")}</Text>)}
              </Text>
            )}</Each>
            <If when={cell()}>{(measured) => (
              <If when={screen().cursor}>{(cursor) => (
                <View class="absolute" style={{ top: cursor()[0] * measured().height, left: cursor()[1] * measured().width,
                  width: measured().width, height: measured().height, backgroundColor: screenForeground,
                  opacity: 0.6, pointerEvents: "none" }} />
              )}</If>
            )}</If>
          </>
        )}</If>
      </View>
      <Input ref={(ref) => { inputRef = ref; }} disabled={!state().screen || !state().covered}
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
        placeholder="Terminal input" accessibilityLabel="Terminal input" submitBehavior="submit"
        class={state().history ? "hidden" : PANEL_FIELD} style={font()} />
      <If when={state().history}>{(view) => (
        <View class="flex-1 gap-2 rounded border border-input p-2">
          <View class="flex-row items-center gap-2">
            <Text class="font-semibold">Terminal history</Text>
            <Button class={PANEL_CONTROL} disabled={view().loading || !view().page?.older_before}
              onPress={() => void history(true)}><Text>Older</Text></Button>
            <Button class={PANEL_CONTROL} onPress={() => { focusRequested = true; model.closeHistory(); publish(); }}>
              <Text>Close history</Text>
            </Button>
          </View>
          <If when={view().loading}><Text>Loading history…</Text></If>
          <If when={view().error}><Text class="text-destructive">{view().error}</Text></If>
          <Scroll class="flex-1"><Each of={view().page?.rows ?? []} key={(row) => row.index}>
            {(row) => <Text style={font()}>{row().text}</Text>}
          </Each></Scroll>
        </View>
      )}</If>
    </View>
  );
}
