import { Text, View } from "nsh";
import { Button } from "nsh/base";

const STARTERS = [
  {
    icon: "🔍",
    en: ["Search the web", "Search today's tech headlines and summarise the three that matter most."],
    zh: ["搜索网络", "帮我搜索今天的科技要闻，并总结 3 个重点"],
  },
  {
    icon: "📝",
    en: ["Draft something", "Draft a short, well-judged work email for me."],
    zh: ["起草文字", "帮我起草一封简短得体的工作邮件"],
  },
  {
    icon: "💻",
    en: ["Explain code", "Explain what this code does and point out anything that could go wrong:\n\n```\n\n```"],
    zh: ["解释代码", "解释这段代码的作用，并指出潜在问题：\n\n```\n\n```"],
  },
  {
    icon: "🧠",
    en: ["Recall context", "Where did we leave off last time? Give me a recap."],
    zh: ["回忆上下文", "我们上次聊到哪了？帮我回顾一下"],
  },
];

export function ChatHero(props: { chinese: () => boolean; seed: (prompt: string) => void }) {
  return (
    <View class="flex-1 items-center justify-center gap-3 px-4 pb-28" testID="desktop-chat-hero">
      <View class="mb-2 size-13 items-center justify-center rounded-2xl"
        style={{
          backgroundColor: "#2874b6",
          backgroundImage: "radial-gradient(circle at 34% 28%, #ffffff91, transparent 64%)",
          boxShadow: "0 12px 34px #3676ad66",
        }} accessibilityElementsHidden>
        <Text class="text-2xl text-primary-foreground">א</Text>
      </View>
      <Text role="header" accessibilityLevel={1} class="text-3xl font-semibold text-foreground">
        {props.chinese() ? "我们从哪里开始？" : "Where shall we start?"}
      </Text>
      <Text class="text-sm text-muted-foreground">
        {props.chinese() ? "直接输入消息，或输入 / 调用命令与技能。" : "Type a message, or use / to invoke commands and skills."}
      </Text>
      <View class="mt-2 flex-row flex-wrap justify-center gap-1.5">
        <Each of={STARTERS} key={(starter) => starter.icon}>
          {(starter) => {
            const copy = () => props.chinese() ? starter().zh : starter().en;
            return <Button class="flex-row items-center gap-1.5 rounded-full border border-border bg-muted px-2.5 py-1 focus-visible:border-primary hover:bg-sidebar-accent"
              onPress={() => props.seed(copy()[1])}>
              <Text class="text-xs" accessibilityElementsHidden>{starter().icon}</Text>
              <Text class="text-xs text-foreground">{copy()[0]}</Text>
            </Button>;
          }}
        </Each>
      </View>
    </View>
  );
}
