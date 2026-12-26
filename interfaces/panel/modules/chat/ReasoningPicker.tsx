import { MessageError, messageSignal, type MessageRef, type Translator } from "../../i18n";
import { defaultKey } from "../../shell/commands";
import { batch, cleanup, effect, keymap, Scroll, signal, Text, untracked, View, type ViewRef } from "nsh";
import { readAgentBinding, type AgentBinding, type PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover, ComposerTool, composerTrigger, type ComposerToolDisplay } from "./ComposerPopover";
import type { ChatModelChoice } from "./ModelPicker";

interface ThinkingView {
  choices: string[];
  legacy_choices: string[];
  requested: string;
  effective: string | null;
  source: string;
  default_level: string | null;
  reason: string | null;
  budgets: Record<string, number>;
  can_save: boolean;
  revision: string | null;
  model_key: string;
}

type Operation = "clear_session" | { set_session: string } | { legacy_session: string } | { save_default: string };
const descriptions: Record<string, (t: Translator) => [string, string]> = {
  off: (t: Translator) => [t("chat.panel.reasoning_off"), t("chat.panel.reasoning_off_description")],
  minimal: (t: Translator) => [t("chat.panel.reasoning_minimal"), t("chat.panel.reasoning_minimal_description")],
  low: (t: Translator) => [t("chat.panel.reasoning_low"), t("chat.panel.reasoning_low_description")],
  medium: (t: Translator) => [t("chat.panel.reasoning_medium"), t("chat.panel.reasoning_medium_description")],
  high: (t: Translator) => [t("chat.panel.reasoning_high"), t("chat.panel.reasoning_high_description")],
  xhigh: (t: Translator) => [t("chat.panel.reasoning_xhigh"), t("chat.panel.reasoning_xhigh_description")],
  max: (t: Translator) => [t("chat.panel.reasoning_max"), t("chat.panel.reasoning_max_description")],
};

