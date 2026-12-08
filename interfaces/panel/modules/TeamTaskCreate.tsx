import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Radio, RadioGroup } from "nsh/base";
import { PANEL_CHOICE, PanelAction, PanelInput } from "../shell/panelLook";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

const priorities = [
  { value: "low", label: "Low", zh: "低" },
  { value: "normal", label: "Normal", zh: "普通" },
  { value: "high", label: "High", zh: "高" },
  { value: "critical", label: "Critical", zh: "紧急" },
];

export function TeamTaskCreate(props: {
  sdk: PanelSdk;
  teamId: string;
  chinese: () => boolean;
  onClose(): void;
  onUnavailable(): void;
}) {
  const tr = (en: string, zh: string) => props.chinese() ? zh : en;
  const subject = signal("");
  const description = signal("");
  const owner = signal("");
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
    const assignee = owner().trim();
    sending.set(true);
    try {
      const reply = await props.sdk.invoke("teams.create_task", {
        team_id: props.teamId, subject: title, description: description(), priority: priority(),
        ...(assignee ? { owner: assignee } : {}), idempotency_key: idempotencyKey,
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
      <Text class="font-semibold text-foreground">{tr("New task", "新建任务")}</Text>
      <PanelInput accessibilityLabel={tr("Task title", "任务标题")} placeholder={tr("Title (required)", "标题（必填）")} value={subject()}
        onChange={({ value }) => subject.set(value)} disabled={locked()} />
      <PanelInput accessibilityLabel={tr("Task description", "任务描述")} placeholder={tr("Describe the work and acceptance criteria", "描述任务内容和验收标准")} value={description()}
        onChange={({ value }) => description.set(value)} disabled={locked()} multiline />
      <PanelInput accessibilityLabel={tr("Task owner", "任务负责人")} placeholder={tr("Agent ID (optional)", "Agent ID（可选）")}
        value={owner()} onChange={({ value }) => owner.set(value)} disabled={locked()} />
      <RadioGroup accessibilityLabel={tr("Task priority", "任务优先级")} class="flex-row flex-wrap gap-2">
        <Each of={priorities} key={(option) => option.value}>
          {(option) => <Radio class={PANEL_CHOICE} accessibilityLabel={tr(option().label, option().zh)} checked={priority() === option().value} disabled={locked()}
            onChange={({ checked }) => { if (checked) priority.set(option().value); }}><Text>{tr(option().label, option().zh)}</Text></Radio>}
        </Each>
      </RadioGroup>
      <If when={unconfirmed()}><Text class="text-destructive">{tr("Task creation could not be confirmed.", "任务创建结果未确认。")}</Text></If>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction tone="quiet" onPress={props.onClose} disabled={sending()}><Text>{tr("Back to tasks", "返回任务")}</Text></PanelAction>
        <PanelAction tone="primary" onPress={() => void create()} disabled={sending() || !subject().trim()} busy={sending()}>
          <Text>{sending() ? tr("Creating task…", "正在创建任务…") : unconfirmed() ? tr("Retry task creation", "重试创建任务") : tr("Create task", "创建任务")}</Text>
        </PanelAction>
      </View>
    </View>
  </Scroll>;
}
