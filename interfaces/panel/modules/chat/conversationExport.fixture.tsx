import { mount, signal, Text } from "nsh";
import { saveConversationMarkdown } from "./ConversationFiles";

function ConversationExportFixture() {
  const status = signal("pending");
  const connection = {};
  const sdk = {
    active: () => true,
    connectionScope: () => connection,
    invoke: async (method: string) => method === "session.export_html"
      ? { filename: "chat.md", size: 5, id: "file" }
      : { filename: "chat.md", size: 5, offset: 0, data: "SGVsbG8=" },
  };
  void saveConversationMarkdown(sdk, "chat", "copy", sdk.active).then(async copied => {
    const downloaded = await saveConversationMarkdown(sdk, "chat", "download", sdk.active);
    status.set(`${copied} ${downloaded}`);
  }).catch(() => status.set("failed"));
  return <Text>{status()}</Text>;
}

mount(ConversationExportFixture);
