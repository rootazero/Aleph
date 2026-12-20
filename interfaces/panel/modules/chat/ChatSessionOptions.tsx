import { cleanup, effect, Scroll, signal, Text, untracked, View, type Signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { PanelAction } from "../../ui";
import { ComposerChoice, ComposerPopover, ComposerTool, type ComposerToolDisplay } from "./ComposerPopover";
import { modeLabel } from "./modeCommands";
import type { ModeCatalog } from "./sessionModes";

const TIER_LABELS: Record<string, [string, string]> = {
  plan: ["规划", "Plan"], ask: ["询问", "Ask"], auto: ["自动", "Auto"], full: ["完全访问", "Full access"],
};

function executionTierLabel(id: string, chinese: boolean) {
  return Object.hasOwn(TIER_LABELS, id) ? TIER_LABELS[id][chinese ? 0 : 1] : id;
}

export async function readExecutionTierCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as {
    exec_tier?: string; session_tiers?: { id: string }[];
  } | null;
  if (!Array.isArray(catalog?.session_tiers)) throw new Error("Missing execution tiers");
  return { choices: catalog.session_tiers, inherited: catalog.exec_tier ?? null };
}

const TITLES = { mode: ["模式", "Mode"], exec_tier: ["执行权限", "Execution permissions"] } as const;
type SessionOption = keyof typeof TITLES;

const DESCRIPTIONS: Record<SessionOption, Record<string, [string, string]>> = {
  mode: {
    auto: ["根据每轮任务自动选择模式。", "Choose a mode for each turn based on the task."],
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
};

const NOTES: Record<SessionOption, [string, string]> = {
  mode: ["执行权限决定审批。模式从下一轮生效。", "Execution permissions govern approvals. Mode changes apply from the next turn."],
  exec_tier: ["所有档位都受沙箱命令限制。", "Sandbox command restrictions apply at every tier."],
};

export function ChatSessionOptions(props: {
  toolDisplay?: ComposerToolDisplay;
  sdk: PanelSdk;
  kind: SessionOption;
  value: string | null;
  select: (value: string | null) => Promise<boolean>;
  inheritedMode?: Signal<string | null>;
  loadModes?: () => Promise<ModeCatalog | null>;
  disabled: boolean;
  fixed?: boolean;
  chinese: boolean;
  open?: Signal<boolean>;
}) {
  const opened = props.open ?? signal(false);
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
    return executionTierLabel(value, props.chinese);
  };

  const triggerName = () => name(props.value ?? (props.inheritedMode?.() === "auto" ? "auto" : null));
  const optionLabel = (prefix: string = title()) => `${prefix} · ${triggerName()}${props.fixed ? (props.chinese ? "（固定）" : " (fixed)") : ""}`;
  const shortPermissions = () => props.kind === "exec_tier" && props.toolDisplay === "label";

  async function loadOptions(request: number) {
    options.set(null);
    failed.set(false);
    try {
      if (props.kind === "mode") {
        const catalog = await props.loadModes?.();
        if (request === generation && props.sdk.active()) {
          if (catalog) options.set({ choices: catalog.ids.map(id => ({ id })), inherited: catalog.defaultId });
          else failed.set(true);
        }
        return;
      }
      const catalog = await readExecutionTierCatalog(props.sdk);
      if (request === generation && props.sdk.active()) options.set(catalog);
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  effect(() => {
    const request = ++generation;
    // Loading can update the shared mode catalog. Track only whether the menu is open.
    if (opened()) untracked(() => { void loadOptions(request); });
  });

  async function pick(value: string | null) {
    if (!props.disabled && await props.select(value) && props.sdk.active()) opened.set(false);
  }

  return (
    <ComposerPopover open={opened()} change={(next) => { if (!next || (!props.disabled && !props.fixed)) opened.set(next); }}
      trigger={
        <ComposerTool display={props.toolDisplay} icon={props.kind === "mode" ? "galaxy" : "check"}
          label={optionLabel()} value={shortPermissions() ? optionLabel(props.chinese ? "权限" : "Permissions") : undefined}
          description={shortPermissions() ? "" : undefined} disabled={props.disabled || props.fixed}>
          <PanelAction class="self-start max-w-full flex-row gap-1" disabled={props.disabled || props.fixed}>
            <Text class="min-w-0 shrink text-xs text-foreground">{optionLabel()}</Text>
            <If when={!props.fixed}><WorkbenchIcon name={opened() ? "expand" : "collapse"} color="muted-foreground" /></If>
          </PanelAction>
        </ComposerTool>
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
              <ComposerChoice title={props.chinese ? "选项读取失败，重试" : "Could not load options. Retry"} onPress={() => void loadOptions(++generation)} />
            </If>
            <If when={!failed() && options() === null}>
              <Text class="px-2 py-1 text-xs text-muted-foreground">{props.chinese ? "正在读取选项…" : "Loading options…"}</Text>
            </If>
          </Scroll>
          <Text class="border-t border-border px-2 pt-2 text-xs text-muted-foreground">{NOTES[props.kind][language()]}</Text>
          <PanelAction tone="quiet" class="self-end" onPress={() => opened.set(false)}>
            <Text class="text-xs text-foreground">{props.chinese ? "关闭" : "Close"}</Text>
          </PanelAction>
        </View>
    </ComposerPopover>
  );
}
