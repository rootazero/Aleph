import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";

const LABELS: Record<string, string> = {
  off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high",
};

export function ReasoningPicker(props: {
  sdk: PanelSdk;
  level: string | null;
  select: (level: string | null) => Promise<boolean>;
  disabled: boolean;
}) {
  const opened = signal(false);
  const levels = signal<{ id: string }[] | null>(null);
  const failed = signal(false);
  let request = 0;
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
    <View class="gap-1">
      <If when={opened()} else={
        <Button accessibilityLabel="Choose reasoning depth" class="self-start" disabled={props.disabled} onPress={() => void open()}>
          <Text>{props.level ? `Reasoning · ${LABELS[props.level] ?? props.level}` : "Reasoning · Default"}</Text>
        </Button>
      }>
        <View class="flex-row flex-wrap gap-2 rounded-md border border-border p-2">
          <Button disabled={props.disabled} onPress={() => void pick(null)}><Text>Default reasoning</Text></Button>
          <Each of={levels() ?? []} key={(level) => level.id}>
            {(level) => (
              <Button accessibilityLabel={`Reasoning ${LABELS[level().id] ?? level().id}`} disabled={props.disabled}
                onPress={() => void pick(level().id)}>
                <Text>{LABELS[level().id] ?? level().id}</Text>
              </Button>
            )}
          </Each>
          <If when={failed()}>
            <Text>Reasoning options are unavailable.</Text>
            <Button onPress={() => void open()}><Text>Retry reasoning options</Text></Button>
          </If>
          <If when={!failed() && levels() === null}><Text>Loading reasoning options…</Text></If>
          <Button onPress={close}><Text>Close reasoning picker</Text></Button>
        </View>
      </If>
    </View>
  );
}
