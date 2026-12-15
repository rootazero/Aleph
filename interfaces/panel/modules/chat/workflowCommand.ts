import type { CommandGroup } from "./ChatCommands";

// The command word only decides whether to skip the mode-alias lookup.
// Core owns the syntax (including malformed arguments) and admission.
export function isWorkflowCommand(input: string): boolean {
  return /^\s*\/workflow(?:\s|$)/i.test(input);
}

export function chatTurnInput(message: string, receipt?: string) {
  return typeof receipt === "string" && receipt ? { message, retry_message_id: receipt } : { message };
}

export function gatewayChoices(group: CommandGroup, chinese: boolean) {
  if (group.is_namespace) {
    return (group.children ?? []).map(({ name, hint, param_hint }) => ({ syntax: `/${group.name} ${name}`, hint, param_hint }));
  }
  if (group.name === "workflow") {
    return [
      { syntax: "/workflow", param_hint: chinese ? "[请求]" : "[request]",
        hint: chinese ? "不带参数查看用法、模板和本会话运行，或描述要启动的工作流" : "Show usage, templates and session runs, or describe a workflow to start" },
      { syntax: "/workflow run", param_hint: chinese ? "<名称> [输入]" : "<name> [input]",
        hint: chinese ? "运行已保存的模板，无需团队" : "Start a saved template without a team" },
    ];
  }
  return [{ syntax: `/${group.name}`, hint: group.hint, param_hint: group.param_hint }];
}
