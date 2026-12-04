import { cleanup, effect, keymap, List, reduceMotion, signal, Text, untracked, View, type ListRef, type ScrollEvent, type Signal, type ViewRef } from "nsh";
import { Button } from "nsh/base";
import type { ChatRow, Scrollback, ToolRow } from "../Chat";
import type { PanelSdk } from "../../shell/sdk";
import type { Change } from "./Diff";
import { MessageBody, type Diagram } from "./MessageBody";
import type { RevealPhase } from "./liveTextReveal";
import { outputReader } from "./output";
import { ToolCard } from "./ToolCard";
import { createTranscriptFollow } from "./transcriptFollow";
import { groupToolCalls } from "./toolGroups";

type Reader = ReturnType<typeof outputReader>;

function TranscriptItem(props: {
  row: () => ChatRow | undefined;
  reveal: () => RevealPhase;
  reader: (key: string) => Reader | undefined;
  diagram: (source: string) => Diagram;
  diff: (key: string, expanded: boolean) => Change[];
  fullscreen: () => string | null;
  bindLauncher: (key: string, ref?: ViewRef) => void;
  onToggle: (key: string) => void;
  onFullscreen: (key: string) => void;
  onThoughts: (run: string) => void;
}) {
  const body = () => {
    const row = props.row();
    return row?.kind === "text" ? row : null;
  };
  const tool = () => props.row() as ToolRow;
  const launcherRef = signal<ViewRef | undefined>(undefined);
  effect(() => {
    const row = props.row();
    const ref = launcherRef();
    if (row?.kind !== "tool" || !ref) return;
    untracked(() => props.bindLauncher(row.key, ref));
    cleanup(() => props.bindLauncher(row.key));
  });
  return (
    <If when={props.row()?.kind === "tool"} else={
      <If when={body()?.role === "notice"} else={
        <View class="gap-1 py-2">
          <Text class="text-muted-foreground">{body()?.role === "user" ? "You" : "Aleph"}</Text>
          <If when={body()?.role === "assistant"} else={<Text class="text-foreground">{body()?.text}</Text>}>
            <MessageBody text={body()?.text ?? ""} streaming={body()?.streaming ?? false} reveal={props.reveal()} layout={props.diagram} />
            <If when={body()?.settled_run_id}>
              {(run) => <Button class="self-start rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted"
                onPress={() => props.onThoughts(run())}><Text>Thought blocks</Text></Button>}
            </If>
          </If>
        </View>
      }>
        <Text class="border-t border-border py-2 text-muted-foreground">{body()?.text}</Text>
      </If>
    }>
      <ToolCard row={tool} reader={() => props.reader(tool().key)}
        diff={(expanded) => props.diff(tool().key, expanded)}
        focusedReader={() => props.fullscreen() === tool().key}
        bindFullscreen={(ref) => launcherRef.set(ref)}
        onToggle={() => props.onToggle(tool().key)} onFullscreen={() => props.onFullscreen(tool().key)} />
    </If>
  );
}

