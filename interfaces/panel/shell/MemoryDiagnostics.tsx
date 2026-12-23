import { resolveMessage, type MessageRef, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelHeading, PanelInput, PanelStatus } from "../ui";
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
  error: string | MessageRef | null;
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

export function MemoryDiagnostics(props: { sdk: PanelSdk; t: Translator; agentId?: string }) {
  const agentId = props.agentId;
  const scope = agentId ? { agent_id: agentId } : {};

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

  function failure(error: unknown): string | MessageRef {
    if (error instanceof RpcError) {
      if (error.code === -32000) {
        return { key: "memory.panel.diagnostics_this_memory_report_is_outside_your_gateway", args: undefined };
      }
      return error.message || { key: "memory.panel.diagnostics_the_gateway_refused_the_request", args: undefined };
    }
    if (error instanceof Error) return error.message;
    return { key: "memory.panel.diagnostics_the_gateway_returned_an_unreadable_memory_report", args: undefined };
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
        error: { key: "memory.panel.diagnostics_enter_a_query_before_running_the_retrieval", args: undefined },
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
          error: { key: "memory.panel.diagnostics_the_gateway_returned_an_unreadable_retrieval_trace", args: undefined },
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
          error: { key: "memory.panel.diagnostics_the_gateway_returned_an_unreadable_dream_report", args: undefined },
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
          error: { key: "memory.panel.diagnostics_the_gateway_returned_an_unreadable_corrections_report", args: undefined },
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
    if (!daemon) return props.t("memory.panel.diagnostics_no_dream_daemon_status_reported");
    if (!daemon.enabled) return props.t("memory.panel.diagnostics_dream_daemon_disabled");
    if (daemon.is_running) return props.t("memory.panel.diagnostics_dream_daemon_running");
    if (daemon.missing_dependencies) {
      return `${props.t("memory.panel.diagnostics_missing_dependencies")}: ${daemon.missing_dependencies}`;
    }
    if (!daemon.within_window) {
      return `${props.t("memory.panel.diagnostics_outside_window")} (${daemon.window_start_local}-${daemon.window_end_local})`;
    }
    if (daemon.user_active) {
      return `${props.t("memory.panel.diagnostics_user_active")} (${daemon.idle_seconds}s / ${daemon.idle_threshold_seconds}s)`;
    }
    return props.t("memory.panel.diagnostics_ready");
  }

  function renderTrace(report: TraceReport) {
    return (
      <View class="gap-2">
        <Text class="text-muted-foreground">{props.t("memory.panel.diagnostics_query")}</Text>
        <Text class="text-foreground">{report.query}</Text>
        <Text class="text-muted-foreground">{`${report.results.length} ${props.t("memory.panel.diagnostics_retrieval_matches")}`}</Text>
        <Each of={report.stages} key={(stage, index) => `${stage.name}-${index}`}>
          {(stage) => (
            <Text class="text-muted-foreground">
              {props.t("memory.panel.stage", { name: String(stage().name), input: String(stage().input_count), output: String(stage().output_count), time: String(stage().duration_ms) })}
            </Text>
          )}
        </Each>
        <If when={report.results.length === 0}>
          <Text class="text-muted-foreground">{props.t("memory.panel.diagnostics_no_memories_matched_this_query")}</Text>
        </If>
        <Each of={report.results} key={(result, index) => `${result.id}-${index}`}>
          {(result) => (
            <View class="gap-1 border-t border-border pt-2">
              <Text class="text-muted-foreground">{result().id}</Text>
              <Text class="text-muted-foreground">{props.t("memory.panel.score", { score: String(result().score.toFixed(4)) })}</Text>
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
                    {`${rejected()} ${props.t("memory.panel.diagnostics_merges_rejected")}`}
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
                {(strategy) => <Text class="text-muted-foreground">{`${props.t("memory.panel.diagnostics_strategy")}: ${strategy()}`}</Text>}
              </If>
              <If when={gate}>
                {(value) => (
                  <Text class="text-muted-foreground">
                    {props.t("memory.panel.gate", { type: String((value().type === "conserve" ? "⚠ " : "") + value().type), reason: String(value().reason ?? ""), cooldown: String(value().cooldown_remaining === null ? "" : props.t("memory.panel.gate_cooldown", { time: String(value().cooldown_remaining) })) })}
                  </Text>
                )}
              </If>
              <If when={decision().stages.length > 0 ? decision().stages : null}>
                {(stages) => (
                  <Text class="text-muted-foreground">{`${props.t("memory.panel.diagnostics_stages")}: ${stages().join(" → ")}`}</Text>
                )}
              </If>
              <If when={decision().validation_passed === false}>
                <Text class="text-destructive">{props.t("memory.panel.diagnostics_validation_failed")}</Text>
              </If>
            </View>
          )}
        </If>
        <If when={!run.errors && !run.evolution && !run.decision}>
          <Text class="text-muted-foreground">{props.t("memory.panel.diagnostics_no_decision_recorded_for_this_cycle")}</Text>
        </If>
      </View>
    );
  }

  function renderDream(report: DreamReport) {
    const empty = report.runs.length === 0 && report.daily.length === 0 && report.synthesis.length === 0;
    return (
      <View class="gap-3">
        <If when={empty}>
          <Text class="text-muted-foreground">{props.t("memory.panel.diagnostics_no_dream_activity_recorded")}</Text>
        </If>
        <View class="gap-1">
          <Text class="text-foreground">{props.t("memory.panel.diagnostics_daemon")}</Text>
          <Text class="text-muted-foreground">{`${props.t("memory.panel.diagnostics_state")}: ${daemonState(report.daemon)}`}</Text>
          <If when={report.last_run}>
            {(last) => (
              <Text class="text-muted-foreground">
                {`${props.t("memory.panel.diagnostics_last_run")}: ${last().status === "stale_running" ? props.t("memory.panel.diagnostics_crashed") : last().status} · ${formatTime(last().run_at)}`}
              </Text>
            )}
          </If>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{props.t("memory.panel.diagnostics_daily_insights_global")}</Text>
          <Each of={report.daily} key={(entry, index) => `${entry.date}-${index}`}>
            {(entry) => (
              <View class="gap-1">
                <Text class="text-muted-foreground">{entry().date}</Text>
                <Text class="text-muted-foreground">{`${entry().source_memory_count} ${props.t("memory.panel.diagnostics_memories")}`}</Text>
                <Text class="text-foreground">{entry().content}</Text>
              </View>
            )}
          </Each>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{props.t("memory.panel.diagnostics_synthesis_notes")}</Text>
          <Each of={report.synthesis} key={(entry, index) => `${entry.path}-${index}`}>
            {(entry) => (
              <View class="gap-1">
                <Text class="text-foreground">{entry().title}</Text>
                <Text class="text-muted-foreground">{`${props.t("memory.panel.diagnostics_corpus")}: ${report.agent_id.trim() || DEFAULT_CORPUS}`}</Text>
                <Text class="text-muted-foreground">{entry().path}</Text>
                <Each of={entry().tags} key={(tag, index) => `${tag}-${index}`}>
                  {(tag) => <Text class="text-muted-foreground">{tag()}</Text>}
                </Each>
              </View>
            )}
          </Each>
        </View>
        <View class="gap-1">
          <Text class="text-foreground">{props.t("memory.panel.diagnostics_dream_runs")}</Text>
          <Each of={report.runs} key={(run, index) => `${run.id}-${index}`}>
            {(run) => (
              <View class="gap-1 border-t border-border pt-2">
                <Text class="text-muted-foreground">{props.t("memory.panel.run_time", { type: String(run().pipeline_type), time: String(run().duration_ms) })}</Text>
                <Text class="text-muted-foreground">{`${props.t("memory.panel.diagnostics_corpus")}: ${run().namespace || report.agent_id.trim() || DEFAULT_CORPUS}`}</Text>
                <Text class="text-muted-foreground">
                  {`${run().synthesis_count} ${props.t("memory.panel.diagnostics_synth")} · ${run().notes_consolidated} ${props.t("memory.panel.diagnostics_merged")} · ${run().notes_woven} ${props.t("memory.panel.diagnostics_woven")} · ${run().notes_archived} ${props.t("memory.panel.diagnostics_archived")} · ${run().feedback_distilled} ${props.t("memory.panel.diagnostics_rules")}`}
                </Text>
                <Text class="text-muted-foreground">{formatTime(run().started_at)}</Text>
                <Text class="text-muted-foreground">{formatTime(run().finished_at)}</Text>
                <PanelAction tone="quiet" class="self-start"
                  accessibilityLabel={props.t("memory.panel.diagnostics_details_for_id", { id: String(run().id) })}
                  expanded={isExpanded(run().id)}
                  onPress={() => toggleRun(run().id)}
                  label={props.t("memory.panel.diagnostics_details")} />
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
        <Text class="text-muted-foreground">{`${pending} ${props.t("memory.panel.diagnostics_pending")} · ${distilled} ${props.t("memory.panel.diagnostics_distilled")}`}</Text>
        <If when={report.corrections.length === 0}>
          <Text class="text-muted-foreground">{props.t("memory.panel.diagnostics_no_corrections_recorded")}</Text>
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
      <PanelHeading level={2}>{props.t("memory.panel.show_diagnostics")}</PanelHeading>
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="text-muted-foreground">{traceOpen() ? "-" : "+"}</Text>
          <PanelAction tone="quiet" expanded={traceOpen()} onPress={toggleTrace} label={props.t("memory.panel.diagnostics_retrieval_debug")} />
        </View>
        <If when={traceOpen()}>
          <View class="gap-2">
            <PanelInput
              accessibilityLabel={props.t("memory.panel.diagnostics_memory_retrieval_query")}
              value={query()}
              placeholder={props.t("memory.panel.diagnostics_search_the_visible_memories")}
              onChange={({ value }) => query.set(value)}
            />
            <View class="flex-row flex-wrap gap-2">
              <PanelAction onPress={() => void loadTrace()} label={props.t("memory.panel.diagnostics_run_retrieval_trace")} />
            </View>
            <If when={trace().status === "loading"}>
              <PanelStatus message={props.t("memory.panel.diagnostics_running_the_retrieval_trace")} />
            </If>
            <If when={trace().status === "error"}>
              <PanelStatus error message={resolveMessage(props.t, trace().error ?? "")} />
            </If>
            <If when={trace().data}>{(report) => renderTrace(report())}</If>
          </View>
        </If>
      </View>
      <If when={!agentId}>
        <View class="gap-2">
          <View class="flex-row items-center gap-2">
            <Text class="text-muted-foreground">{dreamOpen() ? "-" : "+"}</Text>
            <PanelAction tone="quiet" expanded={dreamOpen()} onPress={toggleDream} label={props.t("memory.panel.diagnostics_dream_insights")} />
          </View>
          <If when={dreamOpen()}>
            <View class="gap-2">
              <If when={corpora().length > 0}>
                <Text class="text-sm font-medium text-foreground">{props.t("memory.panel.diagnostics_corpora")}</Text>
                <View class="flex-row flex-wrap gap-2">
                  <Each of={corpora()} key={(entry) => entry.namespace}>
                    {(entry) => (
                      <View class="flex-row items-center gap-2">
                        <PanelAction tone="quiet" class="selected:bg-muted" selected={corpus() === entry().namespace}
                          onPress={() => selectCorpus(entry().namespace)} label={entry().namespace} />
                        <Text class="text-xs tabular-nums text-muted-foreground">{`${entry().runs} ${props.t("memory.panel.diagnostics_runs")}`}</Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
              <If when={dream().status === "loading"}>
                <PanelStatus message={props.t("memory.panel.diagnostics_loading_dream_insights")} />
              </If>
              <If when={dream().status === "error"}>
                <PanelStatus error message={resolveMessage(props.t, dream().error ?? "")} />
                <PanelAction class="self-start" onPress={() => void loadDream(corpus())} label={props.t("memory.panel.diagnostics_retry_dream_insights")} />
              </If>
              <If when={dream().data}>{(report) => renderDream(report())}</If>
            </View>
          </If>
        </View>
      </If>
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="text-muted-foreground">{correctionsOpen() ? "-" : "+"}</Text>
          <PanelAction tone="quiet" expanded={correctionsOpen()} onPress={toggleCorrections} label={props.t("memory.panel.diagnostics_corrections")} />
        </View>
        <If when={correctionsOpen()}>
          <View class="gap-2">
            <PanelCheck
              label={props.t("memory.panel.diagnostics_include_distilled_corrections")}
              checked={includeDistilled()}
              change={(next) => toggleDistilled(next)}
            />
            <If when={corrections().status === "loading"}>
              <PanelStatus message={props.t("memory.panel.diagnostics_loading_corrections")} />
            </If>
            <If when={corrections().status === "error"}>
              <PanelStatus error message={resolveMessage(props.t, corrections().error ?? "")} />
              <PanelAction class="self-start" onPress={() => void loadCorrections()} label={props.t("memory.panel.diagnostics_retry_corrections")} />
            </If>
            <If when={corrections().data}>{(report) => renderCorrections(report())}</If>
          </View>
        </If>
      </View>
    </View>
  );
}
