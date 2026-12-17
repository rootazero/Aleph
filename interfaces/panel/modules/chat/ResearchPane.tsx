import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, panelCard, PanelCheck, PanelEmpty, PanelInput, PanelStatus, PanelTabs } from "../../ui";
import type { Viewport } from "./Workbench";
import { saveMemoryExport } from "../MemoryExport";
import { newIdempotencyKey } from "../chatIdempotency";
import { acceptResearchUpdate, listResearch, revisionAtLeast, type ResearchAction, type ResearchIdentity, type ResearchSnapshot, type ResearchSummary } from "./research";

type ResearchPaneProps = {
  sdk: PanelSdk;
  sessionKey: string;
  chinese: () => boolean;
  run: () => string | null;
  selected: ResearchIdentity | null;
  openStudy: (identity: ResearchIdentity) => void;
  viewport: Viewport | null;
  capture(fn: () => Viewport): void;
};

type Section = "questions" | "sources" | "findings";
type Translate = (en: string, zh: string) => string;

function progress(state: ResearchSnapshot["state"], t: Translate) {
  return {
    preparing: t("Preparing", "准备中"), running: t("Running", "研究中"), pausing: t("Pausing", "正在暂停"),
    paused: t("Paused", "已暂停"), awaiting_approval: t("Awaiting approval", "等待确认"), complete: t("Complete", "已完成"),
    partial: t("Partial", "部分完成"), stopped: t("Stopped", "已停止"), failed: t("Failed", "失败"),
  }[state];
}

function needsDraftPause(study: ResearchSnapshot) {
  return study.state === "running" || study.state === "preparing";
}