export function TranscriptList(props: {
  keys: () => string[];
  groupRevision: () => number;
  liveArrivals: () => number;
  followRequest: () => number;
  canJump: () => boolean;
  row: (key: string) => Signal<ChatRow> | undefined;
  session: () => string | null;
  revealPhase: (key: string) => RevealPhase;
  sdk: PanelSdk;
  fullscreen: () => string | null;
  setFullscreen: (key: string | null) => void;
  onThoughts: (run: string) => void;
  scrollback: () => Scrollback;
  loadingOlder: () => boolean;
  olderFailed: () => boolean;
  loadOlder: () => void;
  reloadLatest: () => void;
  canLoadOlder: () => boolean;
  diagram: (source: string) => Diagram;
  diff: (key: string, expanded: boolean) => Change[];
}) {
  const open = signal(new Map<string, Reader>());
  const following = signal(true);
  const newRows = signal(0);
  const layout = signal(groupToolCalls([], () => undefined));
  const expanded = signal(new Set<string>());
  const launchers = new Map<string, ViewRef>();
  const groupOpen = (members: string[]) => members.some((key) => expanded().has(key));
  const toggleGroup = (members: string[]) => {
    const next = new Set(expanded());
    const close = groupOpen(members);
    for (const key of members) {
      if (close) next.delete(key);
      else next.add(key);
    }
    expanded.set(next);
  };
  effect(() => {
    const keys = props.keys();
    props.groupRevision();
    untracked(() => {
      const previous = layout();
      const next = groupToolCalls(keys, (key) => {
        const row = props.row(key)?.();
        return row?.kind === "tool" && row.groupable ? row.run_id : undefined;
      });
      const readers = open();
      const inherited = new Set(expanded());
      for (const members of next.groups.values()) {
        if (members.some((key) => previous.groups.has(key) || previous.anchor.has(key))) continue;
        if (members.some((key) => readers.has(key))) {
          for (const key of members) inherited.add(key);
        }
      }
      if (inherited.size !== expanded().size) expanded.set(inherited);
      layout.set(next);
    });
  });
  const groupStatus = (members: string[]) => {
    const counts = { pending: 0, running: 0, ok: 0, error: 0 };
    for (const key of members) {
      const row = props.row(key)?.();
      if (row?.kind === "tool") counts[row.status]++;
    }
    return [counts.error && `${counts.error} failed`, counts.pending && `${counts.pending} unknown`,
      counts.running && `${counts.running} running`].filter(Boolean).join(" · ");
  };
  let list: ListRef | undefined;
  let restoreFocus: string | null = null;
  let frame: number | undefined;
  let layoutFrame: number | undefined;
  let pendingTailLayout: { key: string; ref: ViewRef } | undefined;
  let layoutGeneration = 0;
  let allowResume = false;
  const follow = createTranscriptFollow((offset) => list?.scrollToOffset({ offset, animated: false }));
  const tail = () => layout().keys.at(-1);
  const animate = () => {
    if (frame !== undefined || !follow.following()) return;
    frame = requestAnimationFrame((now) => {
      frame = undefined;
      if (follow.frame(now)) animate();
    });
  };
  const stop = () => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    if (layoutFrame !== undefined) cancelAnimationFrame(layoutFrame);
    frame = layoutFrame = undefined;
    pendingTailLayout = undefined;
    ++layoutGeneration;
  };
  const interrupt = () => {
    allowResume = false;
    follow.interrupt();
    following.set(false);
    stop();
  };
  const jump = () => {
    stop();
    follow.resume();
    following.set(true);
    newRows.set(0);
    list?.scrollToEnd({ animated: false });
  };
  const observe = (event: ScrollEvent) => {
    follow.observe(event, allowResume);
    following.set(follow.following());
    if (follow.following()) {
      allowResume = false;
      newRows.set(0);
    } else stop();
  };
  const tailLayout = (key: string, ref: ViewRef | undefined) => {
    if (key !== tail() || !ref || !list || !follow.following() || props.fullscreen()) return;
    pendingTailLayout = { key, ref };
    if (layoutFrame !== undefined) return;
    layoutFrame = requestAnimationFrame(() => {
      layoutFrame = undefined;
      const layout = pendingTailLayout;
      pendingTailLayout = undefined;
      if (!layout || layout.key !== tail() || !list || !follow.following() || props.fullscreen()) return;
      if (reduceMotion() || props.revealPhase(layout.key) === "immediate") {
        jump();
        return;
      }
      const generation = ++layoutGeneration;
      void Promise.all([list.measure(), layout.ref.measure()]).then(([viewport, bottom]) => {
        if (generation !== layoutGeneration || layout.key !== tail() || !follow.following() || !viewport || !bottom) return;
        follow.measure(bottom.pagePosition.y + bottom.bounds.size.height - viewport.pagePosition.y - viewport.bounds.size.height);
        animate();
      });
    });
  };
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
        follow.reset();
        expanded.set(new Set());
        following.set(true);
        newRows.set(0);
        allowResume = false;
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
    if (props.canJump()) cleanup(keymap.bind("ctrl+end", jump, { when: "always", overFocused: true }));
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
  const position = (key: string) => {
    const index = layout().keys.indexOf(layout().anchor.get(key) ?? key);
    if (index >= 0) {
      interrupt();
      list?.scrollToIndex({ index, animated: false, viewPosition: 0 });
    }
  };
  const leaveFullscreen = () => {
    const key = props.fullscreen();
    if (!key) return;
    props.setFullscreen(null);
    const anchor = layout().anchor.get(key) ?? key;
    const group = layout().groups.get(anchor);
    const target = group && !groupOpen(group) ? `group/${anchor}` : key;
    const launcher = launchers.get(target);
    if (launcher) requestAnimationFrame(() => { if (launchers.get(target) === launcher && !props.fullscreen()) launcher.focus(); });
    else if (open().has(key) && props.keys().includes(key)) {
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
    const keys = new Set(props.keys());
    untracked(() => {
      for (const key of open().keys()) if (!keys.has(key)) close(key);
      const fullscreen = props.fullscreen();
      if (fullscreen && !keys.has(fullscreen)) leaveFullscreen();
    });
  });
  keymap.bind("escape", leaveFullscreen, { when: "always", passThrough: true });
  const renderItem = (key: () => string) => <TranscriptItem row={() => props.row(key())?.()}
    reveal={() => following() && !reduceMotion() ? props.revealPhase(key()) : "immediate"}
    reader={(call) => open().get(call)} diff={props.diff} diagram={props.diagram} fullscreen={props.fullscreen}
    bindLauncher={bindLauncher} onToggle={toggle} onFullscreen={toggleFullscreen} onThoughts={props.onThoughts} />;
  cleanup(() => {
    stop();
    for (const reader of open().values()) reader.reset();
  });

  return (
    <View class="flex-1 gap-2">
      <If when={props.fullscreen()}>
        <Button onPress={leaveFullscreen} class="self-start rounded border border-border px-2 py-1 hover:bg-muted focus-visible:bg-muted">
          <Text>Close reader</Text>
        </Button>
      </If>
      <If when={!props.fullscreen() && props.scrollback().scrollbackSupported}>
        <View class="h-10 flex-row items-center gap-2" testID="chat-scrollback">
          <If when={props.scrollback().needsLatest} else={
            <If when={props.scrollback().nextBefore} else={
              <Text class="text-muted-foreground">{props.scrollback().continuationUnavailable
                ? "More history exists, but Aleph cannot provide the next page."
                : "No earlier messages"}</Text>
            }>
              <Button onPress={props.loadOlder} disabled={props.loadingOlder() || !props.canLoadOlder()}
                class="rounded border border-border px-2 py-1 hover:bg-muted focus-visible:bg-muted disabled:opacity-40">
                <Text>{props.loadingOlder() ? "Loading older messages…" : props.olderFailed() ? "Retry older messages" : "Load older messages"}</Text>
              </Button>
              <If when={props.olderFailed()}><Text class="text-destructive">Older messages could not be loaded.</Text></If>
            </If>
          }>
            <Text class="text-muted-foreground">History changed. Reload the latest messages to continue.</Text>
            <Button onPress={props.reloadLatest} class="rounded border border-border px-2 py-1 hover:bg-muted focus-visible:bg-muted">
              <Text>Reload latest messages</Text>
            </Button>
          </If>
          <If when={props.scrollback().scrollbackReset && !props.scrollback().needsLatest}>
            <Text class="text-muted-foreground">History changed. Showing the latest messages.</Text>
          </If>
        </View>
      </If>
      {/* NSH only pins the oldest visible row at offset zero when start-loading
          is enabled. Keep network reads explicit: only the button fetches. */}
      <List testID="chat-transcript" ref={(ref) => { list = ref; }} each={layout().keys} keyExtractor={(key) => key}
        empty={<Text class="text-muted-foreground">No messages yet</Text>}
        onLoadMoreAtStart={() => undefined}
        initialScrollAtEnd maintainVisibleContentPosition={{}}
        onScroll={observe}
        onWheel={({ delta }) => {
          if (delta.y < 0) interrupt();
          else if (delta.y > 0) allowResume = true;
        }}
        onScrollDragStart={interrupt}
        onScrollDragEnd={() => { allowResume = true; }}
        class="flex-1">
        {(item) => {
          let ref: ViewRef | undefined;
          return <View ref={(node) => { ref = node; }} onLayout={() => tailLayout(item(), ref)}>
            <If when={layout().groups.get(item())} else={renderItem(item)}>
              {(members) => <View class="gap-1 py-1">
                <Button ref={(node) => bindLauncher(`group/${item()}`, node)}
                  testID={`chat-tool-group-${item()}`}
                  onPress={() => toggleGroup(members())}
                  class="self-start rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
                  <Text>{groupOpen(members()) ? "▾" : "▸"} Explored {members().length} calls</Text>
                  <If when={groupStatus(members())}>{(status) => <Text class="text-muted-foreground">{status()}</Text>}</If>
                </Button>
                <If when={groupOpen(members()) || members().includes(props.fullscreen() ?? "")}>
                  <Each of={members()} key={(key) => key}>{renderItem}</Each>
                </If>
              </View>}
            </If>
          </View>;
        }}
      </List>
      <If when={!following() && props.canJump()}>
        <Button onPress={jump}
          class="self-end flex-row items-center gap-2 rounded border border-border px-2 py-1 hover:bg-muted focus-visible:bg-muted">
          <Text>Jump to bottom</Text>
          <If when={newRows() > 0}><Text accessibilityLiveRegion="polite">{newRows()} new</Text></If>
          <Text class="text-muted-foreground">{keymap.label("ctrl+end")}</Text>
        </Button>
      </If>
    </View>
  );
}
