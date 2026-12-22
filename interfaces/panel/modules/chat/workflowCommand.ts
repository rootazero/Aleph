import type { Translator } from "../../i18n";
import type { CommandGroup } from "./ChatCommands";

// The command word only decides whether to skip the mode-alias lookup.
// Core owns the syntax (including malformed arguments) and admission.
export function isWorkflowCommand(input: string): boolean {
  return /^\s*\/workflow(?:\s|$)/i.test(input);
}

export function chatTurnInput(message: string, receipt?: string) {
  return typeof receipt === "string" && receipt ? { message, retry_message_id: receipt } : { message };
}

export function gatewayChoices(group: CommandGroup, t: Translator) {
  if (group.is_namespace) {
    return (group.children ?? []).map(({ name, ...choice }) => ({ syntax: `/${group.name} ${name}`, ...choice }));
  }
  if (group.name === "workflow") {
    return [
      { syntax: "/workflow", param_hint: t("chat.panel.workflow_command_request"),
        hint: t("chat.panel.workflow_command_show_usage_templates_and_session_runs") },
      { syntax: "/workflow run", param_hint: t("chat.panel.workflow_command_name_input"),
        hint: t("chat.panel.workflow_command_start_a_saved_template_without_a") },
    ];
  }
  const { name, hint, param_hint, internal_id, source_type } = group;
  return [{ syntax: `/${name}`, hint, param_hint, ...(internal_id ? { internal_id, source_type } : {}) }];
}
