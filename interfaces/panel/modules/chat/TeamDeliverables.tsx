import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CONTROL } from "../../shell/panelLook";
import type { PanelSdk } from "../../shell/sdk";

type Deliverable = { artifact_id: string; title: string; agent_id: string; content: string };

export function TeamDeliverables(props: { sdk: PanelSdk; teamId: string; chinese: () => boolean }) {
  const rows = signal<Deliverable[] | null>(null);
  const failed = signal(false);
  let request = 0;
  async function refresh() {
    const revision = ++request;
    const scope = props.sdk.connectionScope();
    const current = () => revision === request && props.sdk.active() && props.sdk.connectionScope() === scope;
    try {
      const result = await props.sdk.invokeOnConnection("teams.chat.thread", { team_id: props.teamId });
      if (!current()) return;
      const items = (result as { items?: unknown[] } | null)?.items;
      if (!Array.isArray(items)) throw new Error("Invalid team thread");
      rows.set(items.filter((item): item is Deliverable => {
        const row = item as Partial<Deliverable> & { kind?: string } | null;
        return row?.kind === "artifact" && typeof row.artifact_id === "string" &&
          typeof row.title === "string" && typeof row.agent_id === "string" && typeof row.content === "string";
      }));
      failed.set(false);
    } catch {
      if (current()) {
        rows.set(null);
        failed.set(true);
      }
    }
  }
  void refresh();
  const stopTeamUpdates = props.sdk.on("team.changed", ({ data }) => {
    const event = data as { team_id?: unknown; change?: unknown } | null;
    if (event?.team_id !== props.teamId) return;
    request++;
    rows.set(null);
    if (event?.change !== "deleted") void refresh();
  });
  cleanup(() => { request++; stopTeamUpdates(); });
  return <Scroll class="min-h-0 flex-1 p-3">
    <Button class={PANEL_CONTROL} onPress={() => void refresh()}>
      <Text>{props.chinese() ? "刷新交付物" : "Refresh deliverables"}</Text>
    </Button>
    <If when={failed()}><Text class="text-destructive" accessibilityLiveRegion="polite">
      {props.chinese() ? "无法读取团队交付物。" : "Could not load team deliverables."}
    </Text></If>
    <If when={!failed() && rows()?.length === 0}>
      <Text>{props.chinese() ? "暂无团队交付物。" : "No team deliverables."}</Text>
    </If>
    <Each of={rows() ?? []} key={(row) => row.artifact_id}>{(row) => (
      <View class="gap-1 border-b border-border py-2">
        <Text class="font-semibold">{row().title}</Text>
        <Text class="text-muted-foreground">{row().agent_id}</Text>
        <Text>{row().content}</Text>
      </View>
    )}</Each>
  </Scroll>;
}
