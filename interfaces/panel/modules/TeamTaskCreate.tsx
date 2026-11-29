import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Input, Radio, RadioGroup } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

const priorities = [
  { value: "low", label: "Low" },
  { value: "normal", label: "Normal" },
  { value: "high", label: "High" },
  { value: "critical", label: "Critical" },
];

export function TeamTaskCreate(props: {
  sdk: PanelSdk;
  teamId: string;
  onClose(): void;
  onUnavailable(): void;
}) {
  const subject = signal("");
  const description = signal("");
  const priority = signal("normal");
  const sending = signal(false);
  const unconfirmed = signal(false);
  let idempotencyKey: string | undefined;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => !disposed && props.sdk.active();
  const locked = () => sending() || unconfirmed();

  async function create() {
    const title = subject().trim();
    if (!current() || sending() || !title) return;
    idempotencyKey ??= newIdempotencyKey();
    sending.set(true);
    try {
      const reply = await props.sdk.invoke("teams.create_task", {
        team_id: props.teamId, subject: title, description: description(), priority: priority(),
        idempotency_key: idempotencyKey,
      }) as { task?: { id?: string; team_id?: string } };
      if (!current()) return;
      if (typeof reply?.task?.id !== "string" || !reply.task.id || reply.task.team_id !== props.teamId) {
        throw new Error("Invalid created task response.");
      }
      props.onClose();
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        props.onUnavailable();
      } else {
        unconfirmed.set(true);
      }
    } finally {
      if (current()) sending.set(false);
    }
  }

  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3">
      <Text class="font-semibold text-foreground">New task</Text>
      <Input accessibilityLabel="Task title" placeholder="Title" value={subject()}
        onChange={({ value }) => subject.set(value)} disabled={locked()} />
      <Input accessibilityLabel="Task description" placeholder="Description" value={description()}
        onChange={({ value }) => description.set(value)} disabled={locked()} multiline />
      <RadioGroup accessibilityLabel="Task priority" class="flex-row flex-wrap gap-2">
        <Each of={priorities} key={(option) => option.value}>
          {(option) => <Radio accessibilityLabel={option().label} checked={priority() === option().value} disabled={locked()}
            onChange={({ checked }) => { if (checked) priority.set(option().value); }}><Text>{option().label}</Text></Radio>}
        </Each>
      </RadioGroup>
      <If when={unconfirmed()}><Text class="text-destructive">Task creation could not be confirmed.</Text></If>
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={props.onClose} disabled={sending()}><Text>Back to tasks</Text></Button>
        <Button onPress={() => void create()} disabled={sending() || !subject().trim()}>
          <Text>{unconfirmed() ? "Retry task creation" : "Create task"}</Text>
        </Button>
      </View>
    </View>
  </Scroll>;
}
