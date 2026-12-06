import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { modelSettingsButton, modelSettingsCheck, modelSettingsIndicator, modelSettingsInput } from "./ModelSettingsLayout";
import { RpcError, type PanelSdk } from "./sdk";

// The Panel invokes the existing scoped Gateway contracts and displays their reports.

const DEFAULT_CORPUS = "main";
const TRACE_LIMIT = 10;
const DREAM_LIMIT = 20;
const CORRECTIONS_LIMIT = 25;

type Unknown = Record<string, unknown>;

type Stage = { name: string; duration_ms: number; input_count: number; output_count: number };
type TraceResult = { id: string; content: string; score: number };
type TraceReport = { query: string; stages: Stage[]; results: TraceResult[] };

type DreamGate = { type: string; reason: string | null; cooldown_remaining: number | null };
type DreamDecision = {
  strategy: string | null;
  rationale: string | null;
  gate: DreamGate | null;
  stages: string[];
  validation_passed: boolean | null;
};
type DreamEvolution = {
  outcome: string | null;
  baseline: number | null;
  candidate: number | null;
  best: number | null;
  merges_rejected: number | null;
};
type DreamRun = {
  id: string;
  namespace: string;
  pipeline_type: string;
  started_at: number | null;
  finished_at: number | null;
  duration_ms: number;
  synthesis_count: number;
  notes_consolidated: number;
  notes_woven: number;
  notes_archived: number;
  feedback_distilled: number;
  errors: string | null;
  evolution: DreamEvolution | null;
  decision: DreamDecision | null;
};
type DreamNamespace = {
  namespace: string;
  runs: number;
  last_started_at: number | null;
  last_pipeline_type: string | null;
  last_decision: DreamDecision | null;
};
type DreamDaemon = {
  enabled: boolean;
  missing_dependencies: string | null;
  within_window: boolean;
  user_active: boolean;
  idle_seconds: number;
  idle_threshold_seconds: number;
  window_start_local: string;
  window_end_local: string;
  is_running: boolean;
  max_duration_seconds: number;
};
type DreamLastRun = { run_at: number | null; status: string; duration_ms: number | null };
type DreamReport = {
  agent_id: string;
  daily: { date: string; content: string; source_memory_count: number; created_at: number | null }[];
  synthesis: { path: string; title: string; tags: string[]; updated_at: number | null }[];
  runs: DreamRun[];
  namespaces: DreamNamespace[];
  daemon: DreamDaemon | null;
  last_run: DreamLastRun | null;
};

type Correction = {
  id: string;
  content: string;
  severity: string;
  suggested_rule: string | null;
  status: string;
  created_at: number | null;
};
type CorrectionsReport = { corrections: Correction[] };

type SectionState<T> = {
  status: "idle" | "loading" | "ready" | "error";
  data: T | null;
  error: string | null;
};

function asRecord(value: unknown): Unknown | null {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Unknown) : null;
}