export function createThinking(opts: {
  sdk: PanelSdk; session: () => string | null; model: () => ChatModelChoice | null;
  prepareSession?: (key: string, current: () => boolean) => Promise<void>;
  agent: () => string | null; ready: () => boolean; independent: () => boolean; t: Translator;
  bind: (key: string, agent: AgentBinding | null) => () => void;
  disabled: () => boolean; shortcut: () => boolean; focus: () => void; notice: (text: string | MessageRef | null) => void;
}) {
  const { sdk } = opts;
  const view = signal<ThinkingView | null>(null);
  const open = signal(false);
  const busy = signal(false);
  const cursor = signal(0);
  const error = messageSignal(opts.t);
  const focused = signal(false);
  const composing = signal(false);
  const levels = () => view()?.choices ?? [];
  const selected = () => levels()[cursor() - 1];
  let generation = 0;
  let readId = 0;
  let background: Promise<ThinkingView | null> | null = null;
  let binding = false;
  let mounted = true;
  cleanup(() => { mounted = false; generation++; });
  const current = (id: number) => mounted && sdk.active() && id === generation;
  const unavailable = (): MessageRef => ({ key: "chat.panel.reasoning_no_available_thinking_levels", args: undefined });
  const changed = (): MessageRef => ({ key: "chat.panel.reasoning_model_or_permissions_changed_confirm_again", args: undefined });
  const compatible = (a: ThinkingView, b: ThinkingView) => a.model_key === b.model_key &&
    a.choices.length === b.choices.length && a.choices.every(level => b.choices.includes(level));
  function accept(next: ThinkingView) {
    const previous = view();
    const reset = open() && previous && !compatible(previous, next);
    const highlight = open() && !reset ? selected() : next.effective;
    batch(() => {
      view.set(next);
      cursor.set(next.choices.indexOf(highlight ?? "") + 1);
      if (reset || !next.choices.length) open.set(false);
      if (reset) opts.notice(changed());
    });
  }
  async function read(refresh = false) {
    background = null;
    const id = generation;
    const ticket = ++readId;
    const key = opts.session();
    const model = opts.model();
    const params = {
      ...(key ? { session_key: key } : {}),
      ...(model ? { model_override: { kind: "qualified", provider: model.provider, model: model.model } } : {}),
    };
    const next = await (refresh ? sdk.refreshSession("thinking.get", params, () => current(id) && ticket === readId).result : sdk.invoke("thinking.get", params)) as ThinkingView;
    if (!current(id) || ticket !== readId) return null;
    if (!Array.isArray(next?.choices)) throw new MessageError(opts.t, unavailable());
    accept(next);
    return next;
  }
  function refresh() {
    if (busy()) return;
    const id = generation;
    const reading = read(true);
    const ticket = readId;
    background = reading;
    void reading.catch(() => {
      if (current(id) && readId === ticket) { view.set(null); open.set(false); }
    }).finally(() => { if (background === reading) background = null; });
  }
  effect(() => {
    opts.session(); opts.model(); opts.agent();
    const ready = opts.ready();
    untracked(() => {
      if (binding) return;
      generation++;
      busy.set(false); open.set(false); view.set(null); error.set("");
      if (ready) refresh();
    });
  });
  function close() {
    if (busy()) return;
    open.set(false);
    opts.focus();
  }
  function show() {
    if (opts.disabled() || busy() || composing()) return;
    const v = view();
    if (!v?.choices.length) { opts.notice(unavailable()); return; }
    accept(v);
    error.set("");
    open.set(true);
  }
  async function write(operation: Operation) {
    let confirmed = view();
    if (busy() || opts.disabled() || composing() || !confirmed?.choices.length) return false;
    const save = typeof operation === "object" && "save_default" in operation;
    if (save && !confirmed.can_save) return false;
    const id = generation;
    let refreshBoundSession: (() => void) | undefined;
    busy.set(true);
    error.set("");
    try {
      if (background) {
        const fresh = await background;
        if (!current(id) || !fresh) return false;
        if (!compatible(confirmed, fresh) || (save && !fresh.can_save)) throw new MessageError(opts.t, changed());
        confirmed = fresh;
      }
      ++readId;
      let key = opts.session();
      if (!key) {
        const agent = opts.agent();
        const independent = opts.independent();
        const result = await sdk.invoke("session.create", {
          ...(agent ? { name: agent } : {}), ...(independent ? { independent_chat: true } : {}),
        }) as { session_key: string; agent_binding?: unknown };
        if (!current(id)) return false;
        if (!result?.session_key) throw new MessageError(opts.t, unavailable());
        const target = independent ? readAgentBinding(result.agent_binding) : null;
        if (independent && target?.agent_id !== (agent ?? "main")) {
          throw new MessageError(opts.t, { key: "chat_controls.agent_confirmation_failed", args: undefined });
        }
        key = result.session_key;
        if (opts.prepareSession) await opts.prepareSession(key, () => current(id));
        if (!current(id)) return false;
        binding = true;
        try { refreshBoundSession = opts.bind(key, target); } finally { binding = false; }
        const preview = confirmed;
        confirmed = await read();
        if (!confirmed || !current(id)) return false;
        if (!compatible(preview, confirmed) || (save && !confirmed.can_save)) throw new MessageError(opts.t, changed());
      }
      if (!confirmed.revision) throw new MessageError(opts.t, unavailable());
      const next = await sdk.invoke(save ? "thinking.set" : "sessions.patch", {
        session_key: key, revision: confirmed.revision, model_key: confirmed.model_key, operation,
      }) as ThinkingView;
      if (!current(id)) return false;
      if (!Array.isArray(next?.choices)) throw new MessageError(opts.t, unavailable());
      accept(next);
      open.set(false);
      opts.notice(null);
      opts.focus();
      return true;
    } catch (failure) {
      if (!current(id)) return false;
      const message = failure instanceof MessageError ? failure.ref : (failure as Error).message || unavailable();
      error.set(message);
      opts.notice(message);
      try { await read(); } catch { /* Keep the confirmed value on a failed refresh. */ }
      return false;
    } finally {
      if (current(id)) busy.set(false);
      refreshBoundSession?.();
    }
  }
  async function command(argument: string, legacy: boolean) {
    if (busy() || opts.disabled()) return false;
    const id = generation;
    let result;
    try { result = await read(); }
    catch { if (current(id)) opts.notice(unavailable()); return false; }
    if (!result) return false;
    if (!result.choices.length) { opts.notice(unavailable()); return false; }
    if (!argument) { show(); return true; }
    const level = argument.toLowerCase();
    if (!(legacy ? result.legacy_choices : result.choices)?.includes(level)) {
      opts.notice({ key: "chat.panel.reasoning_choices", args: { levels: String(levels().join(", ")) } });
      return false;
    }
    return write(legacy ? { legacy_session: level } : { set_session: level });
  }
  const pick = (level?: string) => write(level ? { set_session: level } : "clear_session");
  const save = () => { const level = selected(); if (level) void write({ save_default: level }); };
  effect(() => {
    if (composing() || opts.disabled()) return;
    if (open()) {
      const move = (step: number) => {
        if (busy()) return;
        const count = levels().length + 1;
        cursor.update(i => (i + step + count) % count);
      };
      cleanup(keymap.bind({ arrowup: () => move(-1), arrowdown: () => move(1), escape: close, [defaultKey("chat.cancel")!]: close,
        enter: () => { void pick(selected()); }, [defaultKey("chat.save-default")!]: save }, { when: "always", forFocus: true }));
    } else if (focused() && opts.shortcut() && levels().length) {
      cleanup(keymap.bind(defaultKey("chat.cycle")!, () => {
        const i = levels().indexOf(view()?.effective ?? "");
        void pick(levels()[(i + 1) % levels().length]);
      }, { when: "always" }));
    }
  });
  return { view, open, busy, cursor, error, levels, selected, pick, save, show, close, command, focused, composing, refresh };
}

