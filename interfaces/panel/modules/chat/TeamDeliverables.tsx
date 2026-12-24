import type { Translator } from "../../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelStatus } from "../../ui";
import type { TeamTask } from "../teamTasks";
import type { PanelSdk } from "../../shell/sdk";

type Deliverable = { artifact_id?: string; task_id?: string; run_id?: string; title: string; agent_id: string; content: string };

export function TeamDeliverables(props: { sdk: PanelSdk; teamId: string; onOpenTask(runId: string, taskId: string): void; t: Translator }) {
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
      const artifacts = items.filter((item): item is Deliverable => {
        const row = item as Partial<Deliverable> & { kind?: string } | null;
        return row?.kind === "artifact" && typeof row.artifact_id === "string" &&
          typeof row.title === "string" && typeof row.agent_id === "string" && typeof row.content === "string";
      });
      // Thread content falls back to the task description when no result exists.
      const text: Deliverable[] = [];
      if (items.some(item => (item as { kind?: string })?.kind === "task")) {
        const reply = await props.sdk.invokeOnConnection("teams.list_tasks", { team_id: props.teamId }) as { tasks: TeamTask[] };
        if (!current()) return;
        for (const task of reply.tasks) {
          if (task.run_id && task.result?.trim()) text.push({ task_id: task.id, run_id: task.run_id,
            title: task.subject, agent_id: task.owner ?? "", content: task.result });
        }
      }
      rows.set([...artifacts, ...text]);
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
  const stopRunUpdates = props.sdk.on(`team.${props.teamId}.`, ({ topic }) => {
    if (topic.endsWith(".system") || topic.includes(".task.")) void refresh();
  });
  cleanup(() => { request++; stopTeamUpdates(); stopRunUpdates(); });
  return <Scroll class="min-h-0 flex-1 p-3">
    <PanelAction class="self-start" onPress={() => void refresh()}
      label={props.t("teams.panel.deliverables_refresh_deliverables")} />
    <If when={failed()}>
      <PanelStatus error message={props.t("teams.panel.deliverables_could_not_load_team_deliverables")} />
    </If>
    <If when={!failed() && rows()?.length === 0}>
      <PanelEmpty text={props.t("teams.panel.deliverables_no_team_deliverables")} />
    </If>
    <Each of={rows() ?? []} key={(row) => row.artifact_id ? `artifact:${row.artifact_id}` : `task:${row.task_id}`}>{(row) => (
      <View class="gap-1 border-b border-border py-2">
        <Text class="text-sm font-semibold text-foreground">{row().title}</Text>
        <Text class="text-xs text-muted-foreground">{row().agent_id}</Text>
        <Text class="text-base text-foreground">{row().content}</Text>
        <If when={row().task_id && row().run_id}>
          <PanelAction class="self-start" label={props.t("teams.panel.deliverables_view_task")}
            onPress={() => props.onOpenTask(row().run_id!, row().task_id!)} />
        </If>
      </View>
    )}</Each>
  </Scroll>;
}