export function ResearchPane(props: ResearchPaneProps) {
  const { sdk, sessionKey } = props;
  const t: Translate = (en, zh) => props.chinese() ? zh : en;
  const history = signal<ResearchSummary[]>([]);
  const snapshot = signal<ResearchSnapshot | null>(null);
  const loading = signal(false);
  const updating = signal<ResearchAction["kind"] | null>(null);
  const error = signal("");
  const status = signal("");
  const busy = () => loading() || updating() !== null;
  const inputBusy = () => busy() && updating() !== "pause";
  let alive = true;
  let request = 0;
  let manual = !!props.selected && props.selected.run_id !== props.run();
  // Notifications carry a minimum revision, but no run identity.
  let notified: string | null = null;
  let selected = props.selected?.generation === sdk.generation && props.selected.session_key === sessionKey ? props.selected : null;
  const current = () => alive && sdk.active() && props.sessionKey === sessionKey;
  const message = (cause: unknown) => cause instanceof Error ? cause.message : t("Research unavailable", "无法读取研究");
  cleanup(() => { alive = false; });

  function apply(item: ResearchSnapshot) {
    const { session_key, study_id, revision, run_id } = item;
    const identity = { generation: sdk.generation, session_key, study_id, revision, run_id };
    if (!selected || !acceptResearchUpdate(selected, identity)) return false;
    if (!manual && props.run() && props.run() !== run_id) return false;
    if (notified && !revisionAtLeast(revision, notified)) return false;
    notified = null;
    selected = identity;
    snapshot.set(item);
    return true;
  }

  async function read() {
    const id = ++request;
    loading.set(true);
    error.set("");
    try {
      if (!selected) {
        const items = await listResearch(sdk, sessionKey);
        if (!current() || id !== request) return;
        const match = !manual && items.find(item => item.run_id === props.run());
        if (!match) { history.set(items); return; }
        selected = match;
      }
      if (!selected) return;
      const item = await sdk.invoke("research.get", { session_key: sessionKey, study_id: selected.study_id }) as ResearchSnapshot;
      if (!current() || id !== request) return;
      if (!apply(item)) throw new Error(t("Research changed. Refresh to review it.", "研究已变化，请刷新复核。"));
    } catch (cause) {
      if (!current() || id !== request) return;
      snapshot.set(null);
      history.set([]);
      error.set(message(cause));
    } finally {
      if (current() && id === request) loading.set(false);
    }
  }

  function open(item: ResearchIdentity | null, explicit = true) {
    manual = explicit;
    notified = null;
    status.set("");
    snapshot.set(null);
    history.set([]);
    selected = item;
    void read();
  }

  cleanup(sdk.on("research.changed", ({ topic, data }) => {
    const change = data as Pick<ResearchIdentity, "session_key" | "study_id" | "revision"> | null;
    if (topic !== "research.changed" || change?.session_key !== sessionKey) return;
    if (selected) {
      if (change.study_id !== selected.study_id || !revisionAtLeast(change.revision, notified ?? selected.revision)) return;
      notified = change.revision;
    }
    void read();
  }));
  cleanup(sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void read();
  }));
  effect(() => {
    const run = props.run();
    if (!manual && run && run !== selected?.run_id) open(null, false);
    else if (request === 0) void read();
  });

  async function update(action: ResearchAction, draftPause = false) {
    if (!selected || !snapshot() || busy() || !current()) return false;
    const submitted = selected;
    const { study_id, revision } = submitted;
    const sameRun = () => current() && selected !== null && selected.run_id === submitted.run_id &&
      acceptResearchUpdate(submitted, selected);
    updating.set(action.kind);
    status.set("");
    error.set("");
    try {
      const response = await sdk.invoke("research.update", {
        session_key: sessionKey, study_id, expected_revision: revision, command_id: newIdempotencyKey(), action,
      });
      if (!sameRun() || !snapshot()) return false;
      if (action.kind === "export_report") {
        if (notified || selected?.revision !== revision) return false;
        const { content } = response as { content: string; filename: string };
        const result = await saveMemoryExport(content, "markdown").catch(() => {
          throw new Error(t("Could not save the research report.", "无法保存研究报告。"));
        });
        if (sameRun()) status.set(result === "canceled" ? t("Export canceled", "已取消导出") :
          result === "saved" ? t("Report saved", "报告已保存") : t("Download started", "已开始下载"));
      } else if (!apply(response as ResearchSnapshot)) {
        await read();
        return false;
      }
      return true;
    } catch (cause) {
      if (sameRun()) {
        await read();
        if (sameRun()) {
          // A tool may settle between typing and the pause reaching Core.
          // Retry only a draft pause, on a strictly newer revision of this run.
          if (draftPause && selected && selected.revision !== revision && message(cause).includes("revision conflict")) {
            pendingEdit.set(selected);
          } else {
            error.set(message(cause));
          }
        }
      }
      return false;
    } finally {
      if (current()) updating.set(null);
    }
  }

  // A notification may already be refreshing the revision when typing starts.
  const pendingEdit = signal<ResearchIdentity | null>(null);
  function beginEdit() {
    const item = snapshot();
    if (item && needsDraftPause(item) && updating() !== "pause") pendingEdit.set(selected);
  }
  effect(() => {
    const edit = pendingEdit();
    if (!edit || busy()) return;
    pendingEdit.set(null);
    const item = snapshot();
    if (!item || !selected || edit.run_id !== selected.run_id || !acceptResearchUpdate(edit, selected) || !needsDraftPause(item)) return;
    void update({ kind: "pause" }, true);
  });

  return <View class="flex-1 min-h-0 min-w-0 p-3 gap-2">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction disabled={busy()} onPress={() => open(null)} label={t("Research history", "研究历史")} />
      <PanelAction tone="quiet" disabled={busy()} onPress={() => void read()} label={t("Refresh research", "刷新研究")} />
    </View>
    <If when={loading()}><PanelStatus message={t("Loading research…", "正在读取研究…")} /></If>
    <If when={error()}><PanelStatus error message={error()} /></If>
    <If when={status()}><PanelStatus message={status()} /></If>
    <If when={snapshot()} else={
      <Scroll class="flex-1 min-h-0" scrollbar>
        <If when={!loading() && !error() && !history().length}>
          <PanelEmpty text={t("No research in this conversation yet.", "此会话还没有研究记录。")} />
        </If>
        <Each of={history()} key={item => item.study_id}>{item =>
          <PanelAction label={item().brief} disabled={busy()} onPress={() => props.openStudy(item())} />
        }</Each>
      </Scroll>
    }>{study => <Study study={study} t={t} busy={busy} inputBusy={inputBusy} update={update} beginEdit={beginEdit}
      viewport={props.viewport} capture={props.capture} drafts={sdk.researchDrafts(sessionKey)?.fields ?? new Map()} />}</If>
  </View>;
}

