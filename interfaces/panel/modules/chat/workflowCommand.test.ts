import { createTranslator } from "../../i18n";
import { expect, test } from "nsh/test";
import { chatTurnInput, gatewayChoices, isWorkflowCommand } from "./workflowCommand";

const en = createTranslator(() => "en");
const zh = createTranslator(() => "zh-Hans");

test("workflow_command_roundtrip preserves the user's text and only echoes a Core receipt on retry", () => {
  for (const text of ["/workflow", " /WORKFLOW\t run  MixedCase  {\"input\":\"原文\"}\n ",
    "/workflow run", "/workflow 分两组检查\n  保留输出  ", "/workflow cancel",
    "Track these three tasks", "Send three subagents in parallel", "Explain Workflow without starting it"]) {
    expect(chatTurnInput(text)).toEqual({ message: text });
    expect(chatTurnInput(text, "opaque.receipt")).toEqual({ message: text, retry_message_id: "opaque.receipt" });
    expect(chatTurnInput(text)).toEqual({ message: text });
  }
});

test("only the exact workflow word bypasses mode discovery, even with invalid arguments", () => {
  for (const text of ["/workflow", " /WorkFlow\t run", "/workflow\n请检查", "/workflow --bad"]) {
    expect(isWorkflowCommand(text)).toBe(true);
  }
  for (const text of ["/workflow_step_review", "/workflows", "/mode workflow", "Use /workflow", "parallel checks"]) {
    expect(isWorkflowCommand(text)).toBe(false);
  }
});

test("workflow completion offers help, a free request and a saved template without changing other commands", () => {
  const command = { name: "workflow", hint: "Workflow", is_namespace: false };
  for (const chinese of [true, false]) {
    const choices = gatewayChoices(command, chinese ? zh : en);
    expect(choices.map((choice) => choice.syntax)).toEqual(["/workflow", "/workflow run"]);
    expect(choices[0].param_hint).toBe(chinese ? "[请求]" : "[request]");
    expect(choices[1].param_hint).toBe(chinese ? "<名称> [输入]" : "<name> [input]");
  }
  expect(gatewayChoices({ ...command, name: "other", param_hint: "[text]" }, en)).toEqual([
    { syntax: "/other", hint: "Workflow", param_hint: "[text]" },
  ]);
  expect(gatewayChoices({ ...command, is_namespace: true, children: [
    { name: "step_review", hint: "Review a step", param_hint: "<step>" },
  ] }, en)).toEqual([{ syntax: "/workflow step_review", hint: "Review a step", param_hint: "<step>" }]);
});
