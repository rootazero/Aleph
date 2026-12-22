import type { Translator } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSegmented, PanelStatus } from "../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

const priorities = (t: Translator) => [
  { value: "low", label: t("teams.panel.priority_low") },
  { value: "normal", label: t("teams.panel.priority_normal") },
  { value: "high", label: t("teams.panel.priority_high") },
  { value: "critical", label: t("teams.panel.priority_critical") },
];

export function TeamTaskCreate(props: {
  sdk: PanelSdk;
  teamId: string;
  t: Translator;
  onClose(): void;
  onUnavailable(): void;
}) {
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
      <Text class="text-sm font-semibold text-foreground">{props.t("teams.panel.task_create_new_task")}</Text>
      <PanelInput accessibilityLabel={props.t("teams.panel.task_create_task_title")} placeholder={props.t("teams.panel.task_create_title_required")} value={subject()}
        onChange={({ value }) => subject.set(value)} disabled={locked()} />
      <PanelInput accessibilityLabel={props.t("teams.panel.task_create_task_description")} placeholder={props.t("teams.panel.task_create_describe_the_work_and_acceptance_criteria")} value={description()}
        onChange={({ value }) => description.set(value)} disabled={locked()} multiline />
      <PanelInput accessibilityLabel={props.t("teams.panel.task_create_task_owner")} placeholder={props.t("teams.panel.task_create_agent_id_optional")}
        value={owner()} onChange={({ value }) => owner.set(value)} disabled={locked()} />
      {/* `PanelSegmented` has no disabled state: a locked form ignores the press instead. */}
      <PanelSegmented testIDPrefix="Task priority" label={props.t("teams.panel.priority")} choices={priorities(props.t)}
        selected={priority()} change={(value) => { if (!locked()) priority.set(value); }} />
      <If when={unconfirmed()}><PanelStatus error message={props.t("teams.panel.task_create_task_creation_could_not_be_confirmed")} /></If>
      <View class="flex-row flex-wrap gap-2">
        <PanelAction tone="quiet" onPress={props.onClose} disabled={sending()} label={props.t("teams.panel.task_create_back_to_tasks")} />
        <PanelAction tone="primary" onPress={() => void create()} disabled={sending() || !subject().trim()} busy={sending()}
          label={sending() ? props.t("teams.panel.task_create_creating_task") : unconfirmed() ? props.t("teams.panel.task_create_retry_task_creation") : props.t("teams.panel.task_create_create_task")} />
      </View>
    </View>
  </Scroll>;
}
