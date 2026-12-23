import { type Translator } from "../../i18n";
import { cleanup, effect, keymap, Scroll, signal, Text, View } from "nsh";
import { defaultKey } from "../../shell/commands";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover } from "./ComposerPopover";

export type ChatModelChoice = {
  provider: string;
  model: string;
  provider_label: string;
  model_label: string;
};

export function ModelPicker(props: {
  sdk: PanelSdk;
  request?: (show: (query: string) => void) => void;
  selected: ChatModelChoice | null;
  select: (choice: ChatModelChoice | null) => void;
  disabled: boolean;
  compact?: boolean;
  t: Translator;
}) {
  const opened = signal(false);
  const choices = signal<ChatModelChoice[] | null>(null);
  const failed = signal(false);
  let generation = 0;
  const useAgent = () => props.t("providers.panel.model_picker_use_agent_model");
  cleanup(() => { generation += 1; });

  props.request?.(query => { if (!props.disabled) void open(query); });
  let queryFilter = "";
  effect(() => {
    if (!opened() || props.disabled) return;
    cleanup(keymap.bind(defaultKey("chat.refresh-provider")!, () => {
      if (props.sdk.chatForeground() && !props.disabled) void open(queryFilter);
    }, { when: "always" }));
  });

  async function open(query = "") {
    queryFilter = query;
    const request = ++generation;
    choices.set(null);
    failed.set(false);
    opened.set(true);
    try {
      const response = await props.sdk.invoke("chat.models.list") as { items?: ChatModelChoice[] } | null;
      if (request !== generation || !props.sdk.active()) return;
      if (!Array.isArray(response?.items)) throw new Error("Invalid model list");
      choices.set(response.items.filter(choice => `${choice.provider_label} ${choice.model_label} ${choice.model}`.toLowerCase().includes(query.toLowerCase())));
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
        <PanelAction tone={props.compact ? "neutral" : "quiet"} class="self-start"
          accessibilityLabel={props.t("providers.panel.model_picker_choose_chat_model")} disabled={props.disabled}>
          <Text class={props.compact ? "text-xs text-foreground" : "text-sm text-foreground"}>
            {props.selected ? `${props.selected.provider_label} · ${props.selected.model_label}` : useAgent()}
          </Text>
        </PanelAction>
      }>
        <View class="gap-1">
          <ComposerChoice title={useAgent()} onPress={() => pick(null)} disabled={props.disabled}
            selected={props.selected === null} />
          <If when={failed()}>
            <PanelStatus error message={props.t("providers.panel.model_picker_chat_models_are_unavailable")} />
            <PanelAction class="self-start" onPress={() => void open()} disabled={props.disabled}
              label={props.t("providers.panel.model_picker_retry_chat_models")} />
          </If>
          <If when={!failed() && choices() === null}>
            <PanelStatus message={props.t("providers.panel.model_picker_loading_chat_models")} />
          </If>
          <If when={choices()?.length === 0}>
            <PanelStatus message={props.t("providers.panel.model_picker_no_model_choices_are_available")} />
          </If>
          <If when={(choices()?.length ?? 0) > 0}>
            <Scroll class="max-h-48" scrollbar>
              <Each of={choices() ?? []} key={(choice) => JSON.stringify([choice.provider, choice.model])}>
                {(choice) => <ComposerChoice
                  accessibilityLabel={`${props.t("providers.panel.model_picker_choose")}${choice().provider_label} ${choice().model_label}`}
                  title={`${choice().provider_label} · ${choice().model_label}`} disabled={props.disabled}
                  selected={props.selected?.provider === choice().provider && props.selected?.model === choice().model}
                  onPress={() => pick(choice())} />}
              </Each>
            </Scroll>
          </If>
          <PanelAction tone="quiet" class="self-end" onPress={close}>
            <Text class="text-xs text-foreground">{props.t("providers.panel.model_picker_close_model_picker")}</Text>
          </PanelAction>
        </View>
    </ComposerPopover>
  );
}
