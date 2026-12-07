import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Radio, RadioGroup, Slider } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { PANEL_PAGE_BODY, PanelAction, PanelHeader, PanelInput } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";

type TraceRow = {
  step: number;
  row: { kind: string; content: string; status: string; duration_ms?: number };
};
type LiveRow = TraceRow & { run: string };
type TraceEvent = { run_id?: string; seq?: number; event?: unknown };
const LIVE_ROWS = 500;
const SPEEDS = [0.5, 1, 2, 4, 8];

function TraceEntry(props: { entry(): TraceRow }) {
  const row = () => props.entry().row;
  return (
    <View class="gap-1 rounded-md border border-border p-3">
      <Text class="text-muted-foreground">{row().kind.replaceAll("_", " ")} · {row().status.replaceAll("_", " ")}</Text>
      <Text class="text-foreground">{row().content}</Text>
      <If when={row().duration_ms !== undefined}><Text class="text-muted-foreground">{row().duration_ms} ms</Text></If>
    </View>
  );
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
  const error = signal<string | null>(null);
  let request = 0;
  let timer: ReturnType<typeof setInterval> | undefined;

  function pause() {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    playing.set(false);
  }

  function seek(step: number) {
    pause();
    cursor.set(Math.max(0, Math.min(step, replay().length - 1)));
  }

  function play() {
    if (replay().length < 2) return;
    pause();
    if (cursor() === replay().length - 1) cursor.set(0);
    playing.set(true);
    timer = setInterval(() => {
      cursor.set(cursor() + 1);
      if (cursor() >= replay().length - 1) pause();
    }, 500 / speed());
  }

  function showLive() {
    request += 1;
    pause();
    loading.set(false);
    error.set(null);
    replay.set([]);
    mode.set("live");
  }

  function clearLive() {
    live.set([]);
  }

  async function loadReplay() {
    const taskId = task().trim();
    if (!taskId || !sdk.active()) return;
    const current = ++request;
    pause();
    mode.set("replay");
    loading.set(true);
    error.set(null);
    replay.set([]);
    try {
      const result = await sdk.invoke("trace.get", { task_id: taskId }) as { traces?: unknown };
      if (current !== request || !sdk.active()) return;
      const rows = PanelModel.traceRows(result.traces) as TraceRow[] | null;
      if (!rows) throw new Error("Invalid trace replay");
      replay.set(rows);
      cursor.set(Math.max(0, rows.length - 1));
    } catch (failure) {
      if (current !== request || !sdk.active()) return;
      error.set(failure instanceof RpcError && failure.code === -32000
        ? "Trace replay requires operator access."
        : "This trace could not be loaded.");
    } finally {
      if (current === request && sdk.active()) loading.set(false);
    }
  }

  const stopTrace = sdk.on("stream.agent_trace", ({ topic, data }) => {
    if (topic !== "stream.agent_trace" || mode() !== "live" || !data || typeof data !== "object") return;
    const { run_id: run, seq: step, event } = data as TraceEvent;
    if (typeof run !== "string" || !run || typeof step !== "number" || !Number.isSafeInteger(step) || step < 0) return;
    const row = (PanelModel.traceRows([{ step, event }]) as TraceRow[] | null)?.[0];
    if (!row || live().some((entry) => entry.run === run && entry.step === step)) return;
    live.set([...live().slice(1 - LIVE_ROWS), { ...row, run }]);
  });
  const stopGaps = sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") interrupted.set(true);
  });

  cleanup(() => {
    request += 1;
    pause();
    stopTrace();
    stopGaps();
  });

  return <>
    <PanelHeader title={t("Agent Trace", "Agent 追踪")} />
    <View class={PANEL_PAGE_BODY}>
      <If when={props.contextAgentId}>
        {(agent) => <View class="gap-1">
          <Text class="text-foreground">{t("Agent", "Agent")} · {agent()}</Text>
          <Text class="text-muted-foreground">{t("Live trace shows every agent event visible to this connection.", "实时追踪显示此连接可见的所有 Agent 事件。")}</Text>
          <Text class="text-muted-foreground">{t(`Enter a task ID to replay recorded steps for ${agent()}.`, `输入任务 ID 回放 ${agent()} 的记录步骤。`)}</Text>
        </View>}
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction onPress={showLive}><Text>{t("Live trace", "实时追踪")}</Text></PanelAction>
        <If when={mode() === "live"}><PanelAction onPress={clearLive} disabled={live().length === 0}><Text>{t("Clear live trace", "清空实时追踪")}</Text></PanelAction></If>
        <PanelInput value={task()} onChange={({ value }) => task.set(value)} accessibilityLabel={t("Trace task ID", "追踪任务 ID")} placeholder={t("Task ID", "任务 ID")} />
        <PanelAction disabled={!task().trim() || loading()} onPress={() => void loadReplay()}><Text>{t("Load replay", "加载回放")}</Text></PanelAction>
      </View>
      <If when={mode() === "live"}>
        <If when={interrupted()}><Text class="text-muted-foreground">{t("Live trace was interrupted. Replay can recover recorded steps.", "实时追踪已中断。可通过回放恢复记录步骤。")}</Text></If>
        <If when={live().length === 0}><Text class="text-muted-foreground">{t("Waiting for agent trace events…", "正在等待 Agent 追踪事件…")}</Text></If>
        <Scroll class="flex-1" scrollbar>
          <View class="gap-2">
            <Each of={live()} key={(entry) => JSON.stringify([entry.run, entry.step])}>
              {(entry) => <TraceEntry entry={entry} />}
            </Each>
          </View>
        </Scroll>
      </If>
      <If when={mode() === "replay"}>
        <If when={loading()}><Text class="text-muted-foreground">{t("Loading trace…", "正在加载追踪…")}</Text></If>
        <If when={error()}>{(message) => <Text class="text-destructive">{t(message(), message() === "Trace replay requires operator access." ? "追踪回放需要操作员权限。" : "无法加载此追踪。")}</Text>}</If>
        <If when={!loading() && !error() && replay().length === 0}><Text class="text-muted-foreground">{t("No displayable trace steps.", "没有可显示的追踪步骤。")}</Text></If>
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
              <Each of={SPEEDS} key={(value) => value}>
                {(value) => <Radio checked={speed() === value()} accessibilityLabel={`${value()}×`} onChange={({ checked }) => {
                  if (!checked) return;
                  speed.set(value());
                  if (playing()) play();
                }}><Text>{value()}×</Text></Radio>}
              </Each>
            </RadioGroup>
          </View>
          <Scroll class="flex-1" scrollbar>
            <View class="gap-2">
              <Each of={replay().slice(0, cursor() + 1)} key={(entry) => entry.step}>
                {(entry) => <TraceEntry entry={entry} />}
              </Each>
            </View>
          </Scroll>
        </If>
      </If>
    </View>
  </>;
}
