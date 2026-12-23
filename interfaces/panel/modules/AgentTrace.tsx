import type { Translator } from "../i18n";
import { cleanup, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  PANEL_PAGE_BODY, NavigationRow, PanelAction, PanelHeader, PanelInput, PanelListDetail, PanelRadio, PanelRadioGroup,
  PanelSlider, PanelStatus
} from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";

type TraceRow = {
  step: number;
  row: { kind: string; content: string; status: string; duration_ms?: number };
  run?: string;
};
type LiveRow = TraceRow & { run: string };
type TraceEvent = { run_id?: string; seq?: number; event?: unknown };
type TraceCursor = { last_timestamp: number; task_id: string };
type TraceRecord = {
  task_id: string;
  status: string;
  last_timestamp: number;
  event_count: number;
};
type TracePage = { traces: TraceRecord[]; next_cursor: TraceCursor | null };
type TraceReadError = "denied" | "unavailable";
const LIVE_ROWS = 500;
const PAGE_SIZE = 50;
const SPEEDS = [0.5, 1, 2, 4, 8];

function statusTone(status: string) {
  if (status === "success") return "bg-green-500";
  if (status === "failed") return "bg-destructive";
  if (status === "in_progress") return "bg-blue-500";
  return "bg-muted-foreground";
}

function TraceEntry(props: { t: Translator; entry(): TraceRow; selected?: boolean; label: string; onPress: () => void; buttonRef?: (ref: ViewRef) => void }) {
  const row = () => props.entry().row;
  return <NavigationRow label={props.label} selected={props.selected} onPress={props.onPress} buttonRef={props.buttonRef}
    class="items-start p-3">
    <View class="min-w-0 flex-1 flex-row items-start gap-2">
      <View class={`mt-1.5 size-2 shrink-0 rounded-full ${statusTone(row().status)}`} />
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-muted-foreground">{row().kind.replaceAll("_", " ")} · {row().status.replaceAll("_", " ")}</Text>
        <Text class="font-mono text-foreground">{row().content}</Text>
      </View>
      <If when={row().duration_ms !== undefined}><Text class="shrink-0 text-muted-foreground">{props.t("agents.panel.elapsed_ms", { duration: String(row().duration_ms) })}</Text></If>
      <Text class="shrink-0 text-muted-foreground">{props.entry().step}</Text>
    </View>
  </NavigationRow>;
}

function TraceDetails(props: { entry: () => TraceRow; t: Translator }) {
  const { entry, t } = props;
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
    <Text class="text-lg font-semibold text-foreground">{entry().row.kind.replaceAll("_", " ")}</Text>
    <Text class="text-muted-foreground">{t("agents.panel.trace_status")} · {entry().row.status.replaceAll("_", " ")}</Text>
    <Text class="font-mono text-foreground">{entry().row.content}</Text>
    <Text class="text-muted-foreground">{t("agents.panel.trace_step")} · {entry().step}</Text>
    <If when={entry().row.duration_ms !== undefined}>
      <Text class="text-muted-foreground">{t("agents.panel.trace_duration")} · {props.t("agents.panel.elapsed_ms", { duration: String(entry().row.duration_ms) })}</Text>
    </If>
    <If when={entry().run}>
      <Text class="text-muted-foreground">{props.t("agents.panel.run_id", { id: String(entry().run) })}</Text>
    </If>
  </View></Scroll>;
}

