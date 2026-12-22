import { Text, View } from "nsh";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { AlephMark } from "../../ui/AlephMark";
import { PanelAction, PanelHeading } from "../../ui";

const STARTERS = [
  {
    icon: "search",
    en: ["Search the web", "Search today's tech headlines and summarise the three that matter most."],
    zh: ["搜索网络", "帮我搜索今天的科技要闻，并总结 3 个重点"],
  },
  {
    icon: "compose",
    en: ["Draft something", "Draft a short, well-judged work email for me."],
    zh: ["起草文字", "帮我起草一封简短得体的工作邮件"],
  },
  {
    icon: "code",
    en: ["Explain code", "Explain what this code does and point out anything that could go wrong:\n\n```\n\n```"],
    zh: ["解释代码", "解释这段代码的作用，并指出潜在问题：\n\n```\n\n```"],
  },
  {
    icon: "memory",
    en: ["Recall context", "Where did we leave off last time? Give me a recap."],
    zh: ["回忆上下文", "我们上次聊到哪了？帮我回顾一下"],
  },
] as const;

export function ChatHero(props: { chinese: () => boolean; seed: (prompt: string) => void }) {
  return (
    <View class="flex-1 items-center justify-center gap-3 px-4 pb-28" testID="desktop-chat-hero">
      <AlephMark class="mb-2 size-13" />
      <PanelHeading level={1}>{props.chinese() ? "我们从哪里开始？" : "Where shall we start?"}</PanelHeading>
      <Text class="text-sm text-muted-foreground">
        {props.chinese() ? "直接输入消息，或输入 / 调用命令与技能。" : "Type a message, or use / to invoke commands and skills."}
      </Text>
      <View class="mt-2 flex-row flex-wrap justify-center gap-1.5">
        <Each of={STARTERS} key={(starter) => starter.icon}>
          {(starter) => {
            const copy = () => props.chinese() ? starter().zh : starter().en;
            return <PanelAction class="flex-row gap-1.5" onPress={() => props.seed(copy()[1])}>
              <WorkbenchIcon name={starter().icon} color="muted-foreground" size={14} />
              <Text class="text-xs text-foreground">{copy()[0]}</Text>
            </PanelAction>;
          }}
        </Each>
      </View>
    </View>
  );
}