type StudyProps = {
  viewport: Viewport | null;
  capture(fn: () => Viewport): void;
  study: () => ResearchSnapshot;
  t: Translate;
  busy: () => boolean;
  update: (action: ResearchAction) => Promise<boolean>;
  inputBusy: () => boolean;
  beginEdit: () => void;
  drafts: Map<string, string>;
};

function draftBlocked(props: StudyProps) {
  const item = props.study();
  return props.busy() || needsDraftPause(item) || item.state === "pausing" || (item.budget.in_flight ?? 0) > 0;
}

function ResearchField(props: StudyProps & {
  field: string;
  initial?: string;
  label: string;
  submit: string;
  action: (text: string) => ResearchAction;
  onDraftChange?: () => void;
  children?: JSX.Element;
}) {
  const key = JSON.stringify([props.study().study_id, props.field]);
  const draft = signal(props.drafts.get(key));
  const value = () => draft() ?? props.initial ?? "";
  const disabled = () => draftBlocked(props) || !value().trim() || value().trim() === props.initial;
  const save = async () => {
    if (disabled()) return;
    const submitted = value();
    if (await props.update(props.action(submitted.trim())) && props.drafts.get(key) === submitted) {
      props.drafts.delete(key);
      draft.set(undefined);
      props.onDraftChange?.();
    }
  };
  return <View class="gap-1">
    <PanelInput accessibilityLabel={props.label} placeholder={props.label} value={value()}
      onChange={({ value }) => { props.beginEdit(); draft.set(value); props.drafts.set(key, value); props.onDraftChange?.(); }}
      submitBehavior="submit" onSubmit={() => void save()} />
    <PanelAction disabled={disabled()} label={props.submit} onPress={() => void save()} />
    <If when={value() === props.initial}>{props.children}</If>
  </View>;
}

function SourceScope(props: StudyProps) {
  const { study, t, inputBusy, update } = props;
  const localKey = JSON.stringify([study().study_id, "scope:local"]);
  const domainsKey = JSON.stringify([study().study_id, "scope:domains"]);
  const local = signal<boolean | undefined>(props.drafts.has(localKey) ? props.drafts.get(localKey) === "true" : undefined);
  const domains = signal<string | undefined>(props.drafts.get(domainsKey));
  const localOnly = () => local() ?? study().source_scope?.local_only ?? false;
  const allowed = () => domains() ?? study().source_scope?.domains.join(", ") ?? "";
  const disabled = () => draftBlocked(props) || (local() === undefined && domains() === undefined);
  const save = async () => {
    if (disabled()) return;
    if (await update({ kind: "set_scope", local_only: localOnly(), domains: allowed().split(/[,，\s]+/).filter(Boolean) })) {
      props.drafts.delete(localKey);
      props.drafts.delete(domainsKey);
      local.set(undefined);
      domains.set(undefined);
    }
  };
  return <View class={`${panelCard()} gap-2 p-3`}>
    <Text class="text-sm font-semibold text-foreground">{t("Source scope", "来源范围")}</Text>
    <PanelCheck label={t("Local only", "仅本地")} checked={localOnly()} disabled={inputBusy()} change={next => { props.beginEdit(); local.set(next); props.drafts.set(localKey, String(next)); }} />
    <PanelInput accessibilityLabel={t("Allowed domains", "允许的域名")} value={allowed()} disabled={inputBusy()}
      placeholder={t("Allowed domains, separated by commas", "允许的域名，用逗号分隔")} onChange={({ value }) => { props.beginEdit(); domains.set(value); props.drafts.set(domainsKey, value); }} />
    <PanelAction label={t("Save source scope", "保存来源范围")} disabled={disabled()} onPress={() => void save()} />
  </View>;
}

