import { signal, Text, View } from "nsh";
import { Button, Radio, RadioGroup } from "nsh/base";
import { PanelInput } from "../shell/panelLook";

const TRIGGERS = [
  { type: "Always", label: "Always", chinese: "总是" },
  { type: "NonEmpty", label: "Non-empty result", chinese: "结果非空" },
  { type: "Changed", label: "Result changed", chinese: "结果变化" },
  { type: "Contains", label: "Result contains text", chinese: "结果包含文本" },
  { type: "GreaterThan", label: "Result greater than a number", chinese: "结果大于指定数值" },
] as const;

type TriggerType = typeof TRIGGERS[number]["type"];
type Trigger = { type: TriggerType; value?: string | number };
export type HeartbeatProbe = {
  tool_name: string;
  tool_params?: unknown;
  trigger_condition?: Trigger;
};

export type HeartbeatTask = {
  id: string;
  name: string;
  agent_id: string;
  enabled: boolean;
  interval_ms: number;
  probe: HeartbeatProbe;
  state: {
    next_due_ms?: number | null;
    running_at_ms?: number | null;
    last_probe_at_ms?: number | null;
    consecutive_errors: number;
    last_error?: string | null;
  };
};

export function HeartbeatEditor(props: {
  initial: HeartbeatTask | null;
  chinese?: () => boolean;
  pending(): boolean;
  onSave(payload: Record<string, unknown>): void;
  onCancel(): void;
}) {
  const initial = props.initial;
  const t = (english: string, zh: string) => props.chinese?.() ? zh : english;
  const name = signal(initial?.name ?? "");
  const agent = signal(initial?.agent_id ?? "main");
  const interval = signal(initial ? `${initial.interval_ms}ms` : "5m");
  const originalInterval = interval();
  const tool = signal(initial?.probe.tool_name ?? "");
  const trigger = signal<TriggerType>(initial?.probe.trigger_condition?.type ?? "Always");
  const triggerValue = signal(String(initial?.probe.trigger_condition?.value ?? ""));
  const requiresValue = () => trigger() === "Contains" || trigger() === "GreaterThan";
  const validValue = () => !requiresValue() || (triggerValue().trim() !== "" &&
    (trigger() !== "GreaterThan" || Number.isFinite(Number(triggerValue()))));
  const canSave = () => name().trim() && agent().trim() && interval().trim() && tool().trim() && validValue();

  function save() {
    if (props.pending() || !canSave()) return;
    const payload: Record<string, unknown> = { name: name().trim() };
    if (!initial || agent().trim() !== initial.agent_id) payload.agent_id = agent().trim();
    if (interval() !== originalInterval || !initial) payload.interval = interval().trim();
    const condition: Trigger = { type: trigger() };
    if (condition.type === "Contains") condition.value = triggerValue().trim();
    if (condition.type === "GreaterThan") condition.value = Number(triggerValue());
    const originalTrigger = initial?.probe.trigger_condition;
    if (!initial || initial.probe.tool_name !== tool().trim() ||
        (originalTrigger?.type ?? "Always") !== condition.type || originalTrigger?.value !== condition.value) {
      payload.probe = {
        ...initial?.probe,
        tool_name: tool().trim(),
        trigger_condition: condition,
      };
    }
    props.onSave(payload);
  }

  return (
    <View class="gap-2 rounded-lg border border-border p-3">
      <Text class="font-semibold">{initial ? t("Edit Heartbeat task", "编辑心跳任务") : t("New Heartbeat task", "新建心跳任务")}</Text>
      <PanelInput accessibilityLabel={t("Heartbeat task name", "心跳任务名称")} placeholder={t("Task name", "任务名称")} value={name()}
        disabled={props.pending()} onChange={({ value }) => name.set(value)} />
      <PanelInput accessibilityLabel={t("Heartbeat agent ID", "心跳任务 Agent ID")} placeholder="Agent ID" value={agent()}
        disabled={props.pending()} onChange={({ value }) => agent.set(value)} />
      <PanelInput accessibilityLabel={t("Heartbeat interval", "心跳间隔")} placeholder={t("Interval (for example, 5m)", "间隔，例如 5m")} value={interval()}
        disabled={props.pending()} onChange={({ value }) => interval.set(value)} />
      <PanelInput accessibilityLabel={t("Heartbeat probe tool", "心跳探针工具")} placeholder={t("Probe tool name", "探针工具名称")} value={tool()}
        disabled={props.pending()} onChange={({ value }) => tool.set(value)} />
      <RadioGroup accessibilityLabel={t("Heartbeat trigger condition", "心跳触发条件")} class="flex-row flex-wrap gap-2">
        <Each of={TRIGGERS} key={(option) => option.type}>
          {(option) => (
            <Radio accessibilityLabel={t(option().label, option().chinese)} checked={trigger() === option().type} disabled={props.pending()}
              onChange={({ checked }) => { if (checked) trigger.set(option().type); }}>
              <Text>{t(option().label, option().chinese)}</Text>
            </Radio>
          )}
        </Each>
      </RadioGroup>
      <If when={requiresValue()}>
        <PanelInput accessibilityLabel={t("Heartbeat trigger value", "心跳触发值")} placeholder={trigger() === "Contains" ? t("Text", "文本") : t("Number", "数值")}
          value={triggerValue()} disabled={props.pending()} onChange={({ value }) => triggerValue.set(value)} />
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={!canSave() || props.pending()} onPress={save}><Text>{t("Save task", "保存任务")}</Text></Button>
        <Button disabled={props.pending()} onPress={props.onCancel}><Text>{t("Cancel", "取消")}</Text></Button>
      </View>
    </View>
  );
}
