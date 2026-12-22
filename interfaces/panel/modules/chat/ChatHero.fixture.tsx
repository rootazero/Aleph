import { locale, mount, signal, Text, View } from "nsh";
import { ChatHero } from "./ChatHero";

function ChatHeroFixture() {
  const draft = signal("");
  return <View class="flex-1">
    <ChatHero chinese={() => locale().startsWith("zh")} seed={(prompt) => draft.set(prompt)} />
    <Text>{draft()}</Text>
  </View>;
}

mount(ChatHeroFixture);
