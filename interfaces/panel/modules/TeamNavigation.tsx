import type { Density } from "../shell/prefs";
import type { Translator } from "../i18n";
import { Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PaneFrame, PanelInput } from "../ui";

export type TeamSummary = {
  id: string;
  name: string;
  status?: string;
  leader_id?: string;
  description?: string;
  member_count?: number;
};

const TEAM_PAGES = [
  ["overview", (t: Translator) => t("teams.panel.page_overview")],
  ["kanban", (t: Translator) => t("teams.panel.page_kanban")],
  ["plan", (t: Translator) => t("teams.panel.page_plan")],
  ["replay", (t: Translator) => t("teams.panel.page_replay")],
  ["workers", (t: Translator) => t("teams.panel.page_workers")],
] as const;

export type TeamPage = typeof TEAM_PAGES[number][0];

export function teamPageTitle(page: TeamPage, t: Translator) {
  return TEAM_PAGES.find(([key]) => key === page)![1](t);
}

export function TeamNavigation(props: {
  density?: () => Density;
  teams: TeamSummary[] | null;
  teamId?: string;
  teamName: string;
  page: TeamPage;
  t: Translator;
  wide: boolean;
  embedded?: boolean;
  scoped: boolean;
  onPage: (page: TeamPage) => void;
  onTeam: (team: TeamSummary) => void;
}) {
  const query = signal("");
  const pages = () => props.scoped ? TEAM_PAGES.filter(([key]) => key !== "workers") : TEAM_PAGES;
  const matches = () => {
    const term = query().trim().toLowerCase();
    return (props.teams ?? []).filter((team) => !term || team.name.toLowerCase().includes(term));
  };

  return <PaneFrame role="navigation" testID="team-navigation" label={props.t("teams.panel.navigation_team_pages")}
    class={props.embedded ? "min-w-0 flex-1 gap-2 border-r-0 px-2 pb-2" : props.wide ? "w-48 gap-2 p-2" : "flex-1 gap-2 p-3"}>
    <View class="shrink-0">
      <Each of={pages()} key={([page]) => page}>{(entry) => <NavigationRow density={props.density?.()}
        label={teamPageTitle(entry()[0], props.t)} selected={props.page === entry()[0]}
        onPress={() => props.onPage(entry()[0])} />}</Each>
    </View>
    <If when={!props.scoped}>
      <View class="min-h-0 flex-1 gap-2 border-t border-sidebar-border pt-2">
        <If when={props.teamName}><View class="shrink-0 px-2" testID="team-current-selection">
          <Text class="text-xs text-muted-foreground">{props.t("teams.panel.navigation_current_team")}</Text>
          <Text class="truncate text-sm text-sidebar-foreground">{props.teamName}</Text>
        </View></If>
        <PanelInput value={query()} accessibilityLabel={props.t("teams.panel.navigation_search_teams")}
          placeholder={props.t("teams.panel.navigation_search_teams")} onChange={({ value }) => query.set(value)} />
        <Scroll class="min-h-0 flex-1" scrollbar>
          <View>
            <Each of={matches()} key={(team) => team.id}>{(team) => <NavigationRow density={props.density?.()}
              label={props.t("teams.panel.navigation_select_team_name", { name: String(team().name) })} selected={props.teamId === team().id}
              accessibilityDescription={team().status === "disbanded" ? props.t("teams.panel.details_disbanded") : props.t("teams.panel.details_active")}
              onPress={() => props.onTeam(team())}>
              <View class={`h-2 w-2 shrink-0 rounded-full ${team().status === "disbanded" ? "bg-muted-foreground" : "bg-emerald-500"}`} />
              <Text class="truncate text-sm text-sidebar-foreground">{team().name}</Text>
            </NavigationRow>}</Each>
            <If when={props.teams && !matches().length}><Text class="p-2 text-sm text-muted-foreground">
              {query().trim() ? props.t("teams.panel.navigation_no_matching_teams") : props.t("teams.panel.directory_no_teams")}
            </Text></If>
          </View>
        </Scroll>
      </View>
    </If>
  </PaneFrame>;
}
