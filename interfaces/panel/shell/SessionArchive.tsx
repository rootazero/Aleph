import { cleanup, horizontalSizeClass, signal, Text, View } from "nsh";
import { DatePicker } from "nsh/base";
import { controlSize, PanelAction, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelSegmented, PanelStatus, type SegmentChoice } from "../ui";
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
const statusChoices: readonly SegmentChoice<string>[] = [
  { value: "All", label: "All", chinese: "全部" },
  { value: "Pending", label: "Pending", chinese: "待压缩" },
  { value: "Compressed", label: "Compressed", chinese: "已压缩" },
  { value: "Archived", label: "Archived", chinese: "已归档" },
];

// The kit has no date picker yet: its popup and trigger copy the kit's
// popover surface and neutral action by hand.
const DATE_POPUP = "rounded-(--radius) border border-(--edge) bg-(--float) p-2 shadow-lg";
const dateTrigger = () => `${controlSize()} justify-center rounded-(--radius) border border-border px-2.5 hover:bg-muted`;

function utcDate(value: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return null;
  const date = new Date(`${value}T00:00:00Z`);
  if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== value) return null;
  return date.getTime() / 1000;
}

export function SessionArchive(props: { sdk: PanelSdk; onChatOpened: () => void; chinese?: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const width = signal(0);
  const statusLabel = (value: string) => ({
    all: t("All", "全部"), pending: t("Pending", "待压缩"),
    compressed: t("Compressed", "已压缩"), archived: t("Archived", "已归档"),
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
      <Text class="text-lg text-foreground">{t("Session history", "会话历史")}</Text>
      <View class={wide() ? "flex-row items-start gap-3" : "gap-2"}>
        <View class={wide() ? "w-3/5 min-w-0 shrink gap-2" : detailOpen() ? "hidden" : "gap-2"}>
          <If when={!search()} else={
            <SessionArchiveSearch sdk={props.sdk} agentId={filters().agent_id ?? ""} onClose={() => search.set(false)}
              onSelect={select} chinese={props.chinese} />
          }>
            <PanelAction class="self-start" onPress={() => search.set(true)} label={t("Search session history", "搜索会话历史")} />
            <PanelInput accessibilityLabel={t("Session history agent", "会话历史代理")} placeholder={t("Agent ID", "代理 ID")} value={agent()} onChange={({ value }) => agent.set(value)} />
            <PanelInput accessibilityLabel={t("Session history workspace", "会话历史工作区")} placeholder={t("Workspace ID", "工作区 ID")} value={workspace()} onChange={({ value }) => workspace.set(value)} />
            <View class="flex-row items-center gap-2">
              <PanelInput class="flex-1" accessibilityLabel={t("Session history start date", "会话历史起始日期")}
                placeholder={t("From YYYY-MM-DD (UTC)", "起始日期 YYYY-MM-DD（UTC）")} value={startDate()} onChange={({ value }) => startDate.set(value)} />
              <DatePicker accessibilityLabel={t("Choose start date", "选择起始日期")} value={utcDate(startDate()) === null ? null : startDate()}
                onChange={({ value }) => { if (typeof value === "string") startDate.set(value); }}
                popupClass={DATE_POPUP} itemClass="rounded p-1 text-sm text-foreground selected:bg-accent"
                trigger={<View class={dateTrigger()}><Text class="text-sm text-foreground">{t("Calendar", "日历")}</Text></View>} />
            </View>
            <View class="flex-row items-center gap-2">
              <PanelInput class="flex-1" accessibilityLabel={t("Session history end date", "会话历史截止日期")}
                placeholder={t("Through YYYY-MM-DD (UTC)", "截止日期 YYYY-MM-DD（UTC）")} value={endDate()} onChange={({ value }) => endDate.set(value)} />
              <DatePicker accessibilityLabel={t("Choose end date", "选择截止日期")} value={utcDate(endDate()) === null ? null : endDate()}
                onChange={({ value }) => { if (typeof value === "string") endDate.set(value); }}
                popupClass={DATE_POPUP} itemClass="rounded p-1 text-sm text-foreground selected:bg-accent"
                trigger={<View class={dateTrigger()}><Text class="text-sm text-foreground">{t("Calendar", "日历")}</Text></View>} />
            </View>
            <If when={invalidDates()}><PanelStatus error message={t("Enter valid dates in YYYY-MM-DD order.", "请输入有效日期（YYYY-MM-DD），起始日期须早于或等于截止日期。")} /></If>
            <PanelSegmented label="Session status" chineseLabel="会话状态" chinese={props.chinese?.() ?? false}
              choices={statusChoices} selected={status()} change={(value) => status.set(value)} />
            <View class="flex-row flex-wrap gap-2">
              <PanelAction tone="primary" onPress={submit} disabled={busy()} label={t("Filter session history", "筛选会话历史")} />
              <PanelAction onPress={clear} disabled={busy()} label={t("Clear session history filters", "清除会话历史筛选条件")} />
            </View>
            <If when={busy()}><PanelStatus message={t("Loading session history…", "正在加载会话历史…")} /></If>
            <If when={error()}>
              <PanelStatus error message={t("Session history is unavailable.", "无法读取会话历史。")} />
              <PanelAction class="self-start" onPress={() => void load(offset())} label={t("Retry session history", "重试读取会话历史")} />
            </If>
            <If when={result()}>
              <PanelMeta numeric>{`${result()?.total} ${t(result()?.total === 1 ? "session" : "sessions", "个会话")}`}</PanelMeta>
              <If when={result()?.sessions.length === 0}><PanelEmpty text={t("No sessions match these filters.", "没有符合筛选条件的会话。")} /></If>
              <Each of={result()?.sessions ?? []} key={(row) => row.session_id}>
                {(row) => <PanelSection gap="gap-1">
                  <Text class={preview() === row().session_id ? "text-primary" : "text-foreground"}>{row().session_id}</Text>
                  <Text class="text-sm text-muted-foreground">{archiveDate(row().started_at, props.chinese?.() ?? false)}</Text>
                  <Text class="text-sm text-muted-foreground">{`${row().agent_id} · ${statusLabel(row().compression_status)}`}</Text>
                  <Text class="text-sm text-muted-foreground">{`${row().message_count} ${t("messages", "条消息")} · ${row().tool_call_count} ${t("tool calls", "次工具调用")}`}</Text>
                  <If when={row().ended_at != null}>
                    <Text class="text-sm text-muted-foreground">{`${t("Ended", "结束于")} ${archiveDate(row().ended_at ?? 0, props.chinese?.() ?? false)}`}</Text>
                  </If>
                  <If when={row().duration_seconds != null}>
                    <Text class="text-sm text-muted-foreground">{`${row().duration_seconds} ${t("seconds", "秒")}`}</Text>
                  </If>
                  {row().workspace_id && <Text class="text-sm text-muted-foreground">{row().workspace_id}</Text>}
                  <PanelAction class="self-start" accessibilityLabel={t(`Preview archived session ${row().session_id}`, `预览归档会话 ${row().session_id}`)}
                    onPress={() => select(row().session_id)} label={t("Preview transcript", "预览对话记录")} />
                </PanelSection>}
              </Each>
              <View class="flex-row flex-wrap items-center gap-2">
                <PanelAction onPress={() => void load(offset() - pageSize)} disabled={offset() === 0}
                  label={t("Previous session history page", "上一页会话历史")} />
                <Text class="text-sm text-muted-foreground">{t(`Page ${offset() / pageSize + 1}`, `第 ${offset() / pageSize + 1} 页`)}</Text>
                <PanelAction onPress={() => void load(offset() + pageSize)} disabled={!result()?.has_more}
                  label={t("Next session history page", "下一页会话历史")} />
              </View>
            </If>
          </If>
        </View>
        <If when={wide() || detailOpen()}>
          <View class={wide() ? "flex-1 min-w-0 gap-2" : "gap-2"}>
            <If when={wide() && !preview()}><PanelEmpty text={t("Select a session to view details", "选择会话以查看详情")} /></If>
            <Each of={preview() ? [preview() as string] : []} key={(id) => id}>
              {(id) => <SessionArchivePreview sdk={props.sdk} sessionId={id()} chinese={props.chinese}
                onClose={wide() ? undefined : () => detailOpen.set(false)} onChatOpened={props.onChatOpened} />}
            </Each>
          </View>
        </If>
      </View>
    </View>
  );
}