export function ReasoningPicker(props: {
  toolDisplay?: ComposerToolDisplay;
  state: ReturnType<typeof createThinking>; disabled: boolean; compact: boolean; t: Translator;
}) {
  const t = props.state;
  const title = () => props.t("chat.panel.reasoning_reasoning");
  const label = (level?: string | null) => level ? descriptions[level]?.(props.t)[0] ?? level : "—";
  const summary = () => {
    const v = t.view();
    const actual = label(v?.effective);
    if (!v?.reason) return actual;
    const why = v.reason === "output_limit" ? props.t("chat.panel.reasoning_output_limit") : props.t("chat.panel.reasoning_level_unavailable");
    return `${label(v.requested)} → ${actual} (${why})`;
  };
  const detail = (id: string) => {
    const budget = t.view()?.budgets?.[id];
    return (descriptions[id]?.(props.t)[1] ?? id) + (budget === undefined ? "" : ` · ${budget} tokens`);
  };
  const trigger = composerTrigger();
  const rows = new Map<string, ViewRef>();
  effect(() => {
    if (!t.open()) return;
    const level = t.selected() ?? "";
    requestAnimationFrame(() => { if (t.open()) rows.get(level)?.reveal(); });
  });
  const marker = (i: number) => t.cursor() === i ? "▸ " : "";
  const follow = () => props.t("chat.panel.reasoning_follow_default");
  return <If when={t.levels().length > 0}>
    <ComposerPopover selector returnFocus={trigger.current} open={t.open()} change={(next) => next ? t.show() : t.close()}
      placement={props.compact ? "top" : "bottom"} trigger={
        <ComposerTool buttonRef={trigger.ref} display={props.toolDisplay} icon="settings" label={props.t("chat.panel.reasoning_choose_reasoning_depth")}
          value={`${title()} · ${summary()}`} disabled={props.disabled || t.busy()}>
          <PanelAction ref={trigger.ref} tone={props.compact ? "neutral" : "quiet"} class="self-start"
            accessibilityLabel={props.t("chat.panel.reasoning_choose_reasoning_depth")} accessibilityDescription={summary()}
            disabled={props.disabled || t.busy()}>
            <Text class="text-xs text-foreground">{title()} · {summary()}</Text>
          </PanelAction>
        </ComposerTool>
      }>
      <View class="gap-1">
        <Scroll class="max-h-80" scrollbar>
          <View ref={node => rows.set("", node)} onMouseEnter={() => { if (!t.busy()) t.cursor.set(0); }}>
            <ComposerChoice disabled={t.busy()} accessibilityLabel={follow()} selected={t.view()?.source !== "session"}
              title={marker(0) + follow() + " · " + (t.view()?.default_level ? label(t.view()?.default_level) : props.t("chat.panel.reasoning_built_in"))}
              onPress={() => void t.pick()} />
          </View>
          <Each of={t.levels()} key={(level) => level}>{(level) => (
            <View ref={node => rows.set(level(), node)} onMouseEnter={() => { if (!t.busy()) t.cursor.set(t.levels().indexOf(level()) + 1); }}>
              <ComposerChoice accessibilityLabel={`${title()} ${label(level())}`} disabled={t.busy()}
                title={marker(t.levels().indexOf(level()) + 1) + label(level()) +
                  (level() === t.view()?.effective && level() !== t.view()?.requested ? props.t("chat.panel.reasoning_effective") : "") +
                  (level() === t.view()?.default_level ? props.t("chat.panel.reasoning_default") : "")}
                description={detail(level())} selected={t.view()?.source === "session" && t.view()?.requested === level()}
                onPress={() => void t.pick(level())} />
            </View>
          )}</Each>
        </Scroll>
        <View accessibilityLiveRegion="polite">
          <Text class="text-xs text-muted-foreground">{props.t("chat.panel.reasoning_enter_this_session")} · {t.selected() ? label(t.selected()) : follow()}</Text>
        </View>
        <If when={t.error()}><PanelStatus error message={t.error() ?? ""} /></If>
        <View class="flex-row justify-between items-center">
          <PanelAction tone="quiet" onPress={t.close} disabled={t.busy()} label={props.t("common.cancel")} />
          <If when={t.view()?.can_save}>
            <PanelAction onPress={t.save} disabled={t.busy() || !t.selected()} label={props.t("chat.panel.reasoning_set_as_default_ctrl_s")} />
          </If>
        </View>
      </View>
    </ComposerPopover>
  </If>;
}
