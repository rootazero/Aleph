import { type Translator } from "../i18n";
import { signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSection, PanelSegmented } from "../ui";

const TRIGGERS = [
  { type: "Always", label: (t: Translator) => t("tasks.panel.always") },
  { type: "NonEmpty", label: (t: Translator) => t("tasks.panel.non_empty_result") },
  { type: "Changed", label: (t: Translator) => t("tasks.panel.result_changed") },
  { type: "Contains", label: (t: Translator) => t("tasks.panel.result_contains_text") },
  { type: "GreaterThan", label: (t: Translator) => t("tasks.panel.result_greater_than_a_number") },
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
  t: Translator;
  pending(): boolean;
  onSave(payload: Record<string, unknown>): void;
  onCancel(): void;
}) {
  const initial = props.initial;
  const { t } = props;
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
    <PanelSection>
      <Text class="text-sm font-semibold text-foreground">{initial ? t("tasks.panel.edit_heartbeat_task") : t("tasks.panel.new_heartbeat_task")}</Text>
      <PanelInput accessibilityLabel={t("tasks.panel.heartbeat_task_name")} placeholder={t("tasks.panel.task_name")} value={name()}
        disabled={props.pending()} onChange={({ value }) => name.set(value)} />
      <PanelInput accessibilityLabel={t("tasks.panel.heartbeat_agent_id")} placeholder={t("tasks.panel.agent_identifier")} value={agent()}
        disabled={props.pending()} onChange={({ value }) => agent.set(value)} />
      <PanelInput accessibilityLabel={t("tasks.panel.heartbeat_interval")} placeholder={t("tasks.panel.interval_for_example_5m")} value={interval()}
        disabled={props.pending()} onChange={({ value }) => interval.set(value)} />
      <PanelInput accessibilityLabel={t("tasks.panel.heartbeat_probe_tool")} placeholder={t("tasks.panel.probe_tool_name")} value={tool()}
        disabled={props.pending()} onChange={({ value }) => tool.set(value)} />
      {/* The kit's segmented choice has no disabled state; a pending save ignores presses instead. */}
      <PanelSegmented testIDPrefix="Heartbeat trigger condition" label={t("tasks.panel.heartbeat_trigger_condition")}
        choices={TRIGGERS.map((option) => ({ value: option.type, label: option.label(t) }))}
        selected={trigger()} change={(value) => { if (!props.pending()) trigger.set(value); }} />
      <If when={requiresValue()}>
        <PanelInput accessibilityLabel={t("tasks.panel.heartbeat_trigger_value")} placeholder={trigger() === "Contains" ? t("tasks.panel.text") : t("tasks.panel.number")}
          value={triggerValue()} disabled={props.pending()} onChange={({ value }) => triggerValue.set(value)} />
      </If>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction tone="primary" disabled={!canSave() || props.pending()} onPress={save} label={t("tasks.panel.save_task")} />
        <PanelAction tone="quiet" disabled={props.pending()} onPress={props.onCancel} label={t("common.cancel")} />
      </View>
    </PanelSection>
  );
}
