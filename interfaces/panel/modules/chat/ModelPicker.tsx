import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerChoice, ComposerPopover, composerActionClass } from "./ComposerPopover";

export type ChatModelChoice = {
  provider: string;
  model: string;
  provider_label: string;
  model_label: string;
};

export function ModelPicker(props: {
  sdk: PanelSdk;
  selected: ChatModelChoice | null;
  select: (choice: ChatModelChoice | null) => void;
  disabled: boolean;
  compact?: boolean;
  chinese?: boolean;
}) {
  const opened = signal(false);
  const choices = signal<ChatModelChoice[] | null>(null);
  const failed = signal(false);
  let generation = 0;
  const useAgent = () => props.chinese ? "使用代理模型" : "Use Agent model";
  cleanup(() => { generation += 1; });

  async function open() {
    const request = ++generation;
    choices.set(null);
    failed.set(false);
    opened.set(true);
    try {
      const response = await props.sdk.invoke("chat.models.list") as { items?: ChatModelChoice[] } | null;
      if (request !== generation || !props.sdk.active()) return;
      if (!Array.isArray(response?.items)) throw new Error("Invalid model list");
      choices.set(response.items);
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  function close() {
    generation += 1;
    choices.set(null);
    opened.set(false);
  }

  function pick(choice: ChatModelChoice | null) {
    if (props.disabled) return;
    props.select(choice);
    close();
  }

  return (
    <ComposerPopover open={opened()} change={(next) => { if (next && !props.disabled) void open(); else close(); }}
      placement={props.compact ? "top" : "bottom"} trigger={
        <Button accessibilityLabel={props.chinese ? "选择对话模型" : "Choose chat model"} disabled={props.disabled}
          class={props.compact ? composerActionClass : "self-start rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted"}>
          <Text class={props.compact ? "text-xs text-foreground" : undefined}>
            {props.selected ? `${props.selected.provider_label} · ${props.selected.model_label}` : useAgent()}
          </Text>
        </Button>
      }>
        <View class="gap-1">
          <ComposerChoice title={useAgent()} onPress={() => pick(null)} disabled={props.disabled}
            selected={props.selected === null} />
          <If when={failed()}>
            <Text>{props.chinese ? "模型暂不可用。" : "Chat models are unavailable."}</Text>
            <Button onPress={() => void open()} disabled={props.disabled}><Text>{props.chinese ? "重试读取模型" : "Retry chat models"}</Text></Button>
          </If>
          <If when={!failed() && choices() === null}>
            <Text>{props.chinese ? "正在读取模型…" : "Loading chat models…"}</Text>
          </If>
          <If when={choices()?.length === 0}>
            <Text>{props.chinese ? "没有可用模型。" : "No model choices are available."}</Text>
          </If>
          <If when={(choices()?.length ?? 0) > 0}>
            <Scroll class="max-h-48" scrollbar>
              <Each of={choices() ?? []} key={(choice) => JSON.stringify([choice.provider, choice.model])}>
                {(choice) => <ComposerChoice
                  accessibilityLabel={`${props.chinese ? "选择" : "Choose "}${choice().provider_label} ${choice().model_label}`}
                  title={`${choice().provider_label} · ${choice().model_label}`} disabled={props.disabled}
                  selected={props.selected?.provider === choice().provider && props.selected?.model === choice().model}
                  onPress={() => pick(choice())} />}
              </Each>
            </Scroll>
          </If>
          <Button class="self-end rounded-md px-2 py-1 hover:bg-muted focus-visible:bg-muted" onPress={close}>
            <Text class="text-xs text-foreground">{props.chinese ? "关闭模型选择" : "Close model picker"}</Text>
          </Button>
        </View>
    </ComposerPopover>
  );
}
