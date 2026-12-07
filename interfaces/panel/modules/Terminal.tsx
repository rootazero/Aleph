import { cleanup, Scroll, signal, Text, token, View, type KeyEvent } from "nsh";
import { Button, Input } from "nsh/base";
import { TerminalModel } from "aleph/panel";
import { PANEL_CARD, PANEL_CONTROL, PANEL_FIELD, PANEL_PAGE_BODY } from "../shell/panelLook";
import { RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type Tab = { session_id: string; title: string; closed: boolean };
type Color = "Default" | { Indexed: number } | { Rgb: [number, number, number] };
type Run = { text: string; fg?: Color; bg?: Color; attrs?: number };
type Screen = { rows: Run[][]; cols: number; cursor: [number, number] | null; alt_screen: boolean };
type History = { loading: boolean; page: { rows: { index: string; text: string }[]; older_before?: string } | null; error: string | null };
type TerminalView = {
  tabs: Tab[]; selected: string | null; screen: Screen | null; connected: boolean; covered: boolean;
  stopped: boolean; mutation_pending: boolean; error: string | null; history: History | null;
};
type Request = { serial: number; method: string; params: Record<string, unknown> };
type Target = { session_id: string; epoch: number; selection_revision: number };

const capturedKeys = [
  "tab", "escape", "arrowup", "arrowdown", "arrowleft", "arrowright", "home", "end", "insert", "delete",
  "pageup", "pagedown", "backspace", "shift+tab", ...Array.from({ length: 12 }, (_, index) => `f${index + 1}`),
  ..."abcdefghijklmnopqrstuvwxyz".split("").filter((key) => key !== "v").map((key) => `ctrl+${key}`),
];
const cell = { width: 8, height: 18 };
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
    fontSize: 13,
    lineHeight: cell.height,
    fontWeight: (attrs & 1) !== 0 ? "bold" as const : "normal" as const,
    fontStyle: (attrs & 2) !== 0 ? "italic" as const : "normal" as const,
    textDecorationLine: (attrs & 4) !== 0 ? "underline" as const : "none" as const,
  };
}

