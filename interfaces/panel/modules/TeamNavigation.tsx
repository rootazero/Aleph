import type { Density } from "../shell/prefs";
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
  ["overview", "Overview", "概览"],
  ["kanban", "Kanban", "看板"],
  ["plan", "Plan", "计划"],
  ["replay", "Replay", "回放"],
  ["workers", "ACP Workers", "ACP 执行器"],
] as const;

export type TeamPage = typeof TEAM_PAGES[number][0];

export function teamPageTitle(page: TeamPage, chinese: boolean) {
  const [, english, chineseName] = TEAM_PAGES.find(([key]) => key === page)!;
  return chinese ? chineseName : english;
}

export function TeamNavigation(props: {
  density?: () => Density;
  teams: TeamSummary[] | null;
  teamId?: string;
  teamName: string;
  page: TeamPage;
  chinese: () => boolean;
  wide: boolean;
  embedded?: boolean;
  scoped: boolean;
  onPage: (page: TeamPage) => void;
  onTeam: (team: TeamSummary) => void;
}) {
  const query = signal("");
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const pages = () => props.scoped ? TEAM_PAGES.filter(([key]) => key !== "workers") : TEAM_PAGES;
  const matches = () => {
    const term = query().trim().toLowerCase();
    return (props.teams ?? []).filter((team) => !term || team.name.toLowerCase().includes(term));
  };

  return <PaneFrame role="navigation" testID="team-navigation" label={t("Team pages", "团队页面")}
    class={props.embedded ? "min-w-0 flex-1 gap-2 border-r-0 px-2 pb-2" : props.wide ? "w-48 gap-2 p-2" : "flex-1 gap-2 p-3"}>
    <View class="shrink-0">
      <Each of={pages()} key={([page]) => page}>{(entry) => <NavigationRow density={props.density?.()}
        label={teamPageTitle(entry()[0], props.chinese())} selected={props.page === entry()[0]}
        onPress={() => props.onPage(entry()[0])} />}</Each>
    </View>
    <If when={!props.scoped}>
      <View class="min-h-0 flex-1 gap-2 border-t border-sidebar-border pt-2">
        <If when={props.teamName}><View class="shrink-0 px-2" testID="team-current-selection">
          <Text class="text-xs text-muted-foreground">{t("Current team", "当前团队")}</Text>
          <Text class="truncate text-sm text-sidebar-foreground">{props.teamName}</Text>
        </View></If>
        <PanelInput value={query()} accessibilityLabel={t("Search teams", "搜索团队")}
          placeholder={t("Search teams", "搜索团队")} onChange={({ value }) => query.set(value)} />
        <Scroll class="min-h-0 flex-1" scrollbar>
          <View>
            <Each of={matches()} key={(team) => team.id}>{(team) => <NavigationRow density={props.density?.()}
              label={t(`Select team ${team().name}`, `选择团队 ${team().name}`)} selected={props.teamId === team().id}
              accessibilityDescription={team().status === "disbanded" ? t("Disbanded", "已解散") : t("Active", "活跃")}
              onPress={() => props.onTeam(team())}>
              <View class={`h-2 w-2 shrink-0 rounded-full ${team().status === "disbanded" ? "bg-muted-foreground" : "bg-emerald-500"}`} />
              <Text class="truncate text-sm text-sidebar-foreground">{team().name}</Text>
            </NavigationRow>}</Each>
            <If when={props.teams && !matches().length}><Text class="p-2 text-sm text-muted-foreground">
              {query().trim() ? t("No matching teams", "没有匹配的团队") : t("No teams", "暂无团队")}
            </Text></If>
          </View>
        </Scroll>
      </View>
    </If>
  </PaneFrame>;
}
