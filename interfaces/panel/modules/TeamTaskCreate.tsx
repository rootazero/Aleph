import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Input, Radio, RadioGroup } from "nsh/base";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

const priorities = [
  { value: "low", en: "Low", zh: "低" },
  { value: "normal", en: "Normal", zh: "普通" },
  { value: "high", en: "High", zh: "高" },
  { value: "critical", en: "Critical", zh: "紧急" },
];

export function TeamTaskCreate(props: {
  sdk: PanelSdk;
  teamId: string;
  chinese: () => boolean;
  onClose(): void;
  onUnavailable(): void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
    sending.set(true);
    try {
      const assignee = owner().trim();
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
      <Text class="font-semibold text-foreground">{t("New task", "新建任务")}</Text>
      <Input accessibilityLabel={t("Task title", "任务标题")} placeholder={t("Title", "标题")} value={subject()}
        onChange={({ value }) => subject.set(value)} disabled={locked()} />
      <Input accessibilityLabel={t("Task description", "任务描述")} placeholder={t("Description", "描述")} value={description()}
        onChange={({ value }) => description.set(value)} disabled={locked()} multiline />
      <Input accessibilityLabel={t("Task owner", "任务负责人")} placeholder={t("Agent ID (optional)", "Agent ID（可选）")} value={owner()}
        onChange={({ value }) => owner.set(value)} disabled={locked()} />
      <RadioGroup accessibilityLabel={t("Task priority", "任务优先级")} class="flex-row flex-wrap gap-2">
        <Each of={priorities} key={(option) => option.value}>
          {(option) => <Radio accessibilityLabel={t(option().en, option().zh)} checked={priority() === option().value} disabled={locked()}
            onChange={({ checked }) => { if (checked) priority.set(option().value); }}><Text>{t(option().en, option().zh)}</Text></Radio>}
        </Each>
      </RadioGroup>
      <If when={unconfirmed()}><Text class="text-destructive">{t("Task creation could not be confirmed.", "无法确认任务已创建。")}</Text></If>
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={props.onClose} disabled={sending()}><Text>{t("Back to tasks", "返回任务")}</Text></Button>
        <Button onPress={() => void create()} disabled={sending() || !subject().trim()}>
          <Text>{unconfirmed() ? t("Retry task creation", "重试创建任务") : t("Create task", "创建任务")}</Text>
        </Button>
      </View>
    </View>
  </Scroll>;
}
