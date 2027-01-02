import { MessageError, messageSignal, type Translator } from "../../i18n";
import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, panelCard, PanelCheck, PanelEmpty, PanelInput, PanelStatus, PanelTabs } from "../../ui";
import { researchSelection, type SourceFeedback } from "./workspaceSelection";
import type { Viewport } from "./Workbench";
import { saveMemoryExport } from "../MemoryExport";
import { newIdempotencyKey } from "../chatIdempotency";
import { acceptResearchUpdate, listResearch, revisionAtLeast, type ResearchAction, type ResearchIdentity, type ResearchSnapshot, type ResearchSummary } from "./research";

type ResearchPaneProps = {
  sdk: PanelSdk;
  sessionKey: string;
  t: Translator;
  run: () => string | null;
  owner(): string | null;
  feedback(): SourceFeedback | undefined;
  setTitle(title: () => string | undefined): void;
  selected: ResearchIdentity | null;
  historyOnly: boolean;
  openHistory(explicit: boolean): void;
  openStudy: (identity: ResearchIdentity) => void;
  viewport: Viewport | null;
  interact?(): void;
  capture(fn: () => Viewport): void;
};

type Section = "questions" | "sources" | "findings";
function progress(state: ResearchSnapshot["state"], t: Translator) {
  return {
    preparing: t("chat.panel.research_pane_preparing"), running: t("chat.panel.research_pane_running"), pausing: t("chat.panel.research_pane_pausing"),
    paused: t("chat.panel.research_pane_paused"), awaiting_approval: t("chat.panel.research_pane_awaiting_approval"), complete: t("chat.panel.research_pane_complete"),
    partial: t("chat.panel.research_pane_partial"), stopped: t("chat.panel.research_pane_stopped"), failed: t("chat.panel.failed"),
  }[state];
}

function needsDraftPause(study: ResearchSnapshot) {
  return study.state === "running" || study.state === "preparing";
}

export function evidenceAction(study: ResearchSnapshot, id: string, t: Translator, current: () => boolean, feedback: SourceFeedback) {
  const selection = researchSelection(study, id, t);
  if (!selection) return;
  const ordinal = study.sources.findIndex(source => source.id === id) + 1;
  return {
    label: `${t("chat.panel.research_pane_return_evidence")} · ${ordinal}`,
    press: () => { if (current()) feedback(selection.ref, selection.summary, current); },
  };
}