export function Terminal(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const sdk = props.sdk;
  const t = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const foreground = () => token("foreground");
  const background = () => token("background");
  const model = new TerminalModel();
  const state = signal(model.view() as TerminalView);
  const input = signal("");
  const inputError = signal("");
  let composition = false;
  let connected = false;
  let connectionId: string | undefined;
  let epoch = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  let viewport: { width: number; height: number } | undefined;
  let lastSize = "";
  let writes = Promise.resolve();

  function resize() {
    clearTimeout(resizeTimer);
    const target = model.inputTarget() as Target | null;
    if (!target || !viewport) return;
    const cols = Math.max(1, Math.floor(viewport.width / cell.width));
    const rows = Math.max(1, Math.floor(viewport.height / cell.height));
    const size = `${target.epoch}/${target.selection_revision}/${rows}/${cols}`;
    if (size === lastSize) return;
    resizeTimer = setTimeout(() => {
      if (!sameTarget(target)) return;
      lastSize = size;
      void sdk.invoke("pty.resize", {
        session_id: target.session_id, rows, cols, idempotency_key: newIdempotencyKey(),
      }).catch(() => {
        if (sameTarget(target)) inputError.set(t("Terminal size could not be changed.", "无法调整终端大小。"));
      });
    }, 80);
  }

  function publish() {
    state.set(model.view() as TerminalView);
    resize();
  }

  async function run(request: Request) {
    try {
      const params = request.method === "pty.list" ? request.params : {
        ...request.params, idempotency_key: newIdempotencyKey(),
      };
      const response = await sdk.invoke(request.method, params);
      if (!sdk.active()) return;
      model.complete(request.serial, response ?? null, null, Date.now());
    } catch (failure) {
      if (!sdk.active()) return;
      model.complete(request.serial, null, String(failure), Date.now());
    }
    advance();
  }

  function advance() {
    if (!sdk.active()) return;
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
      composition = false;
      input.set("");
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
  cleanup(() => { stopPty(); stopWarning(); stopConnection(); clearTimeout(timer); clearTimeout(resizeTimer); });

  function gesture(session?: string) {
    const request = model.gesture(session ?? null) as Request | null;
    if (request) void run(request);
    publish();
  }

  function sameTarget(target: Target) {
    const current = model.inputTarget() as Target | null;
    return sdk.active() && current?.session_id === target.session_id && current.epoch === target.epoch &&
      current.selection_revision === target.selection_revision;
  }

  function send(bytes: number[]) {
    const target = model.inputTarget() as Target | null;
    if (!target || !bytes.length) return;
    const chunks = [];
    for (let at = 0; at < bytes.length; at += 8192) chunks.push(String.fromCharCode(...bytes.slice(at, at + 8192)));
    const data = btoa(chunks.join(""));
    writes = writes.then(async () => {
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
    if (!event.defaultPrevented || composition || event.modifiers.altGraph) return;
    const { control, alt, shift, platform } = event.modifiers;
    const bytes = model.key(event.key, control, alt, shift, platform) as number[] | null;
    if (bytes) send(bytes);
  }

  function commit(value: string) {
    if (!value) return;
    send(Array.from(new TextEncoder().encode(value)));
    input.set("");
  }

  async function history(older = false) {
    const read = model.openHistory(older) as { revision: number; params: Record<string, unknown> } | null;
    if (!read) return;
    publish();
    try {
      const response = await sdk.invoke("pty.history", read.params);
      if (!sdk.active()) return;
      model.completeHistory(read.revision, response ?? null, null, null);
    } catch (failure) {
      if (!sdk.active()) return;
      model.completeHistory(read.revision, null, String(failure), failure instanceof RpcError ? failure.code : null);
    }
    publish();
  }

  return (
    <View class={PANEL_PAGE_BODY}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button class={PANEL_CONTROL} disabled={!state().covered || state().mutation_pending} onPress={() => gesture()}><Text>{t("New terminal", "新建终端")}</Text></Button>
        <Button class={PANEL_CONTROL} disabled={!state().screen || state().screen?.alt_screen} onPress={() => void history()}><Text>{t("History", "历史记录")}</Text></Button>
      </View>
      <View class="flex-row flex-wrap items-center gap-2">
        <Each of={state().tabs} key={(tab) => tab.session_id}>{(tab) => (
          <View class="flex-row items-center gap-1">
            <Button onPress={() => { model.select(tab().session_id); inputError.set(""); advance(); }}
              accessibilityState={{ selected: state().selected === tab().session_id }}
              class={state().selected === tab().session_id ? `${PANEL_CONTROL} bg-accent` : PANEL_CONTROL}>
              <Text>{tab().title}</Text>
            </Button>
            <Button class={PANEL_CONTROL} disabled={state().mutation_pending || !state().covered || tab().closed}
              accessibilityLabel={t(`Close ${tab().title}`, `关闭 ${tab().title}`)} onPress={() => gesture(tab().session_id)}><Text>{t("Close", "关闭")}</Text></Button>
          </View>
        )}</Each>
      </View>
      <If when={state().error || inputError()}><Text class="text-destructive">{state().error || inputError()}</Text></If>
      <If when={state().stopped}><Button class={PANEL_CONTROL} onPress={() => { model.retry(); advance(); }}><Text>{t("Retry", "重试")}</Text></Button></If>
      <If when={!state().connected}><Text class="text-muted-foreground">{t("Reconnecting…", "正在重新连接…")}</Text></If>
      <If when={state().connected && !state().selected && state().covered && !state().error}>
        <Text class="text-muted-foreground">{t("No terminal sessions", "没有终端会话")}</Text>
      </If>
      <View class="relative min-h-0 flex-1 overflow-hidden rounded-(--radius) border border-border bg-background"
        onLayout={({ bounds }) => { viewport = bounds.size; resize(); }}>
        <If when={state().screen}>{(screen) => (
          <>
            <Each of={screen().rows}>{(row) => (
              <Text class="font-mono" style={{ color: foreground(), fontSize: 13, lineHeight: cell.height }}>
                {row().map((run) => <Text style={textStyle(run, foreground(), background())}>{run.text.replaceAll(" ", "\u00a0")}</Text>)}
              </Text>
            )}</Each>
            <If when={screen().cursor}>{(cursor) => (
              <View class="absolute" style={{ top: cursor()[0] * cell.height, left: cursor()[1] * cell.width,
                width: 2, height: cell.height, backgroundColor: foreground() }} />
            )}</If>
          </>
        )}</If>
      </View>
      <Input value={input()} disabled={!state().screen} captureKeys={capturedKeys} onKeyDown={key}
        onChange={({ value }) => { input.set(value); if (!composition) commit(value); }}
        onCompositionChange={({ composing, text }) => { composition = composing; if (!composing) commit(text || input()); }}
        onSubmit={() => { if (composition) composition = false; commit(input()); send([13]); }}
        pasteBehavior="report" onPaste={({ text }) => { if (text) send(model.paste(text) as number[]); }}
        placeholder={t("Terminal input", "终端输入")} accessibilityLabel={t("Terminal input", "终端输入")} submitBehavior="submit"
        class={`${PANEL_FIELD} font-mono`} />
      <If when={state().history}>{(view) => (
        <View class={`${PANEL_CARD} min-h-0 flex-1 gap-2 p-2`}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="font-semibold">{t("Terminal history", "终端历史记录")}</Text>
            <Button class={PANEL_CONTROL} disabled={view().loading || !view().page?.older_before} onPress={() => void history(true)}><Text>{t("Older", "更早记录")}</Text></Button>
            <Button class={PANEL_CONTROL} onPress={() => { model.closeHistory(); publish(); }}><Text>{t("Close history", "关闭历史记录")}</Text></Button>
          </View>
          <If when={view().loading}><Text>{t("Loading history…", "正在加载历史记录…")}</Text></If>
          <If when={view().error}><Text class="text-destructive">{view().error}</Text></If>
          <Scroll class="flex-1"><Each of={view().page?.rows ?? []} key={(row) => row.index}>
            {(row) => <Text class="font-mono">{row().text}</Text>}
          </Each></Scroll>
        </View>
      )}</If>
    </View>
  );
}
