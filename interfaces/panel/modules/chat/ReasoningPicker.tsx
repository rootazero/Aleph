import { cleanup, Scroll, signal, Text } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerPopover, composerActionClass } from "./ComposerPopover";

const LABELS: Record<string, string> = {
  off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high",
};
const CHINESE_LABELS: Record<string, string> = {
  off: "关闭", minimal: "最少", low: "低", medium: "中", high: "高", xhigh: "极高",
};

export function ReasoningPicker(props: {
  sdk: PanelSdk;
  level: string | null;
  select: (level: string | null) => Promise<boolean>;
  disabled: boolean;
  compact?: boolean;
  chinese?: boolean;
}) {
  const opened = signal(false);
  const levels = signal<{ id: string }[] | null>(null);
  const failed = signal(false);
  let request = 0;
  const title = () => props.chinese ? "推理" : "Reasoning";
  const label = (id: string | null) => id
    ? (props.chinese ? CHINESE_LABELS[id] : LABELS[id]) ?? id
    : props.chinese ? "默认" : "Default";
  cleanup(() => { request += 1; });

  async function open() {
    const current = ++request;
    opened.set(true);
    failed.set(false);
    levels.set(null);
    try {
      const result = await props.sdk.invoke("config.get_tool_permissions") as { think_levels?: { id: string }[] } | null;
      if (current !== request || !props.sdk.active()) return;
      if (!Array.isArray(result?.think_levels)) throw new Error("Missing reasoning levels");
      levels.set(result.think_levels);
    } catch {
      if (current === request && props.sdk.active()) failed.set(true);
    }
  }

  function close() {
    request += 1;
    opened.set(false);
    levels.set(null);
  }

  async function pick(level: string | null) {
    if (!props.disabled && await props.select(level) && props.sdk.active()) close();
  }

  return (
    <ComposerPopover open={opened()} change={(next) => { if (next && !props.disabled) void open(); else close(); }}
      placement={props.compact ? "top" : "bottom"} trigger={
        <Button accessibilityLabel={props.chinese ? "选择推理深度" : "Choose reasoning depth"} disabled={props.disabled}
          class={props.compact ? composerActionClass : "self-start"}>
          <Text class={props.compact ? "text-xs text-foreground" : undefined}>{title()} · {label(props.level)}</Text>
        </Button>
      }>
        <Scroll class="max-h-48" scrollbar>
          <Button disabled={props.disabled} onPress={() => void pick(null)}>
            <Text>{props.chinese ? "默认推理深度" : "Default reasoning"}</Text>
          </Button>
          <Each of={levels() ?? []} key={(level) => level.id}>
            {(level) => (
              <Button accessibilityLabel={`${title()} ${label(level().id)}`} disabled={props.disabled} onPress={() => void pick(level().id)}>
                <Text>{label(level().id)}</Text>
              </Button>
            )}
          </Each>
          <If when={failed()}>
            <Text>{props.chinese ? "推理选项暂不可用。" : "Reasoning options are unavailable."}</Text>
            <Button onPress={() => void open()}><Text>{props.chinese ? "重试读取推理选项" : "Retry reasoning options"}</Text></Button>
          </If>
          <If when={!failed() && levels() === null}>
            <Text>{props.chinese ? "正在读取推理选项…" : "Loading reasoning options…"}</Text>
          </If>
          <Button onPress={close}><Text>{props.chinese ? "关闭推理选择" : "Close reasoning picker"}</Text></Button>
        </Scroll>
    </ComposerPopover>
  );
}
