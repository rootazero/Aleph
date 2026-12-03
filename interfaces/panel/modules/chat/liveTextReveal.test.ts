import { expect, test } from "nsh/test";
import { createLiveTextReveal } from "./liveTextReveal";

function succeededBurstDrainsWithin250ms() {
  const reveal = createLiveTextReveal();
  const text = "文字分段显现。".repeat(30);
  reveal.update(text, "live", 0);
  reveal.update(text, "succeeded", 0);
  const first = reveal.frame(0);
  const next = reveal.frame(50);
  expect(first.text.length < text.length).toBe(true);
  expect(next.text.length > first.text.length).toBe(true);
  expect(reveal.frame(250)).toEqual({ text, pending: false });
}

test("a successful burst drains across frames within 250ms", succeededBurstDrainsWithin250ms);

test("split graphemes and Markdown survive reveal", () => {
  const reveal = createLiveTextReveal();
  const prefix = "中e";
  const source = `${prefix}\u0301👩‍💻🇨🇳\n\n\`\`\`rust\nlet 变量 = 1;\n\`\`\``;
  reveal.update(prefix, "live", 0);
  reveal.update(`${prefix}\u0301👩‍`, "live", 0);
  reveal.update(source, "live", 0);
  for (let now = 0; now <= 500; now += 7) {
    const { text } = reveal.frame(now);
    expect(source.startsWith(text)).toBe(true);
    expect(["中e", "中e\u0301👩", "中e\u0301👩‍", "中e\u0301👩‍💻🇨"].includes(text)).toBe(false);
  }
  expect(reveal.frame(1000)).toEqual({ text: source, pending: false });
  reveal.update("authoritative final", "succeeded", 1000);
  expect(reveal.frame(1000)).toEqual({ text: "authoritative final", pending: false });
});
