import { createPanelI18n } from "../../i18n";
import { locale, mount, signal, Text, View } from "nsh";
import { ChatHero } from "./ChatHero";

function ChatHeroFixture() {
  const { t } = createPanelI18n(locale);
  const draft = signal("");
  return <View class="flex-1">
    <ChatHero grouped t={t} seed={(prompt) => draft.set(prompt)} />
    <Text>{draft()}</Text>
  </View>;
}

mount(ChatHeroFixture);