function asRows(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function asText(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function asFlag(value: unknown): boolean | null {
  return typeof value === "boolean" ? value : null;
}

function asStrings(value: unknown): string[] {
  return asRows(value).flatMap((entry) => {
    const item = asText(entry);
    return item === null ? [] : [item];
  });
}

// Unix seconds, rendered the way the Core surfaces them elsewhere: local
// wall-clock time down to the minute.
function formatTime(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds <= 0) return "—";
  const date = new Date(seconds * 1000);
  if (Number.isNaN(date.getTime())) return "—";
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function parseTrace(raw: unknown): TraceReport | null {
  const body = asRecord(raw);
  if (!body || !("results" in body)) return null;
  const trace = asRecord(body.trace);
  const stages: Stage[] = [];
  for (const entry of asRows(trace?.stages)) {
    const stage = asRecord(entry);
    if (!stage) continue;
    stages.push({
      name: asText(stage.name) ?? "",
      duration_ms: asNumber(stage.duration_ms) ?? 0,
      input_count: asNumber(stage.input_count) ?? 0,
      output_count: asNumber(stage.output_count) ?? 0,
    });
  }
  const results: TraceResult[] = [];
  for (const entry of asRows(body.results)) {
    const item = asRecord(entry);
    if (!item) continue;
    results.push({
      id: asText(item.id) ?? "",
      content: asText(item.content) ?? "",
      score: asNumber(item.score) ?? 0,
    });
  }
  return {
    query: asText(body.query) ?? asText(trace?.query) ?? "",
    stages,
    results,
  };
}

function parseDecision(raw: unknown): DreamDecision | null {
  const body = asRecord(raw);
  if (!body) return null;
  const gate = asRecord(body.gate);
  return {
    strategy: asText(body.strategy),
    rationale: asText(body.rationale),
    gate: gate
      ? {
        // The wire carries `type`; older payloads spelled it `kind`.
        type: asText(gate.type) ?? asText(gate.kind) ?? "",
        reason: asText(gate.reason),
        cooldown_remaining: asNumber(gate.cooldown_remaining),
      }
      : null,
    stages: asStrings(body.stages),
    validation_passed: asFlag(body.validation_passed),
  };
}

function parseEvolution(raw: unknown): DreamEvolution | null {
  const body = asRecord(raw);
  if (!body) return null;
  return {
    outcome: asText(body.outcome),
    baseline: asNumber(body.baseline),
    candidate: asNumber(body.candidate),
    best: asNumber(body.best),
    merges_rejected: asNumber(body.merges_rejected),
  };
}

function parseDream(raw: unknown): DreamReport | null {
  const body = asRecord(raw);
  if (!body) return null;
  if (!("daily" in body) && !("synthesis" in body) && !("runs" in body) && !("namespaces" in body)) return null;
  const daily: DreamReport["daily"] = [];
  for (const entry of asRows(body.daily)) {
    const item = asRecord(entry);
    if (!item) continue;
    daily.push({
      date: asText(item.date) ?? "",
      content: asText(item.content) ?? "",
      source_memory_count: asNumber(item.source_memory_count) ?? 0,
      created_at: asNumber(item.created_at),
    });
  }
  const synthesis: DreamReport["synthesis"] = [];
  for (const entry of asRows(body.synthesis)) {
    const item = asRecord(entry);
    if (!item) continue;
    synthesis.push({
      path: asText(item.path) ?? "",
      title: asText(item.title) ?? "",
      tags: asStrings(item.tags),
      updated_at: asNumber(item.updated_at),
    });
  }
  const runs: DreamRun[] = [];
  for (const entry of asRows(body.runs)) {
    const item = asRecord(entry);
    if (!item) continue;
    runs.push({
      id: asText(item.id) ?? "",
      namespace: asText(item.namespace) ?? "",
      pipeline_type: asText(item.pipeline_type) ?? "",
      started_at: asNumber(item.started_at),
      finished_at: asNumber(item.finished_at),
      duration_ms: asNumber(item.duration_ms) ?? 0,
      synthesis_count: asNumber(item.synthesis_count) ?? 0,
      notes_consolidated: asNumber(item.notes_consolidated) ?? 0,
      notes_woven: asNumber(item.notes_woven) ?? 0,
      notes_archived: asNumber(item.notes_archived) ?? 0,
      feedback_distilled: asNumber(item.feedback_distilled) ?? 0,
      errors: asText(item.errors),
      evolution: parseEvolution(item.evolution),
      decision: parseDecision(item.decision),
    });
  }
  const namespaces: DreamNamespace[] = [];
  for (const entry of asRows(body.namespaces)) {
    const item = asRecord(entry);
    if (!item) continue;
    namespaces.push({
      namespace: asText(item.namespace) ?? "",
      runs: asNumber(item.runs) ?? 0,
      last_started_at: asNumber(item.last_started_at),
      last_pipeline_type: asText(item.last_pipeline_type),
      last_decision: parseDecision(item.last_decision),
    });
  }
  const daemonBody = asRecord(body.daemon);
  const daemon: DreamDaemon | null = daemonBody
    ? {
      enabled: asFlag(daemonBody.enabled) ?? false,
      missing_dependencies: asText(daemonBody.missing_dependencies),
      within_window: asFlag(daemonBody.within_window) ?? false,
      user_active: asFlag(daemonBody.user_active) ?? false,
      idle_seconds: asNumber(daemonBody.idle_seconds) ?? 0,
      idle_threshold_seconds: asNumber(daemonBody.idle_threshold_seconds) ?? 0,
      window_start_local: asText(daemonBody.window_start_local) ?? "",
      window_end_local: asText(daemonBody.window_end_local) ?? "",
      is_running: asFlag(daemonBody.is_running) ?? false,
      max_duration_seconds: asNumber(daemonBody.max_duration_seconds) ?? 0,
    }
    : null;
  const lastRunBody = asRecord(body.last_run);
  const lastRun: DreamLastRun | null = lastRunBody
    ? {
      run_at: asNumber(lastRunBody.run_at),
      status: asText(lastRunBody.status) ?? "",
      duration_ms: asNumber(lastRunBody.duration_ms),
    }
    : null;
  return {
    agent_id: asText(body.agent_id) ?? "",
    daily,
    synthesis,
    runs,
    namespaces,
    daemon,
    last_run: lastRun,
  };
}

function parseCorrections(raw: unknown): CorrectionsReport | null {
  const body = asRecord(raw);
  if (!body || !("corrections" in body)) return null;
  const corrections: Correction[] = [];
  for (const entry of asRows(body.corrections)) {
    const item = asRecord(entry);
    if (!item) continue;
    corrections.push({
      id: asText(item.id) ?? "",
      content: asText(item.content) ?? "",
      severity: asText(item.severity) ?? "",
      suggested_rule: asText(item.suggested_rule),
      status: asText(item.status) ?? "",
      created_at: asNumber(item.created_at),
    });
  }
  return { corrections };
}

export function MemoryDiagnostics(props: { sdk: PanelSdk; chinese?: () => boolean; agentId?: string }) {
  const agentId = props.agentId;
  const scope = agentId ? { agent_id: agentId } : {};
  const text = (english: string, chinese: string) => props.chinese?.() ? chinese : english;

  const query = signal("");
  const includeDistilled = signal(true);
  // The corpus the panel reads: the Core default `main` until the user (or
  // the fallback) picks another exact corpus.
  const corpus = signal<string>(DEFAULT_CORPUS);
  const corpusChosen = signal(false);

  const traceOpen = signal(false);
  const dreamOpen = signal(false);
  const correctionsOpen = signal(false);

  const trace = signal<SectionState<TraceReport>>({ status: "idle", data: null, error: null });
  const dream = signal<SectionState<DreamReport>>({ status: "idle", data: null, error: null });
  const corpora = signal<DreamReport["namespaces"]>([]);
  const corrections = signal<SectionState<CorrectionsReport>>({ status: "idle", data: null, error: null });
  const expandedRuns = signal<string[]>([]);

  let disposed = false;
  let traceRequest = 0;
  let dreamRequest = 0;
  let correctionsRequest = 0;
  const active = () => !disposed && props.sdk.active();

  function failure(error: unknown): string {
    if (error instanceof RpcError) {
      if (error.code === -32000) {
        return text("This memory report is outside your Gateway permissions.", "当前网关权限无法查看这份记忆报告。");
      }
      return error.message || text("The Gateway refused the request.", "网关拒绝了该请求。");
    }
    if (error instanceof Error) return error.message;
    return text("The Gateway returned an unreadable memory report.", "网关返回的记忆报告无法读取。");
  }

  // Each section keeps its own request counter, so a reply that arrives after
  // a newer request — or after the panel went away — is dropped instead of
  // overwriting fresher data.
  async function loadTrace() {
    const value = query().trim();
    if (!active()) return;
    if (!value) {
      trace.set({
        status: "error",
        data: null,
        error: text("Enter a query before running the retrieval trace.", "请先输入查询再运行检索轨迹。"),
      });
      return;
    }
    const request = ++traceRequest;
    trace.set({ status: "loading", data: null, error: null });
    try {
      const raw = await props.sdk.invoke("memory.retrieve_with_trace", { ...scope, query: value, limit: TRACE_LIMIT });
      if (!active() || request !== traceRequest) return;
      const report = parseTrace(raw);
      if (!report) {
        trace.set({
          status: "error",
          data: null,
          error: text("The Gateway returned an unreadable retrieval trace.", "网关返回的检索轨迹无法读取。"),
        });
        return;
      }
      trace.set({ status: "ready", data: report, error: null });
    } catch (error) {
      if (!active() || request !== traceRequest) return;
      trace.set({ status: "error", data: null, error: failure(error) });
    }
  }

  // The default corpus may be empty for this caller while the catalogue names
  // a corpus that has actually dreamed. Then the first corpus with runs is
  // the honest answer, and it is fetched once.
  function fallbackCorpus(report: DreamReport): string | null {
    if (corpusChosen()) return null;
    const effective = report.agent_id.trim() || DEFAULT_CORPUS;
    if (effective !== DEFAULT_CORPUS) return null;
    if (report.synthesis.length || report.runs.length) return null;
    const alternative = report.namespaces.find((entry) => entry.namespace !== effective && entry.runs > 0);
    return alternative ? alternative.namespace : null;
  }

  async function loadDream(selected: string) {
    if (!active()) return;
    const request = ++dreamRequest;
    dream.set({ status: "loading", data: null, error: null });
    try {
      // Dreaming is queried by exact corpus; the panel starts at the Core
      // default `main` and every later request names the chosen corpus.
      const raw = await props.sdk.invoke("dreaming.list_insights", {
        limit: DREAM_LIMIT,
        agent_id: selected,
      });
      if (!active() || request !== dreamRequest) return;
      const report = parseDream(raw);
      if (!report) {
        dream.set({
          status: "error",
          data: null,
          error: text("The Gateway returned an unreadable dream report.", "网关返回的梦境报告无法读取。"),
        });
        return;
      }
      const alternative = fallbackCorpus(report);
      corpora.set(report.namespaces);
      if (alternative) {
        corpus.set(alternative);
        corpusChosen.set(true);
        await loadDream(alternative);
        return;
      }
      dream.set({ status: "ready", data: report, error: null });
    } catch (error) {
      if (!active() || request !== dreamRequest) return;
      dream.set({ status: "error", data: null, error: failure(error) });
    }
  }

  async function loadCorrections() {
    if (!active()) return;
    const request = ++correctionsRequest;
    corrections.set({ status: "loading", data: null, error: null });
    try {
      const raw = await props.sdk.invoke("memory.list_corrections", {
        ...scope,
        limit: CORRECTIONS_LIMIT,
        include_distilled: includeDistilled(),
      });
      if (!active() || request !== correctionsRequest) return;
      const report = parseCorrections(raw);
      if (!report) {
        corrections.set({
          status: "error",
          data: null,
          error: text("The Gateway returned an unreadable corrections report.", "网关返回的纠正报告无法读取。"),
        });
        return;
      }
      corrections.set({ status: "ready", data: report, error: null });
    } catch (error) {
      if (!active() || request !== correctionsRequest) return;
      corrections.set({ status: "error", data: null, error: failure(error) });
    }
  }

  function toggleTrace() {
    traceOpen.set(!traceOpen());
  }

  function toggleDream() {
    const open = !dreamOpen();
    dreamOpen.set(open);
    if (open && dream().status === "idle") void loadDream(corpus());
  }

  function toggleCorrections() {
    const open = !correctionsOpen();
    correctionsOpen.set(open);
    if (open && corrections().status === "idle") void loadCorrections();
  }

  function selectCorpus(name: string) {
    // The corpus already shown is not refetched; every other corpus replaces
    // the current report.
    if (corpus() === name) return;
    corpus.set(name);
    corpusChosen.set(true);
    void loadDream(name);
  }

  function toggleDistilled(checked: boolean) {
    includeDistilled.set(checked);
    void loadCorrections();
  }

  function isExpanded(id: string): boolean {
    return expandedRuns().includes(id);
  }

  function toggleRun(id: string) {
    const current = expandedRuns();
    expandedRuns.set(current.includes(id) ? current.filter((entry) => entry !== id) : [...current, id]);
  }

  // The daemon consults its gates in a fixed order, and only the first shut
  // gate is worth naming: they are sequential, so a later one would not have
  // changed the outcome.
  function daemonState(daemon: DreamDaemon | null): string {
    if (!daemon) return text("No dream daemon status reported.", "没有梦境守护进程状态。");
    if (!daemon.enabled) return text("Dream daemon disabled", "梦境守护进程已禁用");
    if (daemon.is_running) return text("Dream daemon running", "梦境守护进程运行中");
    if (daemon.missing_dependencies) {
      return `${text("Missing dependencies", "缺少依赖")}: ${daemon.missing_dependencies}`;
    }
    if (!daemon.within_window) {
      return `${text("Outside window", "不在时间窗口")} (${daemon.window_start_local}-${daemon.window_end_local})`;
    }
    if (daemon.user_active) {
      return `${text("User active", "用户活跃")} (${daemon.idle_seconds}s / ${daemon.idle_threshold_seconds}s)`;
    }
    return text("Ready", "就绪");
  }

  function renderTrace(report: TraceReport) {
    return (
      <View class="gap-2">
        <Text class="text-muted-foreground">{text("Query", "查询")}</Text>
        <Text class="text-foreground">{report.query}</Text>
        <Text class="text-muted-foreground">{`${report.results.length} ${text("retrieval matches", "条检索匹配")}`}</Text>
        <Each of={report.stages} key={(stage, index) => `${stage.name}-${index}`}>
          {(stage) => (
            <Text class="text-muted-foreground">
              {`${stage().name} · ${stage().input_count} → ${stage().output_count} · ${stage().duration_ms} ms`}
            </Text>
          )}
        </Each>
        <If when={report.results.length === 0}>
          <Text class="text-muted-foreground">{text("No memories matched this query.", "没有记忆匹配该查询。")}</Text>
        </If>
        <Each of={report.results} key={(result, index) => `${result.id}-${index}`}>
          {(result) => (
            <View class="gap-1 border-t border-border pt-2">
              <Text class="text-muted-foreground">{result().id}</Text>
              <Text class="text-muted-foreground">{`score: ${result().score.toFixed(4)}`}</Text>
              <Text class="text-foreground">{result().content}</Text>
            </View>
          )}
        </Each>
      </View>
    );
  }

  function renderRunDetails(run: DreamRun) {
    const gate = run.decision?.gate ?? null;
    return (
      <View class="gap-1">
        <If when={run.errors}>
          {(errors) => <Text class="text-destructive">{errors()}</Text>}
        </If>
        <If when={run.evolution}>
          {(evolution) => (
            <View class="gap-1">
              <Text class="text-muted-foreground">
                {`${evolution().baseline?.toFixed(3) ?? "-"} → ${evolution().candidate?.toFixed(3) ?? "-"} (${evolution().best?.toFixed(3) ?? "-"}) — ${evolution().outcome ?? "-"}`}
              </Text>
              <If when={evolution().merges_rejected}>
                {(rejected) => (
                  <Text class="text-muted-foreground">
                    {`${rejected()} ${text("merges rejected", "次合并被拒")}`}
                  </Text>
                )}
              </If>
            </View>
          )}
        </If>
        <If when={run.decision}>
          {(decision) => (
            <View class="gap-1">
              <If when={decision().rationale}>
                {(rationale) => <Text class="text-muted-foreground">{rationale()}</Text>}
              </If>
              <If when={decision().strategy}>
                {(strategy) => <Text class="text-muted-foreground">{`${text("Strategy", "策略")}: ${strategy()}`}</Text>}
              </If>
              <If when={gate}>
                {(value) => (
                  <Text class="text-muted-foreground">
                    {`${value().type === "conserve" ? "⚠ " : ""}${value().type}: ${value().reason ?? ""}${value().cooldown_remaining === null ? "" : ` (${text("Cooldown", "冷却")} ${value().cooldown_remaining})`}`}
                  </Text>
                )}
              </If>
              <If when={decision().stages.length > 0 ? decision().stages : null}>
                {(stages) => (
                  <Text class="text-muted-foreground">{`${text("Stages", "阶段")}: ${stages().join(" → ")}`}</Text>
                )}
              </If>
              <If when={decision().validation_passed === false}>
                <Text class="text-destructive">{text("Validation failed", "校验未通过")}</Text>
              </If>
            </View>
          )}
        </If>
        <If when={!run.errors && !run.evolution && !run.decision}>
          <Text class="text-muted-foreground">{text("No decision recorded for this cycle.", "该周期没有决策记录。")}</Text>
        </If>
      </View>
    );
  }

  function renderDream(report: DreamReport) {
    const empty = report.runs.length === 0 && report.daily.length === 0 && report.synthesis.length === 0;
    return (
      <View class="gap-3">
        <If when={empty}>
          <Text class="text-muted-foreground">{text("No Dream activity recorded.", "没有梦境活动记录。")}</Text>
        </If>
        <View class="gap-1">
          <Text class="text-foreground">{text("Daemon", "守护进程")}</Text>
          <Text class="text-muted-foreground">{`${text("State", "状态")}: ${daemonState(report.daemon)}`}</Text>
          <If when={report.last_run}>
            {(last) => (
              <Text class="text-muted-foreground">
                {`${text("Last run", "上次运行")}: ${last().status === "stale_running" ? text("crashed", "已崩溃") : last().status} · ${formatTime(last().run_at)}`}
              </Text>
            )}
          </If>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{text("Daily insights (global)", "每日洞察（全局）")}</Text>
          <Each of={report.daily} key={(entry, index) => `${entry.date}-${index}`}>
            {(entry) => (
              <View class="gap-1">
                <Text class="text-muted-foreground">{entry().date}</Text>
                <Text class="text-muted-foreground">{`${entry().source_memory_count} ${text("memories", "条记忆")}`}</Text>
                <Text class="text-foreground">{entry().content}</Text>
              </View>
            )}
          </Each>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{text("Synthesis notes", "综合笔记")}</Text>
          <Each of={report.synthesis} key={(entry, index) => `${entry.path}-${index}`}>
            {(entry) => (
              <View class="gap-1">
                <Text class="text-foreground">{entry().title}</Text>
                <Text class="text-muted-foreground">{`${text("corpus", "语料库")}: ${report.agent_id.trim() || DEFAULT_CORPUS}`}</Text>
                <Text class="text-muted-foreground">{entry().path}</Text>
                <Each of={entry().tags} key={(tag, index) => `${tag}-${index}`}>
                  {(tag) => <Text class="text-muted-foreground">{tag()}</Text>}
                </Each>
              </View>
            )}
          </Each>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{text("Dream runs", "梦境运行")}</Text>
          <Each of={report.runs} key={(run, index) => `${run.id}-${index}`}>
            {(run) => (
              <View class="gap-1 border-t border-border pt-2">
                <Text class="text-muted-foreground">{`${run().pipeline_type} · ${run().duration_ms} ms`}</Text>
                <Text class="text-muted-foreground">{`${text("corpus", "语料库")}: ${run().namespace || report.agent_id.trim() || DEFAULT_CORPUS}`}</Text>
                <Text class="text-muted-foreground">
                  {`${run().synthesis_count} ${text("synth", "综合")} · ${run().notes_consolidated} ${text("merged", "合并")} · ${run().notes_woven} ${text("woven", "关联")} · ${run().notes_archived} ${text("archived", "归档")} · ${run().feedback_distilled} ${text("rules", "规则")}`}
                </Text>
                <Text class="text-muted-foreground">{formatTime(run().started_at)}</Text>
                <Text class="text-muted-foreground">{formatTime(run().finished_at)}</Text>
                <Button class={modelSettingsButton}
                  accessibilityLabel={text(`Details for ${run().id}`, `${run().id} 的详情`)}
                  expanded={isExpanded(run().id)}
                  onPress={() => toggleRun(run().id)}
                >
                  <Text class="text-muted-foreground">{text("Details", "详情")}</Text>
                </Button>
                <If when={isExpanded(run().id)}>{renderRunDetails(run())}</If>
              </View>
            )}
          </Each>
        </View>
      </View>
    );
  }

  function renderCorrections(report: CorrectionsReport) {
    const pending = report.corrections.filter((row) => row.status === "pending").length;
    const distilled = report.corrections.filter((row) => row.status === "distilled").length;
    return (
      <View class="gap-2">
        <Text class="text-muted-foreground">{`${pending} ${text("pending", "待处理")} · ${distilled} ${text("distilled", "已蒸馏")}`}</Text>
        <If when={report.corrections.length === 0}>
          <Text class="text-muted-foreground">{text("No corrections recorded.", "没有纠正记录。")}</Text>
        </If>
        <Each of={report.corrections} key={(row, index) => `${row.id}-${index}`}>
          {(row) => (
            <View class="gap-1 border-t border-border pt-2">
              <Text class="text-muted-foreground">{row().status}</Text>
              <Text class="text-foreground">{row().content}</Text>
              <Text class="text-muted-foreground">{row().severity}</Text>
              <Text class="text-muted-foreground">{formatTime(row().created_at)}</Text>
              <If when={row().suggested_rule}>
                {(rule) => <Text class="text-muted-foreground">{rule()}</Text>}
              </If>
            </View>
          )}
        </Each>
      </View>
    );
  }

  // A lost connection invalidates every reply still on its way, so the panels
  // start empty again instead of showing a dead snapshot.
  const stopInvalidate = props.sdk.onInvalidate(() => {
    traceRequest += 1;
    dreamRequest += 1;
    correctionsRequest += 1;
    trace.set({ status: "idle", data: null, error: null });
    dream.set({ status: "idle", data: null, error: null });
    corpora.set([]);
    corrections.set({ status: "idle", data: null, error: null });
    expandedRuns.set([]);
  });
  cleanup(() => { disposed = true; stopInvalidate(); });

  return (
    <View class="gap-3 border-t border-border pt-3">
      <Text class="text-lg text-foreground">{text("Memory diagnostics", "记忆诊断")}</Text>
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="text-muted-foreground">{traceOpen() ? "-" : "+"}</Text>
          <Button class={modelSettingsButton} accessibilityLabel={text("Retrieval Debug", "检索调试")} expanded={traceOpen()} onPress={toggleTrace}>
            <Text class="text-foreground">{text("Retrieval Debug", "检索调试")}</Text>
          </Button>
        </View>
        <If when={traceOpen()}>
          <View class="gap-2">
            <Input
              class={modelSettingsInput}
              accessibilityLabel={text("Memory retrieval query", "记忆检索查询")}
              value={query()}
              placeholder={text("Search the visible memories", "搜索可见记忆")}
              onChange={({ value }) => query.set(value)}
            />
            <View class="flex-row flex-wrap gap-2">
              <Button class={modelSettingsButton} accessibilityLabel={text("Run retrieval trace", "运行检索轨迹")} onPress={() => void loadTrace()}>
                <Text class="text-foreground">{text("Run retrieval trace", "运行检索轨迹")}</Text>
              </Button>
            </View>
            <If when={trace().status === "loading"}>
              <Text accessibilityLiveRegion="polite">{text("Running the retrieval trace…", "正在执行检索轨迹…")}</Text>
            </If>
            <If when={trace().status === "error"}>
              <Text class="text-destructive" accessibilityLiveRegion="polite">{trace().error ?? ""}</Text>
            </If>
            <If when={trace().data}>{(report) => renderTrace(report())}</If>
          </View>
        </If>
      </View>
      <If when={!agentId}>
        <View class="gap-2">
          <View class="flex-row items-center gap-2">
            <Text class="text-muted-foreground">{dreamOpen() ? "-" : "+"}</Text>
            <Button class={modelSettingsButton} accessibilityLabel={text("Dream Insights", "梦境洞察")} expanded={dreamOpen()} onPress={toggleDream}>
              <Text class="text-foreground">{text("Dream Insights", "梦境洞察")}</Text>
            </Button>
          </View>
          <If when={dreamOpen()}>
            <View class="gap-2">
              <If when={corpora().length > 0}>
                <Text class="text-foreground">{text("Corpora", "语料库")}</Text>
                <View class="flex-row flex-wrap gap-2">
                  <Each of={corpora()} key={(entry) => entry.namespace}>
                    {(entry) => (
                      <View class="flex-row items-center gap-2">
                        <Button class={`${modelSettingsButton} selected:border-primary`} accessibilityLabel={entry().namespace} selected={corpus() === entry().namespace}
                          onPress={() => selectCorpus(entry().namespace)}>
                          <Text class="text-foreground">{entry().namespace}</Text>
                        </Button>
                        <Text class="text-muted-foreground">{`${entry().runs} ${text("runs", "次运行")}`}</Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
              <If when={dream().status === "loading"}>
                <Text accessibilityLiveRegion="polite">{text("Loading dream insights…", "正在加载梦境洞察…")}</Text>
              </If>
              <If when={dream().status === "error"}>
                <Text class="text-destructive" accessibilityLiveRegion="polite">{dream().error ?? ""}</Text>
                <Button class={modelSettingsButton} onPress={() => void loadDream(corpus())}>
                  <Text class="text-foreground">{text("Retry dream insights", "重试加载梦境洞察")}</Text>
                </Button>
              </If>
              <If when={dream().data}>{(report) => renderDream(report())}</If>
            </View>
          </If>
        </View>
      </If>
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="text-muted-foreground">{correctionsOpen() ? "-" : "+"}</Text>
          <Button class={modelSettingsButton} accessibilityLabel={text("Corrections", "纠正记录")} expanded={correctionsOpen()} onPress={toggleCorrections}>
            <Text class="text-foreground">{text("Corrections", "纠正记录")}</Text>
          </Button>
        </View>
        <If when={correctionsOpen()}>
          <View class="gap-2">
            <Checkbox
              class={modelSettingsCheck}
              indicatorClass={modelSettingsIndicator}
              accessibilityLabel={text("Include distilled corrections", "包含已蒸馏的纠正记录")}
              checked={includeDistilled()}
              onChange={({ checked }) => toggleDistilled(checked)}
            >
              <Text class="text-foreground">{text("Include distilled corrections", "包含已蒸馏的纠正记录")}</Text>
            </Checkbox>
            <If when={corrections().status === "loading"}>
              <Text accessibilityLiveRegion="polite">{text("Loading corrections…", "正在加载纠正记录…")}</Text>
            </If>
            <If when={corrections().status === "error"}>
              <Text class="text-destructive" accessibilityLiveRegion="polite">{corrections().error ?? ""}</Text>
              <Button class={modelSettingsButton} onPress={() => void loadCorrections()}>
                <Text class="text-foreground">{text("Retry corrections", "重试加载纠正记录")}</Text>
              </Button>
            </If>
            <If when={corrections().data}>{(report) => renderCorrections(report())}</If>
          </View>
        </If>
      </View>
    </View>
  );
}
