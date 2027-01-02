import { messageSignal, type Translator } from "../../i18n";
import {
  Canvas, cleanup, Clipboard, computed, effect, keymap, lifecycle, List, Path2D, reduceMotion, signal, Text, token, untracked, View,
  type ClipboardWrite, type ListRef, type ScrollEvent, type Signal, type ViewRef,
} from "nsh";
import { defaultKey } from "../../shell/commands";
import { updateGlassBackdrop } from "../../ui/Glass";
import { AlephMark } from "../../ui/AlephMark";
import { chatGlass, PanelAction, PanelEmpty, PanelStatus } from "../../ui";
import type { ResultActions } from "./workspaceReferences";
import type { ChatRow, Scrollback, ToolRow } from "../Chat";
import type { OutcomeRef, SessionOutcome } from "./SessionActivity";
import type { PanelSdk } from "../../shell/sdk";
import type { DiffSource } from "./Diff";
import { MessageBody, type Diagram } from "./MessageBody";
import type { RevealPhase } from "./liveTextReveal";
import { outputReader } from "./output";
import { ChatAnswer, type AnswerRow } from "./ChatAnswer";
import { ToolCard } from "./ToolCard";
import { readThoughtBlocks } from "./ThoughtReader";
import { answerCommitKeys, createEditorVisibility, createTranscriptFollow, jumpToPrompt, type AnswerOrder } from "./transcriptFollow";

type Reader = ReturnType<typeof outputReader>;

const messageIcons = {
  copy: "M7 5.5h5q1.5 0 1.5 1.5v5q0 1.5-1.5 1.5H7q-1.5 0-1.5-1.5V7q0-1.5 1.5-1.5zM10 3.5Q10 2 8.5 2H3.5Q2 2 2 3.5v5Q2 10 3.5 10",
  retry: "M2.5 2.5v4h4M2.7 6.5a5.5 5.5 0 1 1 .7 4.5",
};

export type RenderedTranscript = {
  feedbackVisible: (component?: "paragraph" | "chart" | "evidence") => boolean;
  answers: WeakSet<AnswerRow>;
  prose: WeakMap<Extract<ChatRow, { kind: "text" }>, () => { text: string; pending: boolean }>;
};

