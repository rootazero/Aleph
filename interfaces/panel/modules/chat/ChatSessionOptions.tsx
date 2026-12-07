import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { ComposerChoice, ComposerPopover, composerActionClass } from "./ComposerPopover";
import { modeLabel, readModeCatalog } from "./modeCommands";

const LABELS: Record<string, [string, string]> = {
  on: ["开启", "On"], off: ["关闭", "Off"],
  plan: ["规划", "Plan"], ask: ["询问", "Ask"], auto: ["自动", "Auto"], full: ["完全访问", "Full access"],
};

const TITLES = { mode: ["模式", "Mode"], exec_tier: ["执行权限", "Execution permissions"], memory: ["记忆", "Memory"] } as const;
const CATALOG_KEYS = { mode: "modes", exec_tier: "session_tiers", memory: "memory_modes" } as const;
type SessionOption = keyof typeof TITLES;

const DESCRIPTIONS: Record<SessionOption, Record<string, [string, string]>> = {
  mode: {
    chat: ["轻量对话。按需发现桌面、浏览器和其他工具。", "Lightweight conversation with additional tools available on demand."],
    work: ["使用标准工具集完成多步骤工作。", "Multi-step work with the standard tool set."],
    code: ["优先提供开发工具，按需发现其他工具。", "Prioritize development tools and discover others as needed."],
    design: ["优先提供设计与原型工具。", "Prioritize design and prototyping tools."],
  },
  exec_tier: {
    plan: ["先调查并制定计划，等待批准后再执行。", "Investigate and plan, then wait for approval to execute."],
    ask: ["更改前请求批准，允许只读操作。", "Ask before making changes and allow read-only actions."],
    auto: ["自动执行常规操作，不可逆操作仍需批准。", "Run routine actions automatically and ask before irreversible actions."],
    full: ["跳过此档审批，沙箱的命令限制仍适用。", "Skip tier approvals while sandbox command restrictions still apply."],
  },
  memory: {
    on: ["把长期记忆、笔记索引和按需召回加入提示词。", "Include curated memory, the note index, and relevant recall in the prompt."],
    off: ["从提示词省略记忆，仍可使用记忆工具。", "Omit memory from the prompt and keep memory tools available."],
  },
};

const NOTES: Record<SessionOption, [string, string]> = {
  mode: ["执行权限决定审批。模式从下一轮生效。", "Execution permissions govern approvals. Mode changes apply from the next turn."],
  exec_tier: ["所有档位都受沙箱命令限制。", "Sandbox command restrictions apply at every tier."],
  memory: ["仅控制提示词中的记忆，从下一轮生效。", "Controls memory in the prompt from the next turn."],
};

export function ChatSessionOptions(props: {
  sdk: PanelSdk;
  kind: SessionOption;
  value: string | null;
  select: (value: string | null) => Promise<boolean>;
  inherited?: (value: string | null) => void;
  disabled: boolean;
  fixed?: boolean;
  chinese: boolean;
}) {
  const opened = signal(false);
  const options = signal<{ choices: { id: string }[]; inherited: string | null } | null>(null);
  const failed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const language = () => props.chinese ? 0 : 1;
  const title = () => TITLES[props.kind][language()];
  const describe = (value: string) => {
    const copy = DESCRIPTIONS[props.kind];
    return Object.hasOwn(copy, value) ? copy[value][language()] : undefined;
  };
  const name = (value: string | null) => {
    if (!value) return props.chinese ? "默认" : "Default";
    if (props.kind === "mode") return modeLabel(value, props.chinese);
    return Object.hasOwn(LABELS, value) ? LABELS[value][language()] : value;
  };

  async function open() {
    const request = ++generation;
    opened.set(true);
    options.set(null);
    failed.set(false);
    try {
      if (props.kind === "mode") {
        const { modes, inherited } = await readModeCatalog(props.sdk);
        if (request === generation && props.sdk.active()) {
          options.set({ choices: modes, inherited });
          props.inherited?.(inherited);
        }
        return;
      }
      const catalog = await props.sdk.invoke("config.get_tool_permissions") as (
        Partial<Record<SessionOption, string>> & Partial<Record<typeof CATALOG_KEYS[SessionOption], { id: string }[]>>
      ) | null;
      if (request !== generation || !props.sdk.active()) return;
      const choices = catalog?.[CATALOG_KEYS[props.kind]];
      if (!Array.isArray(choices)) throw new Error("Missing session options");
      const inherited = catalog?.[props.kind] ?? null;
      options.set({ choices, inherited });
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  function close() {
    generation += 1;
    opened.set(false);
  }

  async function pick(value: string | null) {
    if (!props.disabled && await props.select(value) && props.sdk.active()) close();
  }

  return (
    <ComposerPopover open={opened()} change={(next) => { if (next && !props.disabled && !props.fixed) void open(); else close(); }}
      trigger={
        <Button class={`${composerActionClass} flex-row items-center gap-1`} disabled={props.disabled || props.fixed}>
          <Text class="text-xs text-foreground">{title()} · {name(props.value)}{props.fixed ? (props.chinese ? "（固定）" : " (fixed)") : ""}</Text>
          <If when={!props.fixed}><WorkbenchIcon name={opened() ? "expand" : "collapse"} color="muted-foreground" /></If>
        </Button>
      }>
        <View class="gap-1">
          <Text class="px-2 pt-1 text-xs font-semibold text-foreground">{title()}</Text>
          <Scroll class="max-h-72" scrollbar>
            <If when={options()}>
              <ComposerChoice disabled={props.disabled} onPress={() => void pick(null)} selected={props.value === null}
                title={`${props.chinese ? "跟随默认" : "Use default"} · ${name(options()?.inherited ?? null)}`} />
              <Each of={options()?.choices ?? []} key={(choice) => choice.id}>
                {(choice) => <ComposerChoice accessibilityLabel={`${title()} ${name(choice().id)}`} disabled={props.disabled}
                  selected={choice().id === props.value} title={name(choice().id)} description={describe(choice().id)}
                  onPress={() => void pick(choice().id)} />}
              </Each>
            </If>
            <If when={failed()}>
              <ComposerChoice title={props.chinese ? "选项读取失败，重试" : "Could not load options. Retry"} onPress={() => void open()} />
            </If>
            <If when={!failed() && options() === null}>
              <Text class="px-2 py-1 text-xs text-muted-foreground">{props.chinese ? "正在读取选项…" : "Loading options…"}</Text>
            </If>
          </Scroll>
          <Text class="border-t border-border px-2 pt-2 text-xs text-muted-foreground">{NOTES[props.kind][language()]}</Text>
          <Button class="self-end rounded-md px-2 py-1 hover:bg-muted focus-visible:bg-muted" onPress={close}>
            <Text class="text-xs text-foreground">{props.chinese ? "关闭" : "Close"}</Text>
          </Button>
        </View>
    </ComposerPopover>
  );
}
