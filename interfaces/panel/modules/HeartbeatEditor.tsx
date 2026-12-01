import { signal, Text, View } from "nsh";
import { Button, Input, Radio, RadioGroup } from "nsh/base";

const TRIGGERS = [
  { type: "Always", label: "Always" },
  { type: "NonEmpty", label: "Non-empty result" },
  { type: "Changed", label: "Result changed" },
  { type: "Contains", label: "Result contains text" },
  { type: "GreaterThan", label: "Result greater than a number" },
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
  state: { next_due_ms?: number | null; consecutive_errors: number };
};

export function HeartbeatEditor(props: {
  initial: HeartbeatTask | null;
  pending(): boolean;
  onSave(payload: Record<string, unknown>): void;
  onCancel(): void;
}) {
  const initial = props.initial;
  const name = signal(initial?.name ?? "");
  const agent = signal(initial?.agent_id ?? "default");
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
    if (!initial) payload.agent_id = agent().trim();
    if (interval() !== originalInterval || !initial) payload.interval = interval().trim();
    const condition: Trigger = { type: trigger() };
    if (condition.type === "Contains") condition.value = triggerValue().trim();
    if (condition.type === "GreaterThan") condition.value = Number(triggerValue());
    const originalTrigger = initial?.probe.trigger_condition;
    if (!initial || initial.probe.tool_name !== tool().trim() ||
        originalTrigger?.type !== condition.type || originalTrigger.value !== condition.value) {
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
      <Text class="font-semibold">{initial ? "Edit Heartbeat task" : "New Heartbeat task"}</Text>
      <Input accessibilityLabel="Heartbeat task name" placeholder="Task name" value={name()}
        onChange={({ value }) => name.set(value)} />
      <If when={!initial}>
        <Input accessibilityLabel="Heartbeat agent ID" placeholder="Agent ID" value={agent()}
          onChange={({ value }) => agent.set(value)} />
      </If>
      <Input accessibilityLabel="Heartbeat interval" placeholder="Interval (for example, 5m)" value={interval()}
        onChange={({ value }) => interval.set(value)} />
      <Input accessibilityLabel="Heartbeat probe tool" placeholder="Probe tool name" value={tool()}
        onChange={({ value }) => tool.set(value)} />
      <RadioGroup accessibilityLabel="Heartbeat trigger condition" class="flex-row flex-wrap gap-2">
        <Each of={TRIGGERS} key={(option) => option.type}>
          {(option) => (
            <Radio accessibilityLabel={option().label} checked={trigger() === option().type}
              onChange={({ checked }) => { if (checked) trigger.set(option().type); }}>
              <Text>{option().label}</Text>
            </Radio>
          )}
        </Each>
      </RadioGroup>
      <If when={requiresValue()}>
        <Input accessibilityLabel="Heartbeat trigger value" placeholder={trigger() === "Contains" ? "Text" : "Number"}
          value={triggerValue()} onChange={({ value }) => triggerValue.set(value)} />
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={!canSave() || props.pending()} onPress={save}><Text>Save task</Text></Button>
        <Button disabled={props.pending()} onPress={props.onCancel}><Text>Cancel</Text></Button>
      </View>
    </View>
  );
}
