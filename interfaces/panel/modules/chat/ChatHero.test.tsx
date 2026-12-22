import { expect, open, test } from "nsh/test";

for (const [locale, starters] of Object.entries({
  "en-US": [
    ["Search the web", "Search today's"], ["Draft something", "Draft a short"],
    ["Explain code", "Explain what"], ["Recall context", "Where did we"],
  ],
  "zh-CN": [
    ["搜索网络", "帮我搜索"], ["起草文字", "帮我起草"],
    ["解释代码", "解释这段"], ["回忆上下文", "我们上次"],
  ],
})) {
  test(`ChatHero shows a vector icon per starter in a narrow Linux chat (${locale})`, async () => {
    const app = await open("./ChatHero.fixture.tsx", { platform: "linux", width: 331, height: 815, locale });
    const nodes = app.layoutTree();
    for (const node of nodes) nodes.push(...node.children);
    const icons = nodes.filter(node => node.type === "canvas" && !node.hidden && !node.clipped
      && node.frame.width > 0 && node.frame.height > 0);
    expect(icons.length).toBe(starters.length);
    for (const [label] of starters) {
      const bounds = app.layout(`role:button[${label}]`)!;
      expect(icons.some(({ frame }) => frame.x >= bounds.x && frame.x + frame.width <= bounds.x + bounds.width
        && frame.y >= bounds.y && frame.y + frame.height <= bounds.y + bounds.height)).toBe(true);
    }
    for (const [label, prompt] of starters) {
      await app.press(`role:button[${label}]`);
      expect(app.texts().some(text => text.startsWith(prompt))).toBe(true);
    }
  });
}