function Study(props: StudyProps) {
  const { study, t, busy, update } = props;
  const initial = props.viewport;
  let scroll = initial?.scroll ?? 0;
  const section = signal<Section>(initial?.selection === "sources" || initial?.selection === "findings" ? initial.selection : "questions");
  props.capture(() => ({ scroll, zoom: 1, selection: section() }));
  const filter = signal("");
  const source = signal<string | null>(null);
  const report = signal<string | null>(null);
  const focused = signal<string | null>(null);
  const editable = () => study().state !== "stopped" && study().state !== "failed";
  const sources = () => study().sources.filter(item => source() ? source() === item.id :
    `${item.title} ${item.locator} ${item.excerpt}`.toLowerCase().includes(filter().trim().toLowerCase()));
  const citedFinding = (id: string) => study().findings.find(item => item.id === id);
  const title = (id: string) => citedFinding(id)?.text || study().sources.find(item => item.id === id)?.title;
  const citations = (ids: () => string[], label: string) => <View class="flex-row flex-wrap gap-1">
    <Each of={ids()} key={id => id}>{id =>
      <PanelAction tone="quiet" disabled={!title(id())} label={`${label} · ${title(id()) || id()}`} onPress={() => {
        if (citedFinding(id())) {
          focused.set(id());
          section.set("findings");
          return;
        }
        filter.set("");
        source.set(id());
        section.set("sources");
      }} />
    }</Each>
  </View>;
  const draftChanges = signal(0);
  const pendingQueries = () => study().decisions.filter(d => d.kind === "query" && d.status === "pending");
  const batchReady = () => {
    draftChanges();
    return pendingQueries().length > 1 && pendingQueries().every(d => {
      const draft = props.drafts.get(JSON.stringify([study().study_id, `query:${d.id}`]));
      return draft === undefined || draft === d.detail;
    });
  };
  const decisionButtons = (decision: () => ResearchSnapshot["decisions"][number]) =>
    <View class="flex-row flex-wrap gap-1">
      <Each of={[true, false]} key={value => String(value)}>{approve =>
        <PanelAction disabled={busy()} label={decision().kind === "query"
          ? approve() ? t("Approve query", "允许外发") : t("Deny query", "拒绝外发")
          : approve() ? t("Approve experiment", "确认实验") : t("Deny experiment", "拒绝实验")}
          onPress={() => void update({ kind: decision().kind === "query" ? "decide_query" : "confirm_experiment",
            id: decision().id, approve: approve() })} />
      }</Each>
    </View>;
  const card = () => `${panelCard()} gap-2 p-3`;
  return <View class="flex-1 min-h-0 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <PanelStatus message={progress(study().state, t)} />
      <PanelStatus message={`${t("Revision", "版本")} ${study().revision}`} />
      <If when={editable() && study().state !== "complete"}>
        <If when={study().state === "paused" || study().state === "partial"} else={
          <PanelAction disabled={busy() || study().state === "pausing"} label={t("Pause research", "暂停研究")} onPress={() => void update({ kind: "pause" })} />
        }>
          <PanelAction disabled={busy()} label={t("Resume research", "继续研究")} onPress={() => void update({ kind: "resume" })} />
        </If>
        <PanelAction tone="danger" disabled={busy()} label={t("Stop research", "停止研究")} onPress={() => void update({ kind: "stop" })} />
      </If>
    </View>
    <PanelTabs label={t("Research sections", "研究分区")} items={[
      { key: "questions", label: t("Questions", "问题") }, { key: "sources", label: t("Sources", "来源") },
      { key: "findings", label: t("Findings", "结论") },
    ]} selected={section()} select={key => { source.set(null); focused.set(null); section.set(key); }} />
    <Scroll class="flex-1 min-h-0" scrollbar contentOffset={{ x: 0, y: initial?.scroll ?? 0 }}
      onScroll={({ offset }) => { scroll = Math.round(offset.y); }}>
      <View class="gap-2">
        <Text class="text-base font-semibold text-foreground">{study().brief}</Text>
        <If when={study().reason}>{reason => <PanelStatus message={reason()} />}</If>
        <If when={section() === "questions"}>
          <PanelStatus message={`${t("Queries", "检索")} ${study().budget.queries} · ${t("Fetches", "读取")} ${study().budget.fetches} · ${t("Experiments", "实验")} ${study().budget.experiments}`} />
          <If when={editable()}>
            <Each of={study().decisions.filter(item => item.status === "pending")} key={item => item.id}>{decision =>
              <View class={card()}>
                <Text class="text-sm font-semibold text-foreground">{decision().kind === "query" ? t("External query", "外发检索词") : t("Experiment plan", "实验计划")}</Text>
                <Text class="text-sm text-foreground">{decision().destination}</Text>
                <Text class="text-sm text-foreground">{decision().detail}</Text>
                <If when={decision().kind === "query"} else={decisionButtons(decision)}>
                  <ResearchField {...props} field={`query:${decision().id}`} initial={decision().detail}
                    onDraftChange={() => draftChanges.set(draftChanges() + 1)}
                    label={t("Edit query", "编辑检索词")} submit={t("Save query", "保存检索词")}
                    action={terms => ({ kind: "edit_query", id: decision().id, terms })}>
                    {decisionButtons(decision)}
                  </ResearchField>
                </If>
              </View>
            }</Each>
            <If when={batchReady()}>
              <View class="flex-row flex-wrap gap-1">
                <Each of={[true, false]} key={value => String(value)}>{approve =>
                  <PanelAction disabled={busy()} label={approve() ? t("Approve all queries", "允许全部待审查询") : t("Deny all queries", "拒绝全部待审查询")}
                    onPress={() => { if (batchReady()) void update({ kind: "decide_queries", ids: pendingQueries().map(d => d.id), approve: approve() }); }} />
                }</Each>
              </View>
            </If>
            <PanelStatus message={t("Editing pauses research. Save your changes, then resume when ready.", "开始编辑时会暂停研究。保存修改后，可手动继续。")}/>
          </If>
          <Each of={study().questions} key={item => item.id}>{question =>
            <View class={card()}>
              <Text class="text-sm font-semibold text-foreground">{question().text}</Text>
              {citations(() => [...new Set(study().findings.filter(item => item.question_id === question().id).flatMap(item => item.dependencies))], t("Source", "出处"))}
              <If when={editable()}>
                <ResearchField {...props} field={`edit:${question().id}`} initial={question().text}
                  label={t("Edit question", "编辑问题")} submit={t("Save question", "保存问题")}
                  action={text => ({ kind: "edit_question", id: question().id, text })} />
                <PanelAction tone="danger" disabled={busy()} label={t("Remove question", "移除问题")}
                  onPress={() => void update({ kind: "remove_question", id: question().id })} />
              </If>
            </View>
          }</Each>
          <If when={editable()}>
            <ResearchField {...props} field="question" label={t("New question", "新问题")} submit={t("Add question", "添加问题")}
              action={text => ({ kind: "add_question", text })} />
          </If>
        </If>
        <If when={section() === "sources"}>
          <If when={editable()}><SourceScope {...props} /></If>
          <PanelInput accessibilityLabel={t("Filter sources", "筛选来源")} placeholder={t("Filter sources", "筛选来源")} value={filter()}
            onChange={({ value }) => { source.set(null); filter.set(value); }} />
          <If when={source()}><PanelAction label={t("All sources", "所有来源")} onPress={() => source.set(null)} /></If>
          <If when={!sources().length}><PanelEmpty text={t("No matching sources", "没有匹配的来源")} /></If>
          <Each of={sources()} key={item => item.id}>{item =>
            <View class={card()}>
              <Text class="text-sm font-semibold text-foreground">{item().title}</Text>
              <PanelStatus message={item().locator} />
              <If when={item().private}><PanelStatus message={t("Private", "私有")} /></If>
              <If when={item().superseded}><PanelStatus message={t("Earlier version", "已被新版替代")} /></If>
              <If when={item().lead_only && !item().superseded}><PanelStatus message={t("Lead only", "仅作线索")} /></If>
              <If when={item().excluded}><PanelStatus message={t("Excluded", "已排除")} /></If>
              <Text class="text-sm text-foreground">{item().excerpt}</Text>
              <PanelStatus message={item().digest} />
              <Each of={study().findings.filter(f => f.dependencies.includes(item().id) || f.counterevidence.includes(item().id))} key={f => f.id}>
                {finding => <PanelStatus message={`${t("Affects", "影响")} · ${finding().text}`} />}
              </Each>
              <If when={editable()}>
                <PanelAction disabled={busy()} label={item().excluded ? t("Restore source", "恢复来源") : t("Exclude source", "排除来源")}
                  onPress={() => void update({ kind: item().excluded ? "restore_source" : "exclude_source", id: item().id })} />
              </If>
            </View>
          }</Each>
          <If when={editable()}>
            <ResearchField {...props} field="source" label={t("Source location", "来源地址")} submit={t("Add source", "添加来源")}
              action={locator => ({ kind: "add_source", locator })} />
          </If>
        </If>
        <If when={section() === "findings"}>
          <If when={!study().findings.length}><PanelEmpty text={t("No findings yet", "暂无结论")} /></If>
          <If when={focused()}><PanelAction label={t("All findings", "所有结论")} onPress={() => focused.set(null)} /></If>
          <Each of={study().findings.filter(item => !focused() || item.id === focused())} key={item => item.id}>{finding =>
            <View class={card()}>
              <PanelStatus message={study().questions.find(item => item.id === finding().question_id)?.text ?? finding().question_id} />
              <PanelStatus message={{ direct: t("Direct evidence", "直接证据"), inference: t("Inference", "推断"),
                disputed: t("Disputed", "有争议"), insufficient: t("Insufficient evidence", "证据不足") }[finding().kind]} />
              <If when={finding().stale}><PanelStatus message={t("Needs review", "待复核")} /></If>
              <Text class="text-sm text-foreground">{finding().text}</Text>
              {citations(() => finding().dependencies, t("Evidence", "证据"))}
              {citations(() => finding().counterevidence, t("Counterevidence", "反证"))}
            </View>
          }</Each>
          <Each of={study().decisions} key={item => item.id}>{decision =>
            <View class={card()}>
              <PanelStatus message={{ approved: t("Approved", "已批准"), denied: t("Denied", "已拒绝"), pending: t("Pending", "等待确认") }[decision().status]} />
              <Text class="text-sm text-foreground">{decision().detail}</Text>
            </View>
          }</Each>
          <Each of={study().reports} key={item => item.id}>{item =>
            <View class={card()}>
              <PanelAction label={item().title} expanded={report() === item().id} onPress={() => report.set(report() === item().id ? null : item().id)} />
              <If when={item().private}><PanelStatus message={t("Private report", "私有报告")} /></If>
              <If when={item().stale}><PanelStatus message={t("Needs review", "待复核")} /></If>
              <If when={report() === item().id}>
                <Text class="text-sm text-foreground">{item().content}</Text>
                <If when={!item().stale}>
                  <PanelAction disabled={busy()} label={t("Export report", "单独导出报告")} onPress={() => void update({ kind: "export_report", id: item().id })} />
                </If>
              </If>
            </View>
          }</Each>
        </If>
      </View>
    </Scroll>
  </View>;
}
