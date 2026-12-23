import type { Translator } from "../i18n";
import { cleanup, horizontalSizeClass, signal, Text, View } from "nsh";
import { PanelAction, PanelDatePicker, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelSegmented, PanelStatus } from "../ui";
import { archiveDate } from "./SessionArchiveFormat";
import { SessionArchivePreview } from "./SessionArchivePreview";
import { SessionArchiveSearch } from "./SessionArchiveSearch";
import type { PanelSdk } from "./sdk";

type SessionRow = {
  session_id: string;
  agent_id: string;
  workspace_id: string | null;
  started_at: number;
  ended_at: number | null;
  duration_seconds: number | null;
  message_count: number;
  tool_call_count: number;
  compression_status: string;
};
type Filters = {
  agent_id?: string;
  workspace_id?: string;
  start_date?: number;
  end_date?: number;
  compression_status?: string;
};
type Page = { sessions: SessionRow[]; has_more: boolean; total: number };
const pageSize = 20;
const statusChoices = [
  { value: "All", label: (t: Translator) => t("archive.panel.all") },
  { value: "Pending", label: (t: Translator) => t("archive.panel.pending") },
  { value: "Compressed", label: (t: Translator) => t("archive.panel.compressed") },
  { value: "Archived", label: (t: Translator) => t("archive.panel.archived") },
];

function utcDate(value: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return null;
  const date = new Date(`${value}T00:00:00Z`);
  if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== value) return null;
  return date.getTime() / 1000;
}

