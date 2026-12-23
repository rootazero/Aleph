import type { Translator } from "../i18n";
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
  t: Translator;
}) {
  const query = signal("");
  const matches = signal<Match[] | null>(null);
  const busy = signal(false);
  const error = signal(false);
  const { t } = props;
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
      <PanelAction tone="quiet" class="self-start" onPress={props.onClose} label={t("archive.panel.back_to_session_filters")} />
      <Text class="text-lg text-foreground">{t("archive.panel.search_archived_transcripts")}</Text>
      <If when={props.agentId}><Text class="text-sm text-muted-foreground">{`${t("archive.panel.agent")} · ${props.agentId}`}</Text></If>
      <PanelInput accessibilityLabel={t("archive.panel.archive_search_query")} placeholder={t("archive.panel.search_terms")} value={query()}
        onChange={({ value }) => query.set(value)} />
      <PanelAction tone="primary" class="self-start" onPress={() => void search()}
        disabled={busy() || !query().trim() || [...query().trim()].length > 256} label={t("archive.panel.search_transcripts")} />
      <If when={busy()}><PanelStatus message={t("archive.panel.searching_archived_transcripts")} /></If>
      <If when={error()}><PanelStatus error message={t("archive.panel.archive_search_is_unavailable")} /></If>
      <If when={matches()?.length === 0}><PanelEmpty text={t("archive.panel.no_archived_transcripts_match")} /></If>
      <Each of={matches() ?? []} key={(match) => match.session_id}>
        {(match) => <PanelSection gap="gap-1">
          <Text class="text-sm text-foreground">{match().session_id}</Text>
          <Text class="text-sm text-muted-foreground">{`${match().agent_id} · ${archiveDate(match().started_at, t)}`}</Text>
          <Text class="text-sm text-muted-foreground">{match().excerpt}</Text>
          <PanelAction class="self-start" accessibilityLabel={t("archive.panel.preview_search_result_session_id", { session_id: String(match().session_id) })}
            onPress={() => props.onSelect(match().session_id)} label={t("archive.panel.preview_transcript")} />
        </PanelSection>}
      </Each>
    </View>
  );
}