function TranscriptItem(props: {
  onInputFocus(node: ViewRef): () => void;
  onInputLayout(): void;
  rendered: RenderedTranscript;
  t: Translator;
  sdk: PanelSdk;
  session: () => string | null;
  verbose?: () => boolean;
  row: () => ChatRow | undefined;
  bindBody: (key: string, ref?: ViewRef) => void;
  layoutBody: (key: string) => void;
  reveal: () => RevealPhase;
  typingSpeed: () => number;
  onRevealPending: (pending: boolean) => void;
  reader: (key: string) => Reader | undefined;
  diagram: (source: string) => Diagram;
  diff: DiffSource;
  fullscreen: () => string | null;
  bindLauncher: (key: string, ref?: ViewRef) => void;
  onToggle: (key: string) => void;
  onFullscreen: (key: string) => void;
  results: ResultActions;
  onThoughts: (run: string) => void;
  retryLastPrompt?: () => void;
  canRetryLastPrompt: boolean;
  desktop: boolean;
}) {
  const t = props.t;
  const copyStatus = signal<ClipboardWrite | null>(null);
  const body = () => {
    const row = props.row();
    return row?.kind === "text" ? row : null;
  };
  const author = () => body()?.author_agent_id;
  const defaultAuthor = () => !author() || author() === "main";
  const thoughts = messageSignal(props.t);
  effect(() => {
    thoughts.set("");
    if (!props.verbose?.()) return;
    const session = props.session();
    const run = body()?.settled_run_id;
    if (!session || !run || props.sdk.connection().state !== "connected") return;
    let active = true;
    cleanup(() => { active = false; });
    void readThoughtBlocks(props.sdk, { session, run }).then(blocks => {
      if (active && props.sdk.active()) thoughts.set(blocks.map(block => block.text).join("\n"));
    }, () => { if (active) thoughts.set({ key: "chat.panel.thoughts_unavailable", args: undefined }); });
  });
  const tool = () => props.row() as ToolRow;
  const bodyRef = signal<ViewRef | undefined>(undefined);
  effect(() => {
    const row = body();
    const ref = bodyRef();
    if (!ref || (!row?.settled_run_id && row?.role !== "user")) return;
    untracked(() => props.bindBody(row.key, ref));
    cleanup(() => props.bindBody(row.key));
  });
  const launcherRef = signal<ViewRef | undefined>(undefined);
  effect(() => {
    const row = props.row();
    const ref = launcherRef();
    if (row?.kind !== "tool" || !ref) return;
    untracked(() => props.bindLauncher(row.key, ref));
    cleanup(() => props.bindLauncher(row.key));
  });
  const action = (name: keyof typeof messageIcons, onPress: () => void) => {
    const label = () => name === "copy" ? t("chat.panel.copy_message") : t("chat.panel.retry_prompt");
    return <PanelAction tone="quiet" icon={props.desktop} accessibilityLabel={label()} onPress={onPress}
      tooltip={props.desktop ? label() : undefined}
      label={props.desktop ? undefined : name === "copy" ? t("chat.panel.copy") : label()}>
      <Canvas class="size-4 shrink-0" accessibilityElementsHidden draw={(cx) => {
        cx.clearRect(0, 0, 16, 16);
        cx.strokeStyle = token("muted-foreground");
        cx.lineWidth = 1.2;
        cx.lineCap = cx.lineJoin = "round";
        cx.stroke(new Path2D(messageIcons[name]));
      }} />
    </PanelAction>;
  };
  const feedback = () => {
    const row = body();
    return row?.role === "user" && row.workspace_feedback && props.rendered.feedbackVisible(row.workspace_feedback.component) ? row.workspace_feedback : null;
  };
  function feedbackLabel(note: NonNullable<ReturnType<typeof feedback>>) {
    const ranges = String(note.ranges);
    if ("cells" in note) return t("chat.panel.sheet_history_selection", { ranges, cells: String(note.cells) });
    if (note.component === "evidence") return t("chat.panel.research_history_selection", { ranges });
    return note.component === "paragraph" ? t("chat.panel.paragraph_history_selection", { ranges })
      : t("chat.panel.chart_history_selection", { ranges });
  }
  const copyMessage = () => {
    void Clipboard.writeText(body()?.text ?? "").then(result => copyStatus.set(result), () => copyStatus.set("failed"));
  };
  const copyFeedback = () => (
    <If when={copyStatus()}>{(status) => <Text accessibilityLiveRegion="polite"
      class={props.desktop && body()?.role === "user" ? "self-end text-xs text-muted-foreground" : "text-xs text-muted-foreground"}>
      {status() === "written" ? t("chat.panel.copied") : status() === "requested"
        ? t("chat.panel.clipboard_prompt") : t("chat.panel.copy_failed")}
    </Text>}</If>
  );
  const messageActions = () => (
    <View class={props.desktop ? "flex-row items-center gap-0.5" : "flex-row items-center gap-2"}>
      {action("copy", copyMessage)}
      <If when={body()?.role === "assistant" && !body()?.streaming && props.canRetryLastPrompt && props.retryLastPrompt}>
        {action("retry", () => props.retryLastPrompt?.())}
      </If>
    </View>
  );
  const messageOrTool = () => (
    <If when={props.row()?.kind === "tool"} else={
      <If when={body()?.role === "notice"} else={
        <View class={props.desktop ? "min-w-0 gap-2 pt-4 pb-2" : "gap-1 py-2"}>
          <If when={!props.desktop}>
            <View class="flex-row items-center justify-between">
              <Text class="text-xs text-muted-foreground">{body()?.role === "user" ? t("chat.panel.you") : "Aleph"}</Text>
              {messageActions()}
            </View>
            {copyFeedback()}
          </If>
          <If when={feedback()}>{(note) =>
            <Text testID={note().component ? "chat-source-reference" : "chat-sheet-reference"} class={props.desktop ? "self-end max-w-[80%] text-xs text-muted-foreground" : "text-xs text-muted-foreground"}>
              {feedbackLabel(note())}
            </Text>}
          </If>
          <If when={body()?.role === "assistant"} else={
            <If when={props.desktop} else={<Text class="text-foreground">{body()?.text}</Text>}>
              <View class="min-w-0 flex-row items-center justify-end gap-1">
                {action("copy", copyMessage)}
                <View testID="chat-user-bubble" selectable ref={(node) => bodyRef.set(node)}
                  onLayout={() => props.layoutBody(body()?.key ?? "")}
                  class="min-w-0 max-w-[80%] shrink rounded-[18px] rounded-br-[6px] bg-primary/10 dark:bg-primary/15 px-4 py-2.5">
                  <Text class="text-lg leading-[1.75] text-foreground">{body()?.text}</Text>
                </View>
              </View>
            </If>
          }>
            <If when={props.desktop}>
              <View class="min-h-6 flex-row items-center gap-2">
                <If when={defaultAuthor()}><AlephMark class="size-6" /></If>
                <Text class="min-w-0 truncate text-base font-semibold text-foreground">{defaultAuthor() ? "Aleph" : `@${author()}`}</Text>
              </View>
            </If>
            <View testID="chat-assistant-body" class="min-w-0 max-w-full"
              ref={(node) => bodyRef.set(node)} onLayout={() => props.layoutBody(body()?.key ?? "")}>
              <MessageBody t={props.t} results={props.results} run={body()?.settled_run_id} text={body()?.text ?? ""} streaming={body()?.streaming ?? false} reveal={props.reveal()}
                bindVisible={read => effect(() => {
                  const row = body();
                  if (row?.role !== "assistant") return;
                  const { prose } = props.rendered;
                  prose.set(row, read);
                  cleanup(() => { if (prose.get(row) === read) prose.delete(row); });
                })}
                typingSpeed={props.typingSpeed} onRevealPending={props.onRevealPending} layout={props.diagram} />
            </View>
            <If when={body()?.evidence?.length ? props.results.review?.(body()!.key) : null}>{review => <View class="items-start">
              <PanelAction tone="quiet" label={review().changed ? t("chat.panel.evidence_create_updated") : t("workbench.panel.review_code")} onPress={() => review().open()} />
              <If when={review().changed}><Text class="text-muted-foreground">{t("chat.panel.evidence_changed")}</Text></If>
              <If when={review().failed}><Text class="text-muted-foreground">{t("chat.panel.evidence_missing")}</Text></If>
            </View>}</If>
            <If when={body()?.settled_run_id}>
              {(run) => <View class="gap-1">
                <If when={thoughts()}><Text class="text-xs text-muted-foreground">{thoughts()}</Text></If>
                <PanelAction tone="quiet" class="self-start" onPress={() => props.onThoughts(run())} label={t("chat.panel.thoughts")} />
              </View>}
            </If>
            <If when={props.desktop}>{messageActions()}</If>
          </If>
          <If when={props.desktop}>{copyFeedback()}</If>
        </View>
      }>
        <Text class="border-t border-border py-2 text-muted-foreground">{body()?.text}</Text>
      </If>
    }>
      <ToolCard t={props.t} results={props.results} row={tool} reader={() => props.reader(tool().key)}
        diff={props.diff}
        focusedReader={() => props.fullscreen() === tool().key}
        bindFullscreen={(ref) => launcherRef.set(ref)}
        onToggle={() => props.onToggle(tool().key)} onFullscreen={() => props.onFullscreen(tool().key)} />
    </If>
  );
  return (
    <If when={props.row()?.kind === "answer"} else={messageOrTool()}>
      <ChatAnswer t={t} actions={props.results.answerSheets} onInputFocus={props.onInputFocus} onInputLayout={props.onInputLayout} row={() => props.row() as AnswerRow} />
    </If>
  );
}

