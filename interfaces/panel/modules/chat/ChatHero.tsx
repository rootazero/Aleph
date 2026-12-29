import type { Translator } from "../../i18n";
import { Scroll, Text, View } from "nsh";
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

export function ChatHero(props: { topInset?: number; dockHeight?: number; t: Translator; seed: (prompt: string) => void }) {
  return (
    <Scroll class="flex-1 min-h-0" style={{ marginTop: props.topInset ?? 0, marginBottom: props.dockHeight ?? 0 }}
      contentClass="grow items-center justify-center gap-2 px-4 py-4"
      testID="desktop-chat-hero" scrollbar>
      <AlephMark class="mb-2 size-13" />
      <PanelHeading level={1}>{props.t("chat.panel.welcome_title")}</PanelHeading>
      <Text class="text-center text-sm text-muted-foreground">
        {props.t("chat.panel.welcome_hint")}
      </Text>
      <View class="mt-3 flex-row flex-wrap justify-center gap-2">
        <Each of={STARTERS} key={(starter) => starter.icon}>
          {(starter) => {
            return <PanelAction tone="quiet" class="min-h-8 flex-row gap-2" onPress={() => props.seed(starter().prompt(props.t))}>
              <WorkbenchIcon name={starter().icon} color="muted-foreground" />
              <Text class="text-xs text-foreground">{starter().label(props.t)}</Text>
            </PanelAction>;
          }}
        </Each>
      </View>
    </Scroll>
  );
}
