import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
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
      <Button onPress={props.onClose}><Text>{t("Back to session filters", "返回会话筛选")}</Text></Button>
      <Text class="text-lg text-foreground">{t("Search archived transcripts", "搜索已归档对话")}</Text>
      <If when={props.agentId}><Text class="text-sm text-muted-foreground">{`${t("Agent", "代理")} · ${props.agentId}`}</Text></If>
      <Input accessibilityLabel={t("Archive search query", "归档搜索词")} placeholder={t("Search terms", "搜索词")} value={query()}
        onChange={({ value }) => query.set(value)} />
      <Button onPress={() => void search()} disabled={busy() || !query().trim() || [...query().trim()].length > 256}>
        <Text>{t("Search transcripts", "搜索对话记录")}</Text>
      </Button>
      <If when={busy()}><Text>{t("Searching archived transcripts…", "正在搜索已归档对话…")}</Text></If>
      <If when={error()}><Text>{t("Archive search is unavailable.", "无法搜索会话归档。")}</Text></If>
      <If when={matches()?.length === 0}><Text>{t("No archived transcripts match.", "没有符合条件的已归档对话。")}</Text></If>
      <Each of={matches() ?? []} key={(match) => match.session_id}>
        {(match) => <View class="gap-1 rounded-md border border-border p-2">
          <Text>{match().session_id}</Text>
          <Text class="text-sm text-muted-foreground">{`${match().agent_id} · ${archiveDate(match().started_at, props.chinese?.() ?? false)}`}</Text>
          <Text class="text-sm text-muted-foreground">{match().excerpt}</Text>
          <Button accessibilityLabel={t(`Preview search result ${match().session_id}`, `预览搜索结果 ${match().session_id}`)} onPress={() => props.onSelect(match().session_id)}>
            <Text>{t("Preview transcript", "预览对话记录")}</Text>
          </Button>
        </View>}
      </Each>
    </View>
  );
}