export function TranscriptList(props: {
  topInset: number;
  titleInsets: { left: number; right: number };
  columnInset: number;
  dockHeight: number;
  bottomFade: number;
  rendered: RenderedTranscript;
  keys: () => string[];
  callKeys: () => string[];
  group: (key: string) => string[] | undefined;
  groupAnchor: (key: string) => string;
  liveArrivals: () => number;
  followRequest: () => number;
  recovering: () => boolean;
  liveTimeline: () => boolean;
  canJump: () => boolean;
  row: (key: string) => Signal<ChatRow> | undefined;
  session: () => string | null;
  outcome: () => (SessionOutcome & { row: string | null }) | null;
  canViewOutcome: () => boolean;
  onOutcomeVisible: (key: string, result: OutcomeRef) => void;
  t: Translator;
  revealPhase: (key: string) => RevealPhase;
  typingSpeed: () => number;
  onRevealPending: (key: string, pending: boolean) => void;
  sdk: PanelSdk;
  fullscreen: () => string | null;
  inspectRequest: () => { key: string } | null;
  dismissInspectRequest: () => void;
  setFullscreen: (key: string | null) => void;
  results: ResultActions;
  onThoughts: (run: string) => void;
  retryLastPrompt?: () => void;
  scrollback: () => Scrollback;
  loadingOlder: () => boolean;
  olderFailed: () => boolean;
  loadOlder: () => void;
  reloadLatest: () => void;
  canLoadOlder: () => boolean;
  jumpUser?: () => { key: string } | null;
  verbose?: () => boolean;
  showProgress: () => boolean;
  expandedTools?: () => { value: boolean } | null;
  diagram: (source: string) => Diagram;
  diff: DiffSource;
}) {
  const t = props.t;
  const open = signal(new Map<string, Reader>());
  const following = signal(true);
  const newRows = signal(0);
  const unread = () => newRows() > 0 ? t("chat.panel.new_messages", { count: String(newRows()) }) : undefined;
  const jumpHint = () => [t("chat.panel.jump_bottom"), unread(), keymap.label(defaultKey("chat.bottom")!)].filter(Boolean).join(" · ");
  const expanded = signal(new Map<string, boolean>());
  const launchers = new Map<string, ViewRef>();
  const groupOpen = (members: string[]) => members.some((key) => expanded().get(key) ?? open().has(key));
  const toggleGroup = (members: string[]) => {
    const next = new Map(expanded());
    const shouldOpen = !groupOpen(members);
    for (const key of members) next.set(key, shouldOpen);
    expanded.set(next);
  };
  const groupStatus = (members: string[]) => {
    const counts = { pending: 0, running: 0, ok: 0, error: 0 };
    for (const key of members) {
      const row = props.row(key)?.();
      if (row?.kind === "tool") counts[row.status]++;
    }
    return [counts.error && t("chat.panel.group_error", { count: String(counts.error) }),
      counts.pending && t("chat.panel.group_pending", { count: String(counts.pending) }),
      counts.running && t("chat.panel.group_running", { count: String(counts.running) })].filter(Boolean).join(" · ");
  };
  let list: ListRef | undefined;
  const firstVisible = signal<string | undefined>(undefined);
  const maskedPrompt = signal<string | undefined>(undefined);
  const pinnedPrompt = () => {
    // Notices move the whole transcript below the title controls, leaving no reserved strip.
    if (!props.topInset || !props.dockHeight || props.fullscreen() || props.recovering()) return;
    const first = firstVisible();
    if (!first) return;
    const keys = props.keys();
    // Use row identities, since prepending a page changes every subsequent index.
    const start = keys.indexOf(first) - (maskedPrompt() === first ? 0 : 1);
    for (let i = start; i >= 0; --i) {
      const row = props.row(keys[i])?.();
      if (row?.kind !== "text" || row.role !== "user") continue;
      const text = row.text.replace(/\s+/g, " ").trim();
      return text ? { key: keys[i], text } : undefined;
    }
  };
  const bodies = new Map<string, ViewRef>();
  let notice: ViewRef | undefined;
  let measureFrame: number | undefined;
  let measureVersion = 0;
  const measureOutcome = () => {
    ++measureVersion;
    if (lifecycle() === "background") {
      if (measureFrame !== undefined) cancelAnimationFrame(measureFrame);
      measureFrame = undefined;
      return;
    }
    if (measureFrame !== undefined || !props.outcome() || !props.canViewOutcome()) return;
    const id = requestAnimationFrame(() => {
      if (measureFrame !== id) return;
      measureFrame = undefined;
      const key = props.session();
      const outcome = props.outcome();
      if (lifecycle() === "background" || !list || !key || !outcome || !props.canViewOutcome()) return;
      const node = outcome.row === null ? notice : bodies.get(outcome.row);
      if (!node) return;
      const version = measureVersion;
      void Promise.all([list.measure(), node.measure()]).then(([viewport, body]) => {
        if (version !== measureVersion || outcome !== props.outcome() || key !== props.session() ||
            !props.canViewOutcome() || !viewport || !body) return;
        const top = Math.max(viewport.pagePosition.y + props.topInset, body.pagePosition.y);
        const bottom = Math.min(viewport.pagePosition.y + viewport.bounds.size.height - props.dockHeight, body.pagePosition.y + body.bounds.size.height);
        if (body.bounds.size.width > 0 && bottom - top >= Math.min(16, body.bounds.size.height) && bottom > top) {
          props.onOutcomeVisible(key, outcome.result);
        }
      });
    });
    measureFrame = id;
  };
  // Native viewability includes the transparent area under the window controls.
  // Only the leading user bubble can straddle that area.
  let promptRead = 0;
  const measurePrompt = () => {
    const key = firstVisible();
    const row = key && props.row(key)?.();
    const node = key && bodies.get(key);
    const id = ++promptRead;
    if (!list || !node || !row || row.kind !== "text" || row.role !== "user" || !props.topInset) {
      maskedPrompt.set(undefined);
      return;
    }
    void Promise.all([list.measure(), node.measure()]).then(([viewport, bubble]) => {
      if (id !== promptRead || !viewport || !bubble) return;
      const bottom = bubble.pagePosition.y + bubble.bounds.size.height;
      maskedPrompt.set(bottom <= viewport.pagePosition.y + props.topInset ? key : undefined);
    });
  };
  const layoutBody = (key: string) => {
    if (props.outcome()?.row === key) measureOutcome();
    if (key === firstVisible()) measurePrompt();
  };
  const bindBody = (key: string, node?: ViewRef) => {
    if (node) bodies.set(key, node);
    else bodies.delete(key);
    layoutBody(key);
  };
  cleanup(() => {
    ++promptRead;
    ++measureVersion;
    if (measureFrame !== undefined) cancelAnimationFrame(measureFrame);
    measureFrame = undefined;
  });
  let restoreFocus: string | null = null;
  let frame: number | undefined;
  let contentHeight: number | undefined;
  let viewportHeight = 0;
  let initialLayout = true;
  let measuredTail: string | undefined;
  let allowResume = false;
  let dragStart: number | undefined;
  let jumpPending = false;
  const follow = createTranscriptFollow((offset) => list?.scrollToOffset({ offset, animated: false }));
  let previous: AnswerOrder = { keys: [] };
  let disposed = false;
  cleanup(() => { disposed = true; });
  const finishCommit = signal(0);
  const listKeys = computed(() => {
    finishCommit();
    const keys = props.keys();
    const key = keys.findLast(item => item.startsWith("answer/"));
    const row = key && untracked(() => props.row(key)?.());
    const next = row && row.kind === "answer" ? { keys, key, edits: row.edits, source_seq: row.source_seq } : { keys };
    const step = answerCommitKeys(previous, next);
    previous = next;
    if (step !== keys) {
      // Re-read the current projection before paint. Never publish a queued snapshot.
      void Promise.resolve().then(() => {
        if (!disposed && previous === next) finishCommit.update(value => value + 1);
      });
    }
    return step;
  });
  const tail = () => props.keys().at(-1);
  const paused = () => lifecycle() === "background" || !!props.fullscreen() || props.recovering();
  const animate = () => {
    if (frame !== undefined || !follow.following() || paused()) return;
    const id = requestAnimationFrame((now) => {
      if (frame !== id) return;
      frame = undefined;
      if (follow.frame(now)) animate();
    });
    frame = id;
  };
  const stop = () => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
    follow.pause();
  };
  const editor = createEditorVisibility(follow);
  let editorFrame: number | undefined;
  const jumpGap = 8;
  let jumpHeight = 0;
  const releaseEditor = () => {
    editor.release();
    if (editorFrame !== undefined) cancelAnimationFrame(editorFrame);
    editorFrame = undefined;
  };
  cleanup(releaseEditor);
  const interrupt = () => {
    releaseEditor();
    dragStart = undefined;
    allowResume = jumpPending = false;
    follow.interrupt();
    following.set(false);
    stop();
  };
  // Invalidate on layout, before the coalesced frame starts its next read.
  const keepEditorVisible = () => {
    if (!editor.active()) return;
    editor.invalidate();
    if (editorFrame !== undefined) return;
    const id = requestAnimationFrame(() => {
      if (editorFrame !== id) return;
      editorFrame = undefined;
      if (!list) return;
      const overlay = props.dockHeight && !following() && props.canJump() ? jumpHeight + jumpGap : 0;
      void editor.measure(list, props.topInset, props.dockHeight + overlay, paused);
    });
    editorFrame = id;
  };
  const focusEditor = (node: ViewRef) => {
    interrupt();
    const blur = editor.focus(node);
    keepEditorVisible();
    return blur;
  };
  effect(() => {
    void props.topInset;
    void props.dockHeight;
    untracked(keepEditorVisible);
    untracked(measurePrompt);
    measureOutcome();
  });
  const jump = () => {
    releaseEditor();
    stop();
    jumpPending = paused();
    follow.resume((contentHeight ?? 0) - viewportHeight, !jumpPending && !!list);
    following.set(true);
    newRows.set(0);
    if (jumpPending) return;
    list?.scrollToEnd({ animated: false });
    measureOutcome();
  };
  const syncFollow = () => {
    const wasFollowing = following();
    following.set(follow.following());
    if (follow.following()) {
      allowResume = false;
      newRows.set(0);
      if (!wasFollowing) layout();
    } else stop();
  };
  const layout = () => {
    keepEditorVisible();
    if (!list || !viewportHeight || contentHeight === undefined || paused()) return;
    const key = tail();
    const replaced = key !== measuredTail;
    measuredTail = key;
    if (initialLayout) {
      initialLayout = false;
      if (follow.following()) follow.resume(contentHeight - viewportHeight, true);
      return;
    }
    if (!follow.following()) return;
    // History replaces live keys and invalidates the virtual list's height estimates.
    // Keep the native end anchor until the new rows have been measured.
    if ((replaced && !props.liveTimeline()) || reduceMotion()) {
      jump();
      return;
    }
    if (!follow.layout(contentHeight, viewportHeight)) return;
    animate();
  };
  let suspended = false;
  effect(() => {
    if (paused()) {
      editor.invalidate();
      if (props.recovering() && follow.following()) jumpPending = true;
      suspended = true;
      stop();
    } else if (suspended) {
      suspended = false;
      untracked(() => {
        if (jumpPending) jump();
        else layout();
      });
    }
  });
  effect(() => {
    if (reduceMotion()) untracked(() => { if (frame !== undefined) jump(); });
  });
  let session: string | null | undefined;
  let seenArrivals = 0;
  let seenFollowRequest = 0;
  effect(() => {
    const nextSession = props.session();
    const arrivals = props.liveArrivals();
    const requested = props.followRequest();
    untracked(() => {
      if (session !== nextSession) {
        stop();
        releaseEditor();
        follow.reset();
        expanded.set(new Map());
        following.set(true);
        newRows.set(0);
        dragStart = undefined;
        allowResume = jumpPending = false;
        initialLayout = true;
        contentHeight = undefined;
      } else if (requested !== seenFollowRequest) {
        jump();
      } else if (!follow.following() && arrivals > seenArrivals) {
        newRows.update((count) => count + arrivals - seenArrivals);
      }
      session = nextSession;
      seenArrivals = arrivals;
      seenFollowRequest = requested;
    });
  });
  effect(() => {
    if (props.canJump()) cleanup(keymap.bind(defaultKey("chat.bottom")!, jump, { when: "always", overFocused: true }));
  });

  const close = (key: string) => {
    const next = new Map(open());
    next.get(key)?.reset();
    next.delete(key);
    launchers.delete(key);
    open.set(next);
  };
  const toggle = (key: string) => {
    if (open().has(key)) {
      if (props.fullscreen() === key) props.setFullscreen(null);
      close(key);
    } else {
      open.set(new Map(open()).set(key, outputReader(props.sdk, props.session, () => open().has(key))));
    }
  };
  let applied: { value: boolean } | null = null;
  effect(() => {
    const request = props.expandedTools?.();
    if (!request) return;
    const keys = props.callKeys();
    untracked(() => {
      const next = request === applied ? new Map(expanded()) : new Map<string, boolean>();
      applied = request;
      for (const key of keys) {
        if (next.has(key) || props.row(key)?.().kind !== "tool") continue;
        next.set(key, request.value);
        if (request.value !== open().has(key)) toggle(key);
      }
      expanded.set(next);
    });
  });
  const position = (key: string) => {
    const index = props.keys().indexOf(props.groupAnchor(key));
    if (index >= 0) {
      interrupt();
      list?.scrollToIndex({ index, animated: false, viewPosition: 0 });
    }
  };
  effect(() => {
    const target = props.jumpUser?.();
    if (target) untracked(() => position(target.key));
  });
  const leaveFullscreen = () => {
    const key = props.fullscreen();
    if (!key) return;
    props.setFullscreen(null);
    const anchor = props.groupAnchor(key);
    const group = props.group(anchor);
    const target = group && !groupOpen(group) ? `group/${anchor}` : key;
    const launcher = launchers.get(target);
    if (launcher) requestAnimationFrame(() => { if (launchers.get(target) === launcher && !props.fullscreen()) launcher.focus(); });
    else if (open().has(key) && props.row(key)) {
      restoreFocus = target;
      position(key);
    }
  };
  const toggleFullscreen = (key: string) => {
    if (props.fullscreen() === key) {
      leaveFullscreen();
    } else {
      restoreFocus = null;
      props.setFullscreen(key);
    }
  };
  const bindLauncher = (key: string, ref?: ViewRef) => {
    if (ref) launchers.set(key, ref);
    else launchers.delete(key);
    if (ref && restoreFocus === key) {
      restoreFocus = null;
      requestAnimationFrame(() => { if (!props.fullscreen() && launchers.get(key) === ref) ref.focus(); });
    }
  };
  effect(() => {
    const target = props.inspectRequest();
    if (target) untracked(() => {
      props.dismissInspectRequest();
      if (!props.row(target.key)) return;
      if (!open().has(target.key)) toggle(target.key);
      toggleFullscreen(target.key);
    });
  });
  effect(() => {
    props.callKeys();
    untracked(() => {
      for (const key of open().keys()) if (!props.row(key)) close(key);
      const fullscreen = props.fullscreen();
      if (fullscreen && !props.row(fullscreen)) leaveFullscreen();
    });
  });
  keymap.bind("escape", leaveFullscreen, { when: "always", passThrough: true });
  const renderItem = (key: () => string) => <TranscriptItem onInputFocus={focusEditor} onInputLayout={keepEditorVisible} rendered={props.rendered} t={props.t} bindBody={bindBody} layoutBody={layoutBody} row={() => {
    const row = props.row(key())?.();
    if (row?.kind === "answer") props.rendered.answers.add(row);
    return row?.kind === "tool" && row.working && !props.showProgress() ? { ...row, working: false } : row;
  }}
    reveal={() => following() && !reduceMotion() ? props.revealPhase(key()) : "immediate"} typingSpeed={props.typingSpeed}
    onRevealPending={(pending) => props.onRevealPending(key(), pending)}
    reader={(call) => open().get(call)} diff={props.diff} diagram={props.diagram} fullscreen={props.fullscreen}
    sdk={props.sdk} session={props.session} verbose={props.verbose} bindLauncher={bindLauncher} onToggle={toggle} onFullscreen={toggleFullscreen} onThoughts={props.onThoughts} results={props.results}
    desktop={props.dockHeight > 0} retryLastPrompt={props.retryLastPrompt} canRetryLastPrompt={key() === tail()} />;
  cleanup(() => {
    stop();
    for (const reader of open().values()) reader.reset();
  });

  const historyControls = () => (
      <If when={!props.fullscreen() && props.scrollback().scrollbackSupported}>
        <View class="h-10 flex-row items-center gap-2" testID="chat-scrollback">
          <If when={props.scrollback().needsLatest} else={
            <If when={props.scrollback().nextBefore} else={
              <PanelStatus message={props.scrollback().continuationUnavailable
                ? t("chat.panel.history_page_missing")
                : t("chat.panel.no_earlier")} />
            }>
              <PanelAction onPress={() => {
                // Keyboard and accessibility activation can bypass the wheel and drag handlers.
                interrupt();
                props.loadOlder();
              }} disabled={props.loadingOlder() || !props.canLoadOlder()}
                label={props.loadingOlder() ? t("chat.panel.loading_older") : props.olderFailed()
                  ? t("chat.panel.retry_older") : t("chat.panel.load_older")} />
              <If when={props.olderFailed()}><PanelStatus error message={t("chat.panel.older_failed")} /></If>
            </If>
          }>
            <PanelStatus message={t("chat.panel.history_changed")} />
            <PanelAction onPress={props.reloadLatest} label={t("chat.panel.reload_latest")} />
          </If>
          <If when={props.scrollback().scrollbackReset && !props.scrollback().needsLatest}>
            <PanelStatus message={t("chat.panel.showing_latest")} />
          </If>
        </View>
      </If>
  );
  const transcript = () => (
    <View class="flex-1 gap-2" style={props.topInset > 0 ? {
      // Let the glass sample moving content while fading glyphs near the title controls.
      // Keep the original clear strip for opaque controls and non-glass platforms.
      maskImage: chatGlass() && pinnedPrompt()
        ? `linear-gradient(180deg, transparent 4px, #00000066 ${props.topInset - 8}px, black ${props.topInset}px)`
        : `linear-gradient(180deg, transparent ${Math.max(0, props.topInset - 3)}px, black ${props.topInset}px)`,
    } : undefined}>
      <If when={props.fullscreen()}>
        <PanelAction onPress={leaveFullscreen} class="self-start" label={t("chat.panel.close_reader")} />
      </If>
      <If when={!props.dockHeight}>{historyControls()}</If>
      {/* NSH only pins the oldest visible row at offset zero when start-loading
          is enabled. Keep network reads explicit: only the button fetches. */}
      <List testID="chat-transcript" ref={(ref) => { list = ref; }} each={listKeys()} keyExtractor={(key) => key}
        style={props.bottomFade > 0 ? { maskImage: `linear-gradient(0deg, transparent, black ${props.bottomFade}px)` } : undefined}
        contentStyle={{ paddingHorizontal: props.columnInset, paddingTop: props.topInset,
          paddingBottom: props.dockHeight ? props.dockHeight + 40 : 0 }}
        empty={<PanelEmpty text={t("chat.panel.empty")} />}
        onLayout={({ bounds }) => {
          measureOutcome();
          viewportHeight = bounds.size.height;
          layout();
        }}
        onContentSizeChange={({ size }) => { contentHeight = size.height; layout(); }}
        header={() => <If when={props.dockHeight}>{historyControls()}</If>}
        footer={() => <If when={props.outcome()?.row === null}>
          <View ref={(node) => { notice = node; }} onLayout={measureOutcome} testID={`chat-outcome-${props.outcome()?.kind}`}>
            <If when={props.outcome()?.kind === "failed"} else={<PanelStatus message={props.t("chat.panel.this_turn_completed")} />}>
              <PanelStatus error message={props.t("chat.panel.this_turn_failed")} />
            </If>
          </View>
        </If>}
        onViewableItemsChange={({ viewableItems }) => {
          const first = viewableItems.reduce((a, b) => a.index < b.index ? a : b, viewableItems[0]);
          firstVisible.set(first?.item);
          measurePrompt();
        }}
        onLoadMoreAtStart={() => undefined}
        initialScrollAtEnd maintainVisibleContentPosition={{}}
        onScroll={(event: ScrollEvent) => {
          updateGlassBackdrop(event.offset.y);
          measureOutcome();
          measurePrompt();
          follow.observe(event, allowResume);
          syncFollow();
        }}
        onWheel={({ delta }) => {
          if (delta.y < 0) interrupt();
          else if (delta.y > 0) { releaseEditor(); allowResume = true; }
        }}
        onScrollDragStart={({ offset }) => { interrupt(); dragStart = offset.y; }}
        onScrollDragEnd={() => {
          if (dragStart === undefined) return;
          allowResume = follow.endDrag(dragStart);
          dragStart = undefined;
          syncFollow();
        }}
        class="flex-1">
        {(item) => {
          return <View>
            <If when={props.group(item())} else={renderItem(item)}>
              {(members) => <View class="gap-1 py-1">
                <PanelAction tone="quiet" ref={(node) => bindLauncher(`group/${item()}`, node)}
                  testID={`chat-tool-group-${item()}`}
                  onPress={() => toggleGroup(members())}
                  class="self-start items-start">
                  <Text class="text-sm text-foreground">{groupOpen(members()) ? "▾" : "▸"} {t("chat.panel.explored_calls", { count: members().length })}</Text>
                  <If when={groupStatus(members())}>{(status) => <Text class="text-xs text-muted-foreground">{status()}</Text>}</If>
                </PanelAction>
                <If when={groupOpen(members()) || members().includes(props.fullscreen() ?? "")}>
                  <Each of={members()} key={(key) => key}>{renderItem}</Each>
                </If>
              </View>}
            </If>
          </View>;
        }}
      </List>
    </View>
  );
  return (
    <View class="flex-1 gap-2">
      {transcript()}
      <If when={pinnedPrompt()}>{(prompt) =>
        <View class="absolute items-end" style={{ pointerEvents: "box-none", top: 4,
          left: Math.max(props.columnInset, props.titleInsets.left),
          right: Math.max(props.columnInset, props.titleInsets.right) }}>
          <PanelAction testID="chat-pinned-prompt" glass={chatGlass}
            class={`max-w-full h-8 rounded-full px-3 ${chatGlass()
              ? "border-transparent hover:bg-primary/10 active:bg-primary/20" : "bg-background/85 hover:bg-background"}`}
            accessibilityLabel={t("chat_controls.jump_to_message") + " · " + prompt().text}
            onPress={() => jumpToPrompt(props.keys(), prompt().key, props.topInset, interrupt,
              target => list?.scrollToIndex(target))}>
            <Text class="truncate text-sm text-foreground">{prompt().text}</Text>
          </PanelAction>
        </View>
      }</If>
      <If when={!following() && props.canJump()}>
        <View class="self-end" style={props.dockHeight ? { position: "absolute", bottom: props.dockHeight + jumpGap, right: props.columnInset } : undefined}
          onLayout={({ bounds }) => {
            jumpHeight = bounds.size.height;
            keepEditorVisible();
          }}>
          <PanelAction onPress={jump} icon glass={chatGlass} testID="chat-bottom"
            class={`self-end size-9 rounded-full ${chatGlass() ? "border-transparent" : "bg-(--float)"}`}
            accessibilityLabel={t("chat.panel.jump_bottom")} accessibilityDescription={unread()} accessibilityLiveRegion="polite" tooltip={jumpHint()}>
            <Canvas testID="chat-bottom-arrow" class="size-5 shrink-0" accessibilityElementsHidden draw={cx => {
              cx.strokeStyle = token("foreground");
              cx.lineWidth = 1.5;
              cx.lineCap = cx.lineJoin = "round";
              cx.stroke(new Path2D("M10 3v14M4 11l6 6 6-6"));
            }} />
          </PanelAction>
        </View>
      </If>
    </View>
  );
}
