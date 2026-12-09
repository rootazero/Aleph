import { cleanup, Scroll, signal, Text } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover } from "./ComposerPopover";

const LABELS: Record<string, string> = {
  off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high",
};
const CHINESE_LABELS: Record<string, string> = {
  off: "关闭", minimal: "最少", low: "低", medium: "中", high: "高", xhigh: "极高",
};
const DESCRIPTIONS: Record<string, [string, string]> = {
  off: ["关闭扩展推理。", "Turn off extended reasoning."],
  minimal: ["回答前做一次简短推理。", "Take a brief reasoning pass before answering."],
  low: ["给简单问题留出少量推演空间。", "Allow some reasoning for straightforward questions."],
  medium: ["适合多步骤问题。", "Use a balanced depth for multi-step questions."],
  high: ["为复杂任务投入更多时间和推理。", "Spend more time and reasoning on difficult tasks."],
  xhigh: ["请求模型支持的最高推理深度。", "Request the deepest supported reasoning level."],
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
    ? (Object.hasOwn(LABELS, id) ? (props.chinese ? CHINESE_LABELS[id] : LABELS[id]) : id)
    : props.chinese ? "默认" : "Default";
  const describe = (id: string) => Object.hasOwn(DESCRIPTIONS, id) ? DESCRIPTIONS[id][props.chinese ? 0 : 1] : undefined;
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
        <PanelAction tone={props.compact ? "neutral" : "quiet"} class="self-start"
          accessibilityLabel={props.chinese ? "选择推理深度" : "Choose reasoning depth"} disabled={props.disabled}>
          <Text class={props.compact ? "text-xs text-foreground" : "text-sm text-foreground"}>{title()} · {label(props.level)}</Text>
        </PanelAction>
      }>
        <Scroll class="max-h-48" scrollbar>
          <ComposerChoice disabled={props.disabled} onPress={() => void pick(null)} selected={props.level === null}
            title={props.chinese ? "默认推理深度" : "Default reasoning"} />
          <Each of={levels() ?? []} key={(level) => level.id}>
            {(level) => <ComposerChoice accessibilityLabel={`${title()} ${label(level().id)}`} disabled={props.disabled}
              title={label(level().id)} description={describe(level().id)} selected={props.level === level().id}
              onPress={() => void pick(level().id)} />}
          </Each>
          <If when={failed()}>
            <PanelStatus error message={props.chinese ? "推理选项暂不可用。" : "Reasoning options are unavailable."} />
            <PanelAction class="self-start" onPress={() => void open()}
              label={props.chinese ? "重试读取推理选项" : "Retry reasoning options"} />
          </If>
          <If when={!failed() && levels() === null}>
            <PanelStatus message={props.chinese ? "正在读取推理选项…" : "Loading reasoning options…"} />
          </If>
          <PanelAction tone="quiet" class="self-end" onPress={close}
            label={props.chinese ? "关闭推理选择" : "Close reasoning picker"} />
        </Scroll>
    </ComposerPopover>
  );
}
