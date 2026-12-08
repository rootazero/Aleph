import { cleanup, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { Radio, RadioGroup, Slider } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_PAGE_BODY, PanelAction, PanelHeader, PanelInput, PanelListDetail, PanelStatus } from "../shell/panelLook";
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

function TraceEntry(props: { entry(): TraceRow; selected?: boolean; label: string; onPress: () => void; buttonRef?: (ref: ViewRef) => void }) {
  const row = () => props.entry().row;
  return <NavigationRow label={props.label} selected={props.selected} onPress={props.onPress} buttonRef={props.buttonRef}
    class="items-start p-3">
    <View class="min-w-0 flex-1 flex-row items-start gap-2">
      <View class={`mt-1.5 size-2 shrink-0 rounded-full ${statusTone(row().status)}`} />
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-muted-foreground">{row().kind.replaceAll("_", " ")} · {row().status.replaceAll("_", " ")}</Text>
        <Text class="font-mono text-foreground">{row().content}</Text>
      </View>
      <If when={row().duration_ms !== undefined}><Text class="shrink-0 text-muted-foreground">{row().duration_ms}ms</Text></If>
      <Text class="shrink-0 text-muted-foreground">{props.entry().step}</Text>
    </View>
  </NavigationRow>;
}

function TraceDetails(props: { entry: () => TraceRow; t: (en: string, zh: string) => string }) {
  const { entry, t } = props;
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-3 p-4">
    <Text class="text-lg font-semibold text-foreground">{entry().row.kind.replaceAll("_", " ")}</Text>
    <Text class="text-muted-foreground">{t("Status", "状态")} · {entry().row.status.replaceAll("_", " ")}</Text>
    <Text class="font-mono text-foreground">{entry().row.content}</Text>
    <Text class="text-muted-foreground">{t("Step", "步骤")} · {entry().step}</Text>
    <If when={entry().row.duration_ms !== undefined}>
      <Text class="text-muted-foreground">{t("Duration", "耗时")} · {entry().row.duration_ms}ms</Text>
    </If>
    <If when={entry().run}>
      <Text class="text-muted-foreground">Run ID · {entry().run}</Text>
    </If>
  </View></Scroll>;
}

