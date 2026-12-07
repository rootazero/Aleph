import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CARD, PANEL_CONTROL, PANEL_DIVIDER } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";

const CAPACITY = 30;
const ACTIVITIES: Readonly<Record<string, readonly [string, string]>> = {
  "presence.joined": ["A client connected", "客户端已连接"],
  "presence.left": ["A client disconnected", "客户端已断开"],
  "stream.run_complete": ["Agent run completed", "Agent 运行已完成"],
  "stream.run_error": ["Agent run failed", "Agent 运行失败"],
  "run.subagent_tree": ["Subagent tree updated", "子 Agent 树已更新"],
  "projects.changed": ["Project updated", "项目已更新"],
  "cron.job.changed": ["Scheduled job updated", "定时任务已更新"],
  "loop.wakeup.changed": ["Session wakeup updated", "会话唤醒已更新"],
  "approval.requested": ["Approval requested", "收到审批请求"],
  "approval.resolved": ["Approval resolved", "审批已处理"],
  "approval.expired": ["Approval expired", "审批已过期"],
};

type Activity = { id: number; title: readonly [string, string]; time: number };

export function DashboardActivity(props: { sdk: PanelSdk; chinese: () => boolean; openLogs: () => void }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
  const time = (value: number) => new Date(value).toLocaleTimeString(props.chinese() ? "zh-CN" : "en-US");

  return <View class={`${PANEL_CARD} gap-2 p-3`}>
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Text class="font-semibold text-foreground">{t("Recent activity", "近期活动")}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button class={PANEL_CONTROL} onPress={() => rows.set([])} disabled={rows().length === 0}>
          <Text>{t("Clear activity", "清除活动")}</Text>
        </Button>
        <Button class={PANEL_CONTROL} onPress={props.openLogs}><Text>{t("View all logs", "查看全部日志")}</Text></Button>
      </View>
    </View>
    <If when={rows().length > 0} else={<Text class="text-muted-foreground">{t("No recent activity", "暂无近期活动")}</Text>}>
      <Each of={rows()} key={(row) => row.id}>
        {(row) => <View class={`flex-row items-center justify-between gap-2 border-t ${PANEL_DIVIDER} py-1.5`}>
          <Text class="min-w-0 flex-1 text-sm text-foreground">{row().title[props.chinese() ? 1 : 0]}</Text>
          <Text class="text-xs text-muted-foreground">{time(row().time)}</Text>
        </View>}
      </Each>
    </If>
  </View>;
}
