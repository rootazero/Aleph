import { cleanup, Scroll, signal, Text } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerPopover, composerActionClass } from "./ComposerPopover";
import { modeLabel, readModeCatalog } from "./modeCommands";

const LABELS: Record<string, [string, string]> = {
  on: ["开启", "On"], off: ["关闭", "Off"],
  plan: ["规划", "Plan"], ask: ["询问", "Ask"], auto: ["自动", "Auto"], full: ["完全访问", "Full access"],
};

const TITLES = { mode: ["模式", "Mode"], exec_tier: ["执行权限", "Execution permissions"], memory: ["记忆", "Memory"] } as const;
const CATALOG_KEYS = { mode: "modes", exec_tier: "session_tiers", memory: "memory_modes" } as const;
type SessionOption = keyof typeof TITLES;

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

  const title = () => TITLES[props.kind][props.chinese ? 0 : 1];
  const name = (value: string | null) => {
    if (!value) return props.chinese ? "默认" : "Default";
    if (props.kind === "mode") return modeLabel(value, props.chinese);
    return LABELS[value]?.[props.chinese ? 0 : 1] ?? value;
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
        <Button class={composerActionClass} disabled={props.disabled || props.fixed}>
          <Text class="text-xs text-foreground">{title()} · {name(props.value)}{props.fixed ? (props.chinese ? "（固定）" : " (fixed)") : ""}</Text>
        </Button>
      }>
        <Scroll class="max-h-48" scrollbar>
          <If when={options()}>
            <Button disabled={props.disabled} onPress={() => void pick(null)}>
              <Text>{props.chinese ? "跟随默认" : "Use default"} · {name(options()?.inherited ?? null)}</Text>
            </Button>
            <Each of={options()?.choices ?? []} key={(choice) => choice.id}>
              {(choice) => <Button accessibilityLabel={`${title()} ${name(choice().id)}`} disabled={props.disabled}
                onPress={() => void pick(choice().id)}><Text>{name(choice().id)}</Text></Button>}
            </Each>
          </If>
          <If when={failed()}>
            <Button onPress={() => void open()}>
              <Text>{props.chinese ? "选项读取失败，重试" : "Could not load options. Retry"}</Text>
            </Button>
          </If>
          <If when={!failed() && options() === null}>
            <Text>{props.chinese ? "正在读取选项…" : "Loading options…"}</Text>
          </If>
          <Button onPress={close}><Text>{props.chinese ? "关闭" : "Close"}</Text></Button>
        </Scroll>
    </ComposerPopover>
  );
}
