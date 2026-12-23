import type { Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PANEL_DIVIDER, PanelAction, PanelEmpty, PanelMeta, PanelSection } from "../ui";
import type { PanelSdk } from "../shell/sdk";

const CAPACITY = 30;
const ACTIVITIES: Readonly<Record<string, (t: Translator) => string>> = {
  "presence.joined": t => t("dashboard.panel.a_client_connected"),
  "presence.left": t => t("dashboard.panel.a_client_disconnected"),
  "stream.run_complete": t => t("dashboard.panel.agent_run_completed"),
  "stream.run_error": t => t("dashboard.panel.agent_run_failed"),
  "run.subagent_tree": t => t("dashboard.panel.subagent_tree_updated"),
  "projects.changed": t => t("dashboard.panel.project_updated"),
  "cron.job.changed": t => t("dashboard.panel.scheduled_job_updated"),
  "loop.wakeup.changed": t => t("dashboard.panel.session_wakeup_updated"),
  "approval.requested": t => t("dashboard.panel.approval_requested"),
  "approval.resolved": t => t("dashboard.panel.approval_resolved"),
  "approval.expired": t => t("dashboard.panel.approval_expired"),
};

type Activity = { id: number; title: (t: Translator) => string; time: number };

export function DashboardActivity(props: { sdk: PanelSdk; t: Translator; openLogs: () => void }) {
  const { t } = props;
  const rows = signal<Activity[]>([]);
  let nextId = 0;
  for (const topic of Object.keys(ACTIVITIES)) {
    cleanup(props.sdk.on(topic, (event) => {
      if (event.topic !== topic || !props.sdk.active()) return;
      const timestamp = (event.data as { timestamp?: unknown } | null)?.timestamp;
      const time = typeof timestamp === "number" && Number.isFinite(timestamp) && Math.abs(timestamp) <= 8.64e15
        ? timestamp : Date.now();
      rows.set([{ id: nextId++, title: ACTIVITIES[topic], time }, ...rows().slice(0, CAPACITY - 1)]);
    }));
  }
  const time = (value: number) => new Date(value).toLocaleTimeString(t.locale());

  return <PanelSection>
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Text class="text-sm font-semibold text-foreground">{t("dashboard.panel.recent_activity")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction tone="quiet" onPress={() => rows.set([])} disabled={rows().length === 0}
          label={t("dashboard.panel.clear_activity")} />
        <PanelAction onPress={props.openLogs} label={t("dashboard.panel.view_all_logs")} />
      </View>
    </View>
    <If when={rows().length > 0} else={<PanelEmpty text={t("dashboard.panel.no_recent_activity")} />}>
      <Each of={rows()} key={(row) => row.id}>
        {(row) => <View class={`flex-row items-center justify-between gap-2 border-t ${PANEL_DIVIDER} py-1.5`}>
          <Text class="min-w-0 flex-1 text-sm text-foreground">{row().title(t)}</Text>
          <PanelMeta numeric>{time(row().time)}</PanelMeta>
        </View>}
      </Each>
    </If>
  </PanelSection>;
}
