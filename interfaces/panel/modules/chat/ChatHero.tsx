import type { Translator } from "../../i18n";
import { Text, View } from "nsh";
import { PanelAction, PanelHeading } from "../../ui";

const STARTERS = [
  {
    icon: "🔍",
    label: (t: Translator) => t("chat.panel.starter_search"),
    prompt: (t: Translator) => t("chat.panel.starter_search_prompt"),
  },
  {
    icon: "📝",
    label: (t: Translator) => t("chat.panel.starter_draft"),
    prompt: (t: Translator) => t("chat.panel.starter_draft_prompt"),
  },
  {
    icon: "💻",
    label: (t: Translator) => t("chat.panel.starter_code"),
    prompt: (t: Translator) => t("chat.panel.starter_code_prompt"),
  },
  {
    icon: "🧠",
    label: (t: Translator) => t("chat.panel.starter_recall"),
    prompt: (t: Translator) => t("chat.panel.starter_recall_prompt"),
  },
];

export function ChatHero(props: { t: Translator; seed: (prompt: string) => void }) {
  return (
    <View class="flex-1 items-center justify-center gap-3 px-4 pb-28" testID="desktop-chat-hero">
      <View class="mb-2 size-13 items-center justify-center rounded-2xl"
        style={{
          backgroundColor: "#2874b6",
          backgroundImage: "radial-gradient(circle at 34% 28%, #ffffff91, transparent 64%)",
          boxShadow: "0 12px 34px #3676ad66",
        }} accessibilityElementsHidden>
        <Text class="text-2xl text-primary-foreground">{props.t("chat.panel.aleph_mark")}</Text>
      </View>
      <PanelHeading level={1}>{props.t("chat.panel.welcome_title")}</PanelHeading>
      <Text class="text-sm text-muted-foreground">
        {props.t("chat.panel.welcome_hint")}
      </Text>
      <View class="mt-2 flex-row flex-wrap justify-center gap-1.5">
        <Each of={STARTERS} key={(starter) => starter.icon}>
          {(starter) => {
            return <PanelAction class="flex-row gap-1.5" onPress={() => props.seed(starter().prompt(props.t))}>
              <Text class="text-xs" accessibilityElementsHidden>{starter().icon}</Text>
              <Text class="text-xs text-foreground">{starter().label(props.t)}</Text>
            </PanelAction>;
          }}
        </Each>
      </View>
    </View>
  );
}