export function AgentTrace(props: { sdk: PanelSdk; contextAgentId?: string; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const mode = signal<"live" | "replay">("live");
  const live = signal<LiveRow[]>([]);
  const interrupted = signal(false);
  const task = signal("");
  const replay = signal<TraceRow[]>([]);
  const cursor = signal(0);
  const speed = signal(1);
  const playing = signal(false);
  const loading = signal(false);
  const error = signal<TraceReadError | null>(null);
  const selected = signal<string | null>(null);
  const directoryOpen = signal(false);
  const directory = signal<TraceRecord[]>([]);
  const nextCursor = signal<TraceCursor | null>(null);
  const directoryLoading = signal(false);
  const directoryError = signal<TraceReadError | null>(null);
  let request = 0;
  let directoryRequest = 0;
  let timer: ReturnType<typeof setInterval> | undefined;
  let selectedButton: ViewRef | undefined;

  function pause() {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    playing.set(false);
  }

  function moveCursor(step: number) {
    cursor.set(Math.max(0, Math.min(step, replay().length - 1)));
    if (selected() && !detailEntry()) selected.set(null);
  }

  function seek(step: number) {
    pause();
    moveCursor(step);
  }

  function play() {
    if (replay().length < 2) return;
    pause();
    if (cursor() === replay().length - 1) moveCursor(0);
    playing.set(true);
    timer = setInterval(() => {
      cursor.set(cursor() + 1);
      if (cursor() >= replay().length - 1) pause();
    }, 500 / speed());
  }

  function showLive() {
    request += 1;
    directoryRequest += 1;
    pause();
    loading.set(false);
    directoryLoading.set(false);
    error.set(null);
    replay.set([]);
    selected.set(null);
    directoryOpen.set(false);
    mode.set("live");
  }

  function clearLive() {
    live.set([]);
    if (!directoryOpen()) selected.set(null);
  }

  async function loadReplay(taskId = task().trim()) {
    if (!taskId || !sdk.active()) return;
    closeHistory();
    const current = ++request;
    pause();
    mode.set("replay");
    task.set(taskId);
    loading.set(true);
    error.set(null);
    replay.set([]);
    selected.set(null);
    try {
      const result = await sdk.invoke("trace.get", { task_id: taskId }) as { traces?: unknown };
      if (current !== request || mode() !== "replay" || !sdk.active()) return;
      const rows = PanelModel.traceRows(result.traces) as TraceRow[] | null;
      if (!rows) throw new Error("Invalid trace replay");
      replay.set(rows);
      cursor.set(Math.max(0, rows.length - 1));
    } catch (failure) {
      if (current !== request || mode() !== "replay" || !sdk.active()) return;
      error.set(failure instanceof RpcError && failure.code === -32000 ? "denied" : "unavailable");
    } finally {
      if (current === request && sdk.active()) loading.set(false);
    }
  }

  async function fetchDirectory(older = false) {
    if (!sdk.active() || directoryLoading() || (older && !nextCursor())) return;
    const current = ++directoryRequest;
    const before = older ? nextCursor() : null;
    directoryLoading.set(true);
    directoryError.set(null);
    try {
      const result = await sdk.invoke("trace.list", {
        limit: PAGE_SIZE,
        ...(before ? { before } : {}),
      }) as Partial<TracePage>;
      if (current !== directoryRequest || !directoryOpen() || !sdk.active()) return;
      const next = result.next_cursor;
      if (!Array.isArray(result.traces) || !(next === null || (next &&
        typeof next.task_id === "string" && Number.isFinite(next.last_timestamp)))) {
        throw new Error("Invalid trace directory");
      }
      const existing = older ? directory() : [];
      const records = new Map(existing.map((row) => [row.task_id, row]));
      for (const row of result.traces) {
        if (row && typeof row.task_id === "string" && typeof row.status === "string" &&
          Number.isFinite(row.last_timestamp) && Number.isFinite(row.event_count) && !records.has(row.task_id)) {
          records.set(row.task_id, row);
        }
      }
      directory.set([...records.values()]);
      nextCursor.set(next);
    } catch (failure) {
      if (current !== directoryRequest || !directoryOpen() || !sdk.active()) return;
      directoryError.set(failure instanceof RpcError && failure.code === -32000 ? "denied" : "unavailable");
    } finally {
      if (current === directoryRequest && sdk.active()) directoryLoading.set(false);
    }
  }

  function browseHistory() {
    request += 1;
    directoryRequest += 1;
    pause();
    loading.set(false);
    directoryLoading.set(false);
    selected.set(null);
    directoryOpen.set(true);
    directory.set([]);
    nextCursor.set(null);
    void fetchDirectory();
  }

  function closeHistory() {
    directoryRequest += 1;
    directoryOpen.set(false);
    directoryLoading.set(false);
    selected.set(null);
  }

  function detailEntry(): TraceRow | undefined {
    const key = selected();
    if (!key) return;
    if (mode() === "live") return live().find((entry) => `live:${entry.run}:${entry.step}` === key);
    return replay().find((entry, index) => index <= cursor() && `replay:${entry.step}` === key);
  }

  const stopTrace = sdk.on("stream.agent_trace", ({ topic, data }) => {
    if (topic !== "stream.agent_trace" || !data || typeof data !== "object") return;
    const { run_id: run, seq: step, event } = data as TraceEvent;
    if (typeof run !== "string" || !run || typeof step !== "number" || !Number.isSafeInteger(step) || step < 0) return;
    const row = (PanelModel.traceRows([{ step, event }]) as TraceRow[] | null)?.[0];
    const rows = live();
    if (!row || rows.some((entry) => entry.run === run && entry.step === step)) return;
    live.set([...rows.slice(1 - LIVE_ROWS), { ...row, run }]);
    if (mode() === "live" && !directoryOpen() && selected() && !detailEntry()) selected.set(null);
  });
  const stopGaps = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") interrupted.set(true);
  });

  cleanup(() => {
    request += 1;
    directoryRequest += 1;
    pause();
    stopTrace();
    stopGaps();
  });

  function selectRow(key: string, button?: ViewRef) {
    selectedButton = button;
    selected.set(selected() === key ? null : key);
  }

  const backToList = () => selected.set(null);
  const directoryRow = () => directory().find((row) => `directory:${row.task_id}` === selected());

  return <>
    <PanelHeader title={t("agents.panel.trace_agent_trace")} />
    <View class={PANEL_PAGE_BODY}>
      <If when={props.contextAgentId}>
        {(agent) => <View class="gap-1">
          <Text class="text-foreground">{t("agents.panel.trace_agent")} · {agent()}</Text>
          <Text class="text-muted-foreground">{t("agents.panel.trace_live_trace_shows_every_agent_event")}</Text>
          <Text class="text-muted-foreground">{t("agents.panel.trace_enter_a_task_id_to_replay", { agent: String(agent()) })}</Text>
        </View>}
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction onPress={showLive} label={t("agents.panel.trace_live_trace")} />
        <If when={mode() === "live"}>
          <PanelAction tone="quiet" onPress={clearLive} disabled={live().length === 0} label={t("agents.panel.trace_clear_live_trace")} />
        </If>
        <If when={!directoryOpen()}>
          <PanelAction onPress={browseHistory} label={t("agents.panel.trace_browse_trace_history")} />
        </If>
        <If when={directoryOpen()}><PanelAction onPress={closeHistory} label={t("agents.panel.trace_close_trace_history")} /></If>
        <PanelInput value={task()} onChange={({ value }) => task.set(value)} accessibilityLabel={t("agents.panel.trace_trace_task_id")} placeholder={t("agents.panel.trace_task_id")} />
        <PanelAction disabled={!task().trim() || loading()} onPress={() => void loadReplay()} label={t("agents.panel.trace_load_replay")} />
      </View>
      <If when={!directoryOpen() && mode() === "live"}>
        <If when={interrupted()}><PanelStatus message={t("agents.panel.trace_live_trace_was_interrupted_replay_can")} /></If>
        <If when={live().length === 0}><PanelStatus message={t("agents.panel.trace_waiting_for_agent_trace_events")} /></If>
        <PanelListDetail id="agent-trace" selected={() => detailEntry() !== undefined} detailLabel={t("agents.panel.trace_trace_event_details")}
          backLabel={t("agents.panel.trace_back_to_trace")} back={backToList}
          returnFocus={() => selectedButton?.focus()}
          list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2">
            <Each of={live()} key={(entry) => JSON.stringify([entry.run, entry.step])}>{(entry) => {
              const key = `live:${entry().run}:${entry().step}`;
              const label = () => t("agents.panel.trace_trace_event_step_kind_status", { step: String(entry().step), kind: String(entry().row.kind), status: String(entry().row.status) });
              let button: ViewRef | undefined;
              return <TraceEntry t={t} entry={entry} label={label()} selected={selected() === key} onPress={() => selectRow(key, button)}
                buttonRef={(ref) => { button = ref; }} />;
            }}</Each>
          </View></Scroll>}
          detail={() => <If when={detailEntry()}>{(entry) => <TraceDetails entry={entry} t={t} />}</If>} />
      </If>
      <If when={directoryOpen() || mode() === "replay"}>
        <If when={directoryOpen()}>
          <PanelListDetail id="agent-trace" selected={() => selected() !== null && directoryRow() !== undefined}
            detailLabel={t("agents.panel.trace_trace_task_details")} backLabel={t("agents.panel.trace_back_to_trace")}
            back={backToList} returnFocus={() => selectedButton?.focus()}
            list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-1">
              <If when={directoryError()}>{(failure) => <PanelStatus error message={failure() === "denied"
                ? t("agents.panel.trace_trace_history_requires_operator_access")
                : t("agents.panel.trace_trace_history_could_not_be_loaded")} />}</If>
              <If when={directoryError() === null && !directoryLoading() && directory().length === 0}>
                <PanelStatus message={t("agents.panel.trace_no_recorded_traces")} />
              </If>
              <Each of={directory()} key={(record) => record.task_id}>{(record) => {
                const key = `directory:${record().task_id}`;
                const label = () => t("agents.panel.trace_trace_task_task_id_status_event", { task_id: String(record().task_id), status: String(record().status), event_count: record().event_count });
                let button: ViewRef | undefined;
                return <NavigationRow label={label()} selected={selected() === key} onPress={() => selectRow(key, button)}
                  buttonRef={(ref) => { button = ref; }} class="items-start p-3">
                  <View class="min-w-0 flex-1 gap-1">
                    <Text class="font-mono text-sm text-foreground">{record().task_id}</Text>
                    <Text class="text-muted-foreground">{record().status} · {new Date(record().last_timestamp * 1000).toLocaleString()}</Text>
                    <Text class="text-muted-foreground">{t("agents.panel.trace_event_count_events", { event_count: record().event_count })}</Text>
                  </View>
                </NavigationRow>;
              }}</Each>
              <If when={directoryLoading()}><PanelStatus message={t("agents.panel.trace_loading_trace_history")} /></If>
              <If when={directoryError() === "unavailable" && directory().length === 0}>
                <PanelAction onPress={() => void fetchDirectory()} label={t("agents.panel.trace_retry_trace_history")} />
              </If>
              <If when={nextCursor() !== null && directoryError() !== "denied"}>
                <PanelAction disabled={directoryLoading()} onPress={() => void fetchDirectory(true)} label={t("agents.panel.trace_load_older_traces")} />
              </If>
            </View></Scroll>}
            detail={() => {
              const record = directoryRow();
              if (!record) return <></>;
              return <View class="gap-3 p-4">
                <Text class="text-lg font-semibold text-foreground">{record.task_id}</Text>
                <Text class="text-muted-foreground">{t("agents.panel.trace_status")} · {record.status}</Text>
                <Text class="text-muted-foreground">{t("agents.panel.trace_last_event")} · {new Date(record.last_timestamp * 1000).toLocaleString()}</Text>
                <Text class="text-muted-foreground">{t("agents.panel.trace_events")} · {record.event_count}</Text>
                <PanelAction tone="primary" class="self-start" onPress={() => void loadReplay(record.task_id)} label={t("agents.panel.trace_load_this_trace")} />
              </View>;
            }} />
        </If>
        <If when={!directoryOpen()}>
          <If when={loading()}><PanelStatus message={t("agents.panel.trace_loading_trace")} /></If>
          <If when={error()}>{(failure) => <PanelStatus error message={failure() === "denied"
            ? t("agents.panel.trace_trace_replay_requires_operator_access")
            : t("agents.panel.trace_this_trace_could_not_be_loaded")} />}</If>
          <If when={!loading() && !error() && replay().length === 0}><PanelStatus message={t("agents.panel.trace_no_displayable_trace_steps")} /></If>
          <If when={replay().length > 0}>
            <View class="gap-2">
              <View class="flex-row flex-wrap items-center gap-2">
                <PanelAction disabled={cursor() === 0} onPress={() => seek(cursor() - 1)} label={t("agents.panel.trace_previous_step")} />
                <PanelAction disabled={replay().length < 2} onPress={() => playing() ? pause() : play()}
                  label={playing() ? t("agents.panel.trace_pause_replay") : t("agents.panel.trace_play_replay")} />
                <PanelAction disabled={cursor() === replay().length - 1} onPress={() => seek(cursor() + 1)} label={t("agents.panel.trace_next_step")} />
                <Text class="text-sm tabular-nums text-muted-foreground">{t("agents.panel.trace_step_value1_of_length", { value1: String(cursor() + 1), length: String(replay().length) })}</Text>
              </View>
              {/* The visible step counter above is 1-based; the slider shows the same number. */}
              <PanelSlider label={t("agents.panel.trace_trace_replay_step")} value={cursor()} min={0} max={Math.max(1, replay().length - 1)}
                step={1} disabled={replay().length < 2} format={(value) => String(value + 1)} change={seek} />
              <PanelRadioGroup label={t("agents.panel.trace_replay_speed")} axis="horizontal">
                <Each of={SPEEDS} key={(value) => value}>{(value) => <PanelRadio label={`${value()}×`} checked={speed() === value()}
                  choose={() => {
                    speed.set(value());
                    if (playing()) play();
                  }} />}</Each>
              </PanelRadioGroup>
            </View>
            <PanelListDetail id="agent-trace" selected={() => selected() !== null && detailEntry() !== undefined}
              detailLabel={t("agents.panel.trace_trace_event_details")} backLabel={t("agents.panel.trace_back_to_trace")}
              back={backToList} returnFocus={() => selectedButton?.focus()}
              list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2">
                <Each of={replay().slice(0, cursor() + 1)} key={(entry) => entry.step}>{(entry) => {
                  const key = `replay:${entry().step}`;
                  const label = () => t("agents.panel.trace_replay_step_step_kind_status", { step: String(entry().step), kind: String(entry().row.kind), status: String(entry().row.status) });
                  let button: ViewRef | undefined;
                  return <TraceEntry t={t} entry={entry} label={label()} selected={selected() === key} onPress={() => selectRow(key, button)}
                    buttonRef={(ref) => { button = ref; }} />;
                }}</Each>
              </View></Scroll>}
              detail={() => <If when={detailEntry()}>{(entry) => <TraceDetails entry={entry} t={t} />}</If>} />
          </If>
        </If>
      </If>
    </View>
  </>;
}