export function ResearchPane(props: ResearchPaneProps) {
  const { sdk, sessionKey } = props;
  const { t } = props;
  const history = signal<ResearchSummary[]>([]);
  const snapshot = signal<ResearchSnapshot | null>(null);
  const loading = signal(false);
  const updating = signal<ResearchAction["kind"] | null>(null);
  const error = messageSignal(t);
  const status = messageSignal(props.t);
  const busy = () => loading() || updating() !== null;
  const inputBusy = () => busy() && updating() !== "pause";
  let alive = true;
  let request = 0;
  const manual = props.selected ? props.selected.run_id !== props.run() : props.historyOnly;
  // Notifications carry a minimum revision, but no run identity.
  let notified: string | null = null;
  let selected = props.selected?.generation === sdk.generation && props.selected.session_key === sessionKey ? props.selected : null;
  const current = () => alive && sdk.active() && props.sessionKey === sessionKey;
  const message = (cause: unknown): string | import("../../i18n").MessageRef =>
    cause instanceof MessageError ? cause.ref : cause instanceof Error ? cause.message
      : { key: "chat.panel.research_pane_research_unavailable", args: undefined };
  cleanup(() => { alive = false; });

  // Only a fresh get can confer evidence access. List and update omit session-wide privacy checks.
  const verified = signal<{ item: ResearchSnapshot; owner: string } | null>(null);
  const authorized = () => {
    const read = verified();
    return read && current() && !busy() && read.owner === props.owner() && read.item === snapshot() ? read : null;
  };
  props.setTitle(() => authorized()?.item.brief?.trim());
  function evidence(id: string, mounted: () => boolean) {
    const read = authorized(), feedback = read && props.feedback();
    if (!read || !feedback) return;
    return evidenceAction(read.item, id, t, () => mounted() && read === authorized(), feedback);
  }

  function accept(item: ResearchSnapshot) {
    const { session_key, study_id, revision, run_id } = item;
    const identity = { generation: sdk.generation, session_key, study_id, revision, run_id };
    if (!selected || !acceptResearchUpdate(selected, identity)) return false;
    if (!manual && props.run() && props.run() !== run_id) return false;
    if (notified && !revisionAtLeast(revision, notified)) return false;
    notified = null;
    selected = identity;
    return true;
  }

  async function read() {
    const id = ++request, owner = props.owner();
    verified.set(null);
    loading.set(true);
    error.set("");
    try {
      if (!selected) {
        const items = await listResearch(sdk, sessionKey);
        if (!current() || id !== request) return;
        const match = !manual && items.find(item => item.run_id === props.run());
        if (!match) { history.set(items); return; }
        props.openStudy(match);
        return;
      }
      const item = await sdk.invoke("research.get", { session_key: sessionKey, study_id: selected.study_id }) as ResearchSnapshot;
      if (!current() || id !== request) return;
      if (!accept(item)) throw new MessageError(t, { key: "chat.panel.research_pane_research_changed_refresh_to_review_it", args: undefined });
      snapshot.set(item);
      if (owner && owner === props.owner()) verified.set({ item, owner });
    } catch (cause) {
      if (!current() || id !== request) return;
      snapshot.set(null);
      history.set([]);
      error.set(message(cause));
    } finally {
      if (current() && id === request) loading.set(false);
    }
  }

  cleanup(sdk.on("research.changed", ({ topic, data }) => {
    const change = data as Pick<ResearchIdentity, "session_key" | "study_id" | "revision"> | null;
    if (topic !== "research.changed" || change?.session_key !== sessionKey) return;
    if (selected && change.study_id !== selected.study_id && !props.owner()) return;
    if (selected && change.study_id === selected.study_id) {
      if (!revisionAtLeast(change.revision, notified ?? selected.revision)) return;
      notified = change.revision;
    }
    void read();
  }));
  cleanup(sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void read();
  }));
  let lastOwner = props.owner();
  effect(() => {
    const run = props.run(), owner = props.owner();
    const changed = owner !== lastOwner;
    lastOwner = owner;
    if (!manual && selected && run && run !== selected.run_id) props.openHistory(false);
    else if (request === 0 || (!selected && !manual) || (changed && owner && selected)) void read();
  });

  async function update(action: ResearchAction, saved?: () => void, draftPause = false) {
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
      if (!sameRun()) return false;
      if (action.kind === "export_report") {
        if (!snapshot() || notified || selected?.revision !== revision) return false;
        const { content } = response as { content: string; filename: string };
        const result = await saveMemoryExport(content, "markdown").catch(() => {
          throw new MessageError(t, { key: "chat.panel.research_pane_could_not_save_the_research_report", args: undefined });
        });
        if (sameRun()) status.set(result === "canceled" ? { key: "chat.panel.research_pane_export_canceled", args: undefined } :
          result === "saved" ? { key: "chat.panel.research_pane_report_saved", args: undefined } : { key: "chat.panel.research_pane_download_started", args: undefined });
      } else {
        const item = response as ResearchSnapshot;
        if (!accept(item)) {
          await read();
          return false;
        }
        // Clear the submitted draft before a failed concurrent read can remount its field.
        saved?.();
        if (snapshot()) snapshot.set(item);
        if (!snapshot() || props.owner()) await read();
      }
      return true;
    } catch (cause) {
      if (sameRun()) {
        await read();
        if (sameRun()) {
          // A tool may settle between typing and the pause reaching Core.
          // Retry only a draft pause, on a strictly newer revision of this run.
          if (draftPause && selected && selected.revision !== revision && cause instanceof Error && cause.message.includes("revision conflict")) {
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
    props.interact?.();
    const item = snapshot();
    if (item && needsDraftPause(item) && updating() !== "pause") pendingEdit.set(selected);
  }
  effect(() => {
    const edit = pendingEdit();
    if (!edit || busy()) return;
    pendingEdit.set(null);
    const item = snapshot();
    if (!item || !selected || edit.run_id !== selected.run_id || !acceptResearchUpdate(edit, selected) || !needsDraftPause(item)) return;
    void update({ kind: "pause" }, undefined, true);
  });

  return <View class="flex-1 min-h-0 min-w-0 p-3 gap-2">
    <View class="flex-row flex-wrap gap-1">
      <PanelAction disabled={busy()} onPress={() => props.openHistory(true)} label={t("chat.panel.research_pane_research_history")} />
      <PanelAction tone="quiet" disabled={busy()} onPress={() => void read()} label={t("chat.panel.research_pane_refresh_research")} />
    </View>
    <If when={loading()}><PanelStatus message={t("chat.panel.research_pane_loading_research")} /></If>
    <If when={error()}><PanelStatus error message={error()} /></If>
    <If when={status()}><PanelStatus message={status()} /></If>
    <If when={snapshot()} else={
      <Scroll class="flex-1 min-h-0" scrollbar>
        <If when={!loading() && !error() && !history().length}>
          <PanelEmpty text={t("chat.panel.research_pane_no_research_in_this_conversation_yet")} />
        </If>
        <Each of={history()} key={item => item.study_id}>{item =>
          <PanelAction label={item().brief} disabled={busy()} onPress={() => props.openStudy(item())} />
        }</Each>
      </Scroll>
    }>{study => <Study study={study} evidence={evidence} t={t} busy={busy} inputBusy={inputBusy} update={update} beginEdit={beginEdit}
      viewport={props.viewport} interact={props.interact} capture={props.capture} drafts={sdk.researchDrafts(sessionKey)?.fields ?? new Map()} />}</If>
  </View>;
}

type StudyProps = {
  evidence(id: string, mounted: () => boolean): ReturnType<typeof evidenceAction>;
  viewport: Viewport | null;
  interact?(): void;
  capture(fn: () => Viewport): void;
  study: () => ResearchSnapshot;
  t: Translator;
  busy: () => boolean;
  update: (action: ResearchAction, saved?: () => void) => Promise<boolean>;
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
    await props.update(props.action(submitted.trim()), () => {
      if (props.drafts.get(key) !== submitted) return;
      props.drafts.delete(key);
      draft.set(undefined);
      props.onDraftChange?.();
    });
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
    await update({ kind: "set_scope", local_only: localOnly(), domains: allowed().split(/[,，\s]+/).filter(Boolean) }, () => {
      props.drafts.delete(localKey);
      props.drafts.delete(domainsKey);
      local.set(undefined);
      domains.set(undefined);
    });
  };
  return <View class={`${panelCard()} gap-2 p-3`}>
    <Text class="text-sm font-semibold text-foreground">{t("chat.panel.research_pane_source_scope")}</Text>
    <PanelCheck label={t("chat.panel.research_pane_local_only")} checked={localOnly()} disabled={inputBusy()} change={next => { props.beginEdit(); local.set(next); props.drafts.set(localKey, String(next)); }} />
    <PanelInput accessibilityLabel={t("chat.panel.research_pane_allowed_domains")} value={allowed()} disabled={inputBusy()}
      placeholder={t("chat.panel.research_pane_allowed_domains_separated_by_commas")} onChange={({ value }) => { props.beginEdit(); domains.set(value); props.drafts.set(domainsKey, value); }} />
    <PanelAction label={t("chat.panel.research_pane_save_source_scope")} disabled={disabled()} onPress={() => void save()} />
  </View>;
}

function EvidenceButton(props: Pick<StudyProps, "evidence" | "t"> & { id: string }) {
  let mounted = true;
  cleanup(() => { mounted = false; });
  return <If when={props.evidence(props.id, () => mounted)}>{action =>
    <PanelAction label={props.t("chat.panel.research_pane_return_evidence")} accessibilityLabel={action().label} onPress={action().press} />
  }</If>;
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
        props.interact?.();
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
          ? approve() ? t("chat.panel.research_pane_approve_query") : t("chat.panel.research_pane_deny_query")
          : approve() ? t("chat.panel.research_pane_approve_experiment") : t("chat.panel.research_pane_deny_experiment")}
          onPress={() => void update({ kind: decision().kind === "query" ? "decide_query" : "confirm_experiment",
            id: decision().id, approve: approve() })} />
      }</Each>
    </View>;
  const card = () => `${panelCard()} gap-2 p-3`;
  return <View class="flex-1 min-h-0 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <PanelStatus message={progress(study().state, t)} />
      <PanelStatus message={`${t("chat.panel.research_pane_revision")} ${study().revision}`} />
      <If when={editable() && study().state !== "complete"}>
        <If when={study().state === "paused" || study().state === "partial"} else={
          <PanelAction disabled={busy() || study().state === "pausing"} label={t("chat.panel.research_pane_pause_research")} onPress={() => void update({ kind: "pause" })} />
        }>
          <PanelAction disabled={busy()} label={t("chat.panel.research_pane_resume_research")} onPress={() => void update({ kind: "resume" })} />
        </If>
        <PanelAction tone="danger" disabled={busy()} label={t("chat.panel.research_pane_stop_research")} onPress={() => void update({ kind: "stop" })} />
      </If>
    </View>
    <PanelTabs label={t("chat.panel.research_pane_research_sections")} items={[
      { key: "questions", label: t("chat.panel.research_pane_questions") }, { key: "sources", label: t("chat.panel.research_pane_sources") },
      { key: "findings", label: t("chat.panel.research_pane_findings") },
    ]} selected={section()} select={key => { props.interact?.(); source.set(null); focused.set(null); section.set(key); }} />
    <Scroll class="flex-1 min-h-0" scrollbar contentOffset={{ x: 0, y: initial?.scroll ?? 0 }}
      onScroll={({ offset }) => { if (scroll !== Math.round(offset.y)) props.interact?.(); scroll = Math.round(offset.y); }}>
      <View class="gap-2">
        <Text class="text-base font-semibold text-foreground">{study().brief}</Text>
        <If when={study().reason}>{reason => <PanelStatus message={reason()} />}</If>
        <If when={section() === "questions"}>
          <PanelStatus message={`${t("chat.panel.research_pane_queries")} ${study().budget.queries} · ${t("chat.panel.research_pane_fetches")} ${study().budget.fetches} · ${t("chat.panel.research_pane_experiments")} ${study().budget.experiments}`} />
          <If when={editable()}>
            <Each of={study().decisions.filter(item => item.status === "pending")} key={item => item.id}>{decision =>
              <View class={card()}>
                <Text class="text-sm font-semibold text-foreground">{decision().kind === "query" ? t("chat.panel.research_pane_external_query") : t("chat.panel.research_pane_experiment_plan")}</Text>
                <Text class="text-sm text-foreground">{decision().destination}</Text>
                <Text class="text-sm text-foreground">{decision().detail}</Text>
                <If when={decision().kind === "query"} else={decisionButtons(decision)}>
                  <ResearchField {...props} field={`query:${decision().id}`} initial={decision().detail}
                    onDraftChange={() => draftChanges.set(draftChanges() + 1)}
                    label={t("chat.panel.research_pane_edit_query")} submit={t("chat.panel.research_pane_save_query")}
                    action={terms => ({ kind: "edit_query", id: decision().id, terms })}>
                    {decisionButtons(decision)}
                  </ResearchField>
                </If>
              </View>
            }</Each>
            <If when={batchReady()}>
              <View class="flex-row flex-wrap gap-1">
                <Each of={[true, false]} key={value => String(value)}>{approve =>
                  <PanelAction disabled={busy()} label={approve() ? t("chat.panel.research_pane_approve_all_queries") : t("chat.panel.research_pane_deny_all_queries")}
                    onPress={() => { if (batchReady()) void update({ kind: "decide_queries", ids: pendingQueries().map(d => d.id), approve: approve() }); }} />
                }</Each>
              </View>
            </If>
            <PanelStatus message={t("chat.panel.research_pane_editing_pauses_research_save_your_changes")}/>
          </If>
          <Each of={study().questions} key={item => item.id}>{question =>
            <View class={card()}>
              <Text class="text-sm font-semibold text-foreground">{question().text}</Text>
              {citations(() => [...new Set(study().findings.filter(item => item.question_id === question().id).flatMap(item => item.dependencies))], t("chat.panel.research_pane_source"))}
              <If when={editable()}>
                <ResearchField {...props} field={`edit:${question().id}`} initial={question().text}
                  label={t("chat.panel.research_pane_edit_question")} submit={t("chat.panel.research_pane_save_question")}
                  action={text => ({ kind: "edit_question", id: question().id, text })} />
                <PanelAction tone="danger" disabled={busy()} label={t("chat.panel.research_pane_remove_question")}
                  onPress={() => void update({ kind: "remove_question", id: question().id })} />
              </If>
            </View>
          }</Each>
          <If when={editable()}>
            <ResearchField {...props} field="question" label={t("chat.panel.research_pane_new_question")} submit={t("chat.panel.research_pane_add_question")}
              action={text => ({ kind: "add_question", text })} />
          </If>
        </If>
        <If when={section() === "sources"}>
          <If when={editable()}><SourceScope {...props} /></If>
          <PanelInput accessibilityLabel={t("chat.panel.research_pane_filter_sources")} placeholder={t("chat.panel.research_pane_filter_sources")} value={filter()}
            onChange={({ value }) => { props.interact?.(); source.set(null); filter.set(value); }} />
          <If when={source()}><PanelAction label={t("chat.panel.research_pane_all_sources")} onPress={() => source.set(null)} /></If>
          <If when={!sources().length}><PanelEmpty text={t("chat.panel.research_pane_no_matching_sources")} /></If>
          <Each of={sources()} key={item => item.id}>{item =>
            <View class={card()}>
              <Text class="text-sm font-semibold text-foreground">{item().title}</Text>
              <PanelStatus message={item().locator} />
              <If when={item().private}><PanelStatus message={t("chat.panel.research_pane_private")} /></If>
              <If when={item().superseded}><PanelStatus message={t("chat.panel.research_pane_earlier_version")} /></If>
              <If when={item().lead_only && !item().superseded}><PanelStatus message={t("chat.panel.research_pane_lead_only")} /></If>
              <If when={item().excluded}><PanelStatus message={t("chat.panel.research_pane_excluded")} /></If>
              <Text class="text-sm text-foreground">{item().excerpt}</Text>
              <PanelStatus message={item().digest} />
              <EvidenceButton id={item().id} evidence={props.evidence} t={t} />
              <Each of={study().findings.filter(f => f.dependencies.includes(item().id) || f.counterevidence.includes(item().id))} key={f => f.id}>
                {finding => <PanelStatus message={`${t("chat.panel.research_pane_affects")} · ${finding().text}`} />}
              </Each>
              <If when={editable()}>
                <PanelAction disabled={busy()} label={item().excluded ? t("chat.panel.research_pane_restore_source") : t("chat.panel.research_pane_exclude_source")}
                  onPress={() => void update({ kind: item().excluded ? "restore_source" : "exclude_source", id: item().id })} />
              </If>
            </View>
          }</Each>
          <If when={editable()}>
            <ResearchField {...props} field="source" label={t("chat.panel.research_pane_source_location")} submit={t("chat.panel.research_pane_add_source")}
              action={locator => ({ kind: "add_source", locator })} />
          </If>
        </If>
        <If when={section() === "findings"}>
          <If when={!study().findings.length}><PanelEmpty text={t("chat.panel.research_pane_no_findings_yet")} /></If>
          <If when={focused()}><PanelAction label={t("chat.panel.research_pane_all_findings")} onPress={() => focused.set(null)} /></If>
          <Each of={study().findings.filter(item => !focused() || item.id === focused())} key={item => item.id}>{finding =>
            <View class={card()}>
              <PanelStatus message={study().questions.find(item => item.id === finding().question_id)?.text ?? finding().question_id} />
              <PanelStatus message={{ direct: t("chat.panel.research_pane_direct_evidence"), inference: t("chat.panel.research_pane_inference"),
                disputed: t("chat.panel.research_pane_disputed"), insufficient: t("chat.panel.research_pane_insufficient_evidence") }[finding().kind]} />
              <If when={finding().stale}><PanelStatus message={t("chat.panel.research_pane_needs_review")} /></If>
              <Text class="text-sm text-foreground">{finding().text}</Text>
              {citations(() => finding().dependencies, t("chat.panel.research_pane_evidence"))}
              {citations(() => finding().counterevidence, t("chat.panel.research_pane_counterevidence"))}
            </View>
          }</Each>
          <Each of={study().decisions} key={item => item.id}>{decision =>
            <View class={card()}>
              <PanelStatus message={{ approved: t("chat.panel.research_pane_approved"), denied: t("chat.panel.research_pane_denied"), pending: t("chat.panel.research_pane_pending") }[decision().status]} />
              <Text class="text-sm text-foreground">{decision().detail}</Text>
            </View>
          }</Each>
          <Each of={study().reports} key={item => item.id}>{item =>
            <View class={card()}>
              <PanelAction label={item().title} expanded={report() === item().id} onPress={() => report.set(report() === item().id ? null : item().id)} />
              <If when={item().private}><PanelStatus message={t("chat.panel.research_pane_private_report")} /></If>
              <If when={item().stale}><PanelStatus message={t("chat.panel.research_pane_needs_review")} /></If>
              <If when={report() === item().id}>
                <Text class="text-sm text-foreground">{item().content}</Text>
                <If when={!item().stale}>
                  <PanelAction disabled={busy()} label={t("chat.panel.research_pane_export_report")} onPress={() => void update({ kind: "export_report", id: item().id })} />
                </If>
              </If>
            </View>
          }</Each>
        </If>
      </View>
    </Scroll>
  </View>;
}