export function SessionArchive(props: { sdk: PanelSdk; onChatOpened: () => void; t: Translator }) {
  const { t } = props;
  const width = signal(0);
  const statusLabel = (value: string) => ({
    all: t("archive.panel.all"), pending: t("archive.panel.pending"),
    compressed: t("archive.panel.compressed"), archived: t("archive.panel.archived"),
  })[value.toLowerCase()] ?? value;
  const wide = () => horizontalSizeClass() !== "compact" && width() >= 660;
  const detailOpen = signal(false);
  const result = signal<Page | null>(null);
  const preview = signal<string | null>(null);
  const search = signal(false);
  const offset = signal(0);
  const agent = signal("");
  const workspace = signal("");
  const startDate = signal("");
  const endDate = signal("");
  const invalidDates = signal(false);
  const status = signal("All");
  const busy = signal(false);
  const error = signal(false);
  const filters = signal<Filters>({});
  let generation = 0;
  cleanup(() => { generation += 1; });
  cleanup(props.sdk.onInvalidate(() => { generation += 1; busy.set(false); }));

  async function load(nextOffset: number, nextFilters = filters()) {
    if (busy() || !props.sdk.active()) return;
    const attempt = ++generation;
    filters.set(nextFilters);
    offset.set(nextOffset);
    result.set(null);
    error.set(false);
    busy.set(true);
    try {
      const page = await props.sdk.invoke("memory.sessions.summary", {
        ...nextFilters, limit: pageSize, offset: nextOffset,
      }) as Page;
      if (attempt !== generation || !props.sdk.active()) return;
      if (!Array.isArray(page?.sessions) || typeof page.has_more !== "boolean"
        || !Number.isSafeInteger(page.total) || page.total < 0) {
        throw new Error("Invalid archived session page");
      }
      result.set(page);
    } catch {
      if (attempt === generation && props.sdk.active()) error.set(true);
    } finally {
      if (attempt === generation && props.sdk.active()) busy.set(false);
    }
  }

  function submit() {
    const next: Filters = {};
    if (agent().trim()) next.agent_id = agent().trim();
    if (workspace().trim()) next.workspace_id = workspace().trim();
    const start = startDate().trim();
    const end = endDate().trim();
    const from = utcDate(start);
    const through = utcDate(end);
    const invalid = (start !== "" && from === null) || (end !== "" && through === null)
      || (from !== null && through !== null && from > through);
    invalidDates.set(invalid);
    if (invalid) return;
    if (from !== null) next.start_date = from;
    if (through !== null) next.end_date = through + 86_399;
    if (status() !== "All") next.compression_status = status().toLowerCase();
    void load(0, next);
  }

  function clear() {
    agent.set("");
    workspace.set("");
    startDate.set("");
    endDate.set("");
    invalidDates.set(false);
    status.set("All");
    void load(0, {});
  }

  function select(id: string) {
    preview.set(id);
    detailOpen.set(true);
  }

  void load(0);

  return (
    <View class="gap-2" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <Text class="text-lg text-foreground">{t("archive.panel.session_history")}</Text>
      <View class={wide() ? "flex-row items-start gap-3" : "gap-2"}>
        <View class={wide() ? "w-3/5 min-w-0 shrink gap-2" : detailOpen() ? "hidden" : "gap-2"}>
          <If when={!search()} else={
            <SessionArchiveSearch sdk={props.sdk} agentId={filters().agent_id ?? ""} onClose={() => search.set(false)}
              onSelect={select} t={t} />
          }>
            <PanelAction class="self-start" onPress={() => search.set(true)} label={t("archive.panel.search_session_history")} />
            <PanelInput accessibilityLabel={t("archive.panel.session_history_agent")} placeholder={t("archive.panel.agent_id")} value={agent()} onChange={({ value }) => agent.set(value)} />
            <PanelInput accessibilityLabel={t("archive.panel.session_history_workspace")} placeholder={t("archive.panel.workspace_identifier")} value={workspace()} onChange={({ value }) => workspace.set(value)} />
            <View class="flex-row items-center gap-2">
              <PanelInput class="flex-1" accessibilityLabel={t("archive.panel.session_history_start_date")}
                placeholder={t("archive.panel.from_yyyy_mm_dd_utc")} value={startDate()} onChange={({ value }) => startDate.set(value)} />
              <PanelDatePicker accessibilityLabel={t("archive.panel.choose_start_date")} value={utcDate(startDate()) === null ? null : startDate()}
                onChange={({ value }) => { if (typeof value === "string") startDate.set(value); }} caption={t("archive.panel.calendar")} />
            </View>
            <View class="flex-row items-center gap-2">
              <PanelInput class="flex-1" accessibilityLabel={t("archive.panel.session_history_end_date")}
                placeholder={t("archive.panel.through_yyyy_mm_dd_utc")} value={endDate()} onChange={({ value }) => endDate.set(value)} />
              <PanelDatePicker accessibilityLabel={t("archive.panel.choose_end_date")} value={utcDate(endDate()) === null ? null : endDate()}
                onChange={({ value }) => { if (typeof value === "string") endDate.set(value); }} caption={t("archive.panel.calendar")} />
            </View>
            <If when={invalidDates()}><PanelStatus error message={t("archive.panel.enter_valid_dates_in_yyyy_mm_dd_order")} /></If>
            <PanelSegmented label={t("archive.panel.session_status")} testIDPrefix="Session status"
              choices={statusChoices.map(({value, label}) => ({value, label: label(t)}))} selected={status()} change={(value) => status.set(value)} />
            <View class="flex-row flex-wrap gap-2">
              <PanelAction tone="primary" onPress={submit} disabled={busy()} label={t("archive.panel.filter_session_history")} />
              <PanelAction onPress={clear} disabled={busy()} label={t("archive.panel.clear_session_history_filters")} />
            </View>
            <If when={busy()}><PanelStatus message={t("archive.panel.loading_session_history")} /></If>
            <If when={error()}>
              <PanelStatus error message={t("archive.panel.session_history_is_unavailable")} />
              <PanelAction class="self-start" onPress={() => void load(offset())} label={t("archive.panel.retry_session_history")} />
            </If>
            <If when={result()}>
              <PanelMeta numeric>{t("archive.panel.session_count", { count: result()?.total ?? 0 })}</PanelMeta>
              <If when={result()?.sessions.length === 0}><PanelEmpty text={t("archive.panel.no_sessions_match_these_filters")} /></If>
              <Each of={result()?.sessions ?? []} key={(row) => row.session_id}>
                {(row) => <PanelSection gap="gap-1">
                  <Text class={preview() === row().session_id ? "text-primary" : "text-foreground"}>{row().session_id}</Text>
                  <Text class="text-sm text-muted-foreground">{archiveDate(row().started_at, t)}</Text>
                  <Text class="text-sm text-muted-foreground">{`${row().agent_id} · ${statusLabel(row().compression_status)}`}</Text>
                  <Text class="text-sm text-muted-foreground">{[t("archive.panel.message_count", { count: row().message_count }), t("archive.panel.tool_call_count", { count: row().tool_call_count })].join(" · ")}</Text>
                  <If when={row().ended_at != null}>
                    <Text class="text-sm text-muted-foreground">{`${t("archive.panel.ended")} ${archiveDate(row().ended_at ?? 0, t)}`}</Text>
                  </If>
                  <If when={row().duration_seconds != null}>
                    <Text class="text-sm text-muted-foreground">{t("archive.panel.second_count", { count: row().duration_seconds ?? 0 })}</Text>
                  </If>
                  {row().workspace_id && <Text class="text-sm text-muted-foreground">{row().workspace_id}</Text>}
                  <PanelAction class="self-start" accessibilityLabel={t("archive.panel.preview_archived_session_session_id", { session_id: String(row().session_id) })}
                    onPress={() => select(row().session_id)} label={t("archive.panel.preview_transcript")} />
                </PanelSection>}
              </Each>
              <View class="flex-row flex-wrap items-center gap-2">
                <PanelAction onPress={() => void load(offset() - pageSize)} disabled={offset() === 0}
                  label={t("archive.panel.previous_session_history_page")} />
                <Text class="text-sm text-muted-foreground">{t("archive.panel.page_value1", { value1: String(offset() / pageSize + 1) })}</Text>
                <PanelAction onPress={() => void load(offset() + pageSize)} disabled={!result()?.has_more}
                  label={t("archive.panel.next_session_history_page")} />
              </View>
            </If>
          </If>
        </View>
        <If when={wide() || detailOpen()}>
          <View class={wide() ? "flex-1 min-w-0 gap-2" : "gap-2"}>
            <If when={wide() && !preview()}><PanelEmpty text={t("archive.panel.select_a_session_to_view_details")} /></If>
            <Each of={preview() ? [preview() as string] : []} key={(id) => id}>
              {(id) => <SessionArchivePreview sdk={props.sdk} sessionId={id()} t={t}
                onClose={wide() ? undefined : () => detailOpen.set(false)} onChatOpened={props.onChatOpened} />}
            </Each>
          </View>
        </If>
      </View>
    </View>
  );
}