export function AgentTrace(props: { sdk: PanelSdk; contextAgentId?: string; chinese?: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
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
    <PanelHeader title={t("Agent Trace", "Agent 追踪")} />
    <View class={PANEL_PAGE_BODY}>
      <If when={props.contextAgentId}>
        {(agent) => <View class="gap-1">
          <Text class="text-foreground">{t("Agent", "Agent")} · {agent()}</Text>
          <Text class="text-muted-foreground">{t("Live trace shows every agent event visible to this connection.", "实时追踪显示此连接可见的所有 Agent 事件。")}</Text>
          <Text class="text-muted-foreground">{t(`Enter a task ID to replay recorded steps for ${agent()}. Trace history covers all agents visible to operators.`, `输入任务 ID 回放 ${agent()} 的记录步骤。追踪历史涵盖操作员可见的所有 Agent。`)}</Text>
        </View>}
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction onPress={showLive}><Text>{t("Live trace", "实时追踪")}</Text></PanelAction>
        <If when={mode() === "live"}><PanelAction onPress={clearLive} disabled={live().length === 0}><Text>{t("Clear live trace", "清空实时追踪")}</Text></PanelAction></If>
        <If when={!directoryOpen()}>
          <PanelAction onPress={browseHistory}><Text>{t("Browse trace history", "浏览追踪历史")}</Text></PanelAction>
        </If>
        <If when={directoryOpen()}><PanelAction onPress={closeHistory}><Text>{t("Close trace history", "关闭追踪历史")}</Text></PanelAction></If>
        <PanelInput value={task()} onChange={({ value }) => task.set(value)} accessibilityLabel={t("Trace task ID", "追踪任务 ID")} placeholder={t("Task ID", "任务 ID")} />
        <PanelAction disabled={!task().trim() || loading()} onPress={() => void loadReplay()}><Text>{t("Load replay", "加载回放")}</Text></PanelAction>
      </View>
      <If when={!directoryOpen() && mode() === "live"}>
        <If when={interrupted()}><PanelStatus message={t("Live trace was interrupted. Replay can recover recorded steps.", "实时追踪已中断。可通过回放恢复记录步骤。")} /></If>
        <If when={live().length === 0}><PanelStatus message={t("Waiting for agent trace events…", "正在等待 Agent 追踪事件…")} /></If>
        <PanelListDetail id="agent-trace" selected={() => detailEntry() !== undefined} detailLabel={t("Trace event details", "追踪事件详情")}
          backLabel={t("Back to trace", "返回追踪列表")} back={backToList}
          returnFocus={() => selectedButton?.focus()}
          list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2">
            <Each of={live()} key={(entry) => JSON.stringify([entry.run, entry.step])}>{(entry) => {
              const key = `live:${entry().run}:${entry().step}`;
              const label = t(`Trace event ${entry().step}: ${entry().row.kind}, ${entry().row.status}`, `追踪事件 ${entry().step}：${entry().row.kind}，${entry().row.status}`);
              let button: ViewRef | undefined;
              return <TraceEntry entry={entry} label={label} selected={selected() === key} onPress={() => selectRow(key, button)}
                buttonRef={(ref) => { button = ref; }} />;
            }}</Each>
          </View></Scroll>}
          detail={() => <If when={detailEntry()}>{(entry) => <TraceDetails entry={entry} t={t} />}</If>} />
      </If>
      <If when={directoryOpen() || mode() === "replay"}>
        <If when={directoryOpen()}>
          <PanelListDetail id="agent-trace" selected={() => selected() !== null && directoryRow() !== undefined}
            detailLabel={t("Trace task details", "追踪任务详情")} backLabel={t("Back to trace", "返回追踪列表")}
            back={backToList} returnFocus={() => selectedButton?.focus()}
            list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-1">
              <If when={directoryError()}>{(failure) => <PanelStatus error message={failure() === "denied"
                ? t("Trace history requires operator access.", "追踪历史需要操作员权限。")
                : t("Trace history could not be loaded.", "无法加载追踪历史。")} />}</If>
              <If when={directoryError() === null && !directoryLoading() && directory().length === 0}>
                <PanelStatus message={t("No recorded traces.", "没有已记录的追踪。")} />
              </If>
              <Each of={directory()} key={(record) => record.task_id}>{(record) => {
                const key = `directory:${record().task_id}`;
                const label = t(`Trace task ${record().task_id}, ${record().status}, ${record().event_count} events`, `追踪任务 ${record().task_id}，${record().status}，${record().event_count} 个事件`);
                let button: ViewRef | undefined;
                return <NavigationRow label={label} selected={selected() === key} onPress={() => selectRow(key, button)}
                  buttonRef={(ref) => { button = ref; }} class="items-start p-3">
                  <View class="min-w-0 flex-1 gap-1">
                    <Text class="font-mono text-sm text-foreground">{record().task_id}</Text>
                    <Text class="text-muted-foreground">{record().status} · {new Date(record().last_timestamp * 1000).toLocaleString()}</Text>
                    <Text class="text-muted-foreground">{t(`${record().event_count} events`, `${record().event_count} 个事件`)}</Text>
                  </View>
                </NavigationRow>;
              }}</Each>
              <If when={directoryLoading()}><PanelStatus message={t("Loading trace history…", "正在加载追踪历史…")} /></If>
              <If when={directoryError() === "unavailable" && directory().length === 0}>
                <PanelAction onPress={() => void fetchDirectory()}><Text>{t("Retry trace history", "重试追踪历史")}</Text></PanelAction>
              </If>
              <If when={nextCursor() !== null && directoryError() !== "denied"}>
                <PanelAction disabled={directoryLoading()} onPress={() => void fetchDirectory(true)}><Text>{t("Load older traces", "加载更早追踪")}</Text></PanelAction>
              </If>
            </View></Scroll>}
            detail={() => {
              const record = directoryRow();
              if (!record) return <></>;
              return <View class="gap-3 p-4">
                <Text class="text-lg font-semibold text-foreground">{record.task_id}</Text>
                <Text class="text-muted-foreground">{t("Status", "状态")} · {record.status}</Text>
                <Text class="text-muted-foreground">{t("Last event", "最近事件")} · {new Date(record.last_timestamp * 1000).toLocaleString()}</Text>
                <Text class="text-muted-foreground">{t("Events", "事件数")} · {record.event_count}</Text>
                <PanelAction onPress={() => void loadReplay(record.task_id)}><Text>{t("Load this trace", "加载此追踪")}</Text></PanelAction>
              </View>;
            }} />
        </If>
        <If when={!directoryOpen()}>
          <If when={loading()}><PanelStatus message={t("Loading trace…", "正在加载追踪…")} /></If>
          <If when={error()}>{(failure) => <PanelStatus error message={failure() === "denied"
            ? t("Trace replay requires operator access.", "追踪回放需要操作员权限。")
            : t("This trace could not be loaded.", "无法加载此追踪。")} />}</If>
          <If when={!loading() && !error() && replay().length === 0}><PanelStatus message={t("No displayable trace steps.", "没有可显示的追踪步骤。")} /></If>
          <If when={replay().length > 0}>
            <View class="gap-2">
              <View class="flex-row flex-wrap items-center gap-2">
                <PanelAction disabled={cursor() === 0} onPress={() => seek(cursor() - 1)}><Text>{t("Previous step", "上一步")}</Text></PanelAction>
                <PanelAction disabled={replay().length < 2} onPress={() => playing() ? pause() : play()}>
                  <Text>{playing() ? t("Pause replay", "暂停回放") : t("Play replay", "播放回放")}</Text>
                </PanelAction>
                <PanelAction disabled={cursor() === replay().length - 1} onPress={() => seek(cursor() + 1)}><Text>{t("Next step", "下一步")}</Text></PanelAction>
                <Text class="text-muted-foreground">{t(`Step ${cursor() + 1} of ${replay().length}`, `第 ${cursor() + 1} 步，共 ${replay().length} 步`)}</Text>
              </View>
              <Slider accessibilityLabel={t("Trace replay step", "追踪回放步骤")} value={cursor()} min={0} max={Math.max(1, replay().length - 1)}
                disabled={replay().length < 2} trackClass="h-6 justify-center" indicatorClass="h-1.5 rounded-full bg-muted"
                rangeClass="rounded-full bg-primary" thumbClass="size-4 rounded-full border border-border bg-background"
                onChange={({ value }) => { if (typeof value === "number") seek(value); }} />
              <RadioGroup class="flex-row flex-wrap gap-2" accessibilityLabel={t("Replay speed", "回放速度")}>
                <Each of={SPEEDS} key={(value) => value}>{(value) => <Radio checked={speed() === value()} accessibilityLabel={`${value()}×`} onChange={({ checked }) => {
                  if (!checked) return;
                  speed.set(value());
                  if (playing()) play();
                }}><Text>{value()}×</Text></Radio>}</Each>
              </RadioGroup>
            </View>
            <PanelListDetail id="agent-trace" selected={() => selected() !== null && detailEntry() !== undefined}
              detailLabel={t("Trace event details", "追踪事件详情")} backLabel={t("Back to trace", "返回追踪列表")}
              back={backToList} returnFocus={() => selectedButton?.focus()}
              list={() => <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2">
                <Each of={replay().slice(0, cursor() + 1)} key={(entry) => entry.step}>{(entry) => {
                  const key = `replay:${entry().step}`;
                  const label = t(`Replay step ${entry().step}: ${entry().row.kind}, ${entry().row.status}`, `回放步骤 ${entry().step}：${entry().row.kind}，${entry().row.status}`);
                  let button: ViewRef | undefined;
                  return <TraceEntry entry={entry} label={label} selected={selected() === key} onPress={() => selectRow(key, button)}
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
