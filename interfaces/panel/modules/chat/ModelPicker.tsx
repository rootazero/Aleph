import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";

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
}) {
  const opened = signal(false);
  const choices = signal<ChatModelChoice[] | null>(null);
  const failed = signal(false);
  let generation = 0;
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
    <View class="gap-1">
      <If when={opened()} else={
        <Button accessibilityLabel="Choose chat model" disabled={props.disabled} onPress={() => void open()}
          class="self-start rounded px-2 py-1 hover:bg-muted focus-visible:bg-muted">
          <Text>{props.selected ? `${props.selected.provider_label} · ${props.selected.model_label}` : "Use Agent model"}</Text>
        </Button>
      }>
        <View class="gap-1 rounded-md border border-border p-2">
          <View class="flex-row flex-wrap gap-2">
            <Button onPress={() => pick(null)} disabled={props.disabled}><Text>Use Agent model</Text></Button>
            <Button onPress={close}><Text>Close model picker</Text></Button>
          </View>
          <If when={failed()}>
            <Text>Chat models are unavailable.</Text>
            <Button onPress={() => void open()} disabled={props.disabled}><Text>Retry chat models</Text></Button>
          </If>
          <If when={!failed() && choices() === null}><Text>Loading chat models…</Text></If>
          <If when={choices()?.length === 0}><Text>No model choices are available.</Text></If>
          <If when={(choices()?.length ?? 0) > 0}>
            <Scroll class="max-h-48" scrollbar>
              <Each of={choices() ?? []} key={(choice) => JSON.stringify([choice.provider, choice.model])}>
                {(choice) => (
                  <Button accessibilityLabel={`Choose ${choice().provider_label} ${choice().model_label}`} disabled={props.disabled}
                    onPress={() => pick(choice())}>
                    <Text>{`${choice().provider_label} · ${choice().model_label}`}</Text>
                  </Button>
                )}
              </Each>
            </Scroll>
          </If>
        </View>
      </If>
    </View>
  );
}
