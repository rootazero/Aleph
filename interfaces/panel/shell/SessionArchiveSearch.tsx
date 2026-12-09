import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelInput, PanelSection, PanelStatus } from "../ui";
import { archiveDate } from "./SessionArchiveFormat";
import type { PanelSdk } from "./sdk";

type Match = { session_id: string; agent_id: string; started_at: number; excerpt: string };

export function SessionArchiveSearch(props: {
  sdk: PanelSdk;
  agentId: string;
  onClose: () => void;
  onSelect: (id: string) => void;
  chinese?: () => boolean;
}) {
  const query = signal("");
  const matches = signal<Match[] | null>(null);
  const busy = signal(false);
  const error = signal(false);
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  let alive = true;
  cleanup(() => { alive = false; });
  cleanup(props.sdk.onInvalidate(() => busy.set(false)));

  async function search() {
    const value = query().trim();
    if (busy() || !value || !props.sdk.active()) return;
    busy.set(true);
    error.set(false);
    matches.set(null);
    try {
      const response = await props.sdk.invoke("memory.sessions.search_summary", {
        query: value, limit: 20, ...(props.agentId ? { agent_id: props.agentId } : {}),
      }) as { results: Match[] };
      if (!alive || !props.sdk.active()) return;
      if (!Array.isArray(response?.results)) throw new Error("Invalid archive search result");
      matches.set(response.results);
    } catch {
      if (alive && props.sdk.active()) error.set(true);
    } finally {
      if (alive && props.sdk.active()) busy.set(false);
    }
  }

  return (
    <View class="gap-2">
      <PanelAction tone="quiet" class="self-start" onPress={props.onClose} label={t("Back to session filters", "返回会话筛选")} />
      <Text class="text-lg text-foreground">{t("Search archived transcripts", "搜索已归档对话")}</Text>
      <If when={props.agentId}><Text class="text-sm text-muted-foreground">{`${t("Agent", "代理")} · ${props.agentId}`}</Text></If>
      <PanelInput accessibilityLabel={t("Archive search query", "归档搜索词")} placeholder={t("Search terms", "搜索词")} value={query()}
        onChange={({ value }) => query.set(value)} />
      <PanelAction tone="primary" class="self-start" onPress={() => void search()}
        disabled={busy() || !query().trim() || [...query().trim()].length > 256} label={t("Search transcripts", "搜索对话记录")} />
      <If when={busy()}><PanelStatus message={t("Searching archived transcripts…", "正在搜索已归档对话…")} /></If>
      <If when={error()}><PanelStatus error message={t("Archive search is unavailable.", "无法搜索会话归档。")} /></If>
      <If when={matches()?.length === 0}><PanelEmpty text={t("No archived transcripts match.", "没有符合条件的已归档对话。")} /></If>
      <Each of={matches() ?? []} key={(match) => match.session_id}>
        {(match) => <PanelSection gap="gap-1">
          <Text class="text-sm text-foreground">{match().session_id}</Text>
          <Text class="text-sm text-muted-foreground">{`${match().agent_id} · ${archiveDate(match().started_at, props.chinese?.() ?? false)}`}</Text>
          <Text class="text-sm text-muted-foreground">{match().excerpt}</Text>
          <PanelAction class="self-start" accessibilityLabel={t(`Preview search result ${match().session_id}`, `预览搜索结果 ${match().session_id}`)}
            onPress={() => props.onSelect(match().session_id)} label={t("Preview transcript", "预览对话记录")} />
        </PanelSection>}
      </Each>
    </View>
  );
}
