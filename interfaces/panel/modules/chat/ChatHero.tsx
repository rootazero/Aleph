import type { Translator } from "../../i18n";
import { Text, View } from "nsh";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { AlephMark } from "../../ui/AlephMark";
import { PanelAction, PanelHeading } from "../../ui";

const STARTERS = [
  {
    icon: "search",
    label: (t: Translator) => t("chat.panel.starter_search"),
    prompt: (t: Translator) => t("chat.panel.starter_search_prompt"),
  },
  {
    icon: "compose",
    label: (t: Translator) => t("chat.panel.starter_draft"),
    prompt: (t: Translator) => t("chat.panel.starter_draft_prompt"),
  },
  {
    icon: "code",
    label: (t: Translator) => t("chat.panel.starter_code"),
    prompt: (t: Translator) => t("chat.panel.starter_code_prompt"),
  },
  {
    icon: "memory",
    label: (t: Translator) => t("chat.panel.starter_recall"),
    prompt: (t: Translator) => t("chat.panel.starter_recall_prompt"),
  },
] as const;

export function ChatHero(props: { t: Translator; seed: (prompt: string) => void }) {
  return (
    <View class="flex-1 items-center justify-center gap-3 px-4 pb-28" testID="desktop-chat-hero">
      <AlephMark class="mb-2 size-13" />
      <PanelHeading level={1}>{props.t("chat.panel.welcome_title")}</PanelHeading>
      <Text class="text-sm text-muted-foreground">
        {props.t("chat.panel.welcome_hint")}
      </Text>
      <View class="mt-2 flex-row flex-wrap justify-center gap-1.5">
        <Each of={STARTERS} key={(starter) => starter.icon}>
          {(starter) => {
            return <PanelAction class="flex-row gap-1.5" onPress={() => props.seed(starter().prompt(props.t))}>
              <WorkbenchIcon name={starter().icon} color="muted-foreground" size={14} />
              <Text class="text-xs text-foreground">{starter().label(props.t)}</Text>
            </PanelAction>;
          }}
        </Each>
      </View>
    </View>
  );
}
