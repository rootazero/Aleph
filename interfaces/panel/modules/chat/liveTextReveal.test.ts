import { expect, test } from "nsh/test";
import { createLiveTextReveal } from "./liveTextReveal";

test("live backlog reveals at the device typing speed", () => {
  const text = "x".repeat(100);
  for (const [speed, expected] of [[50, 5], [100, 10], [400, 40]]) {
    const reveal = createLiveTextReveal(() => speed);
    reveal.update(text, "live", 0);
    const initial = reveal.frame(0).text.length;
    expect(reveal.frame(100).text.length - initial).toBe(expected);
  }
});

test("successful backlog drains at the current speed", () => {
  let speed = 50;
  const reveal = createLiveTextReveal(() => speed);
  const text = "x".repeat(100);
  reveal.update(text, "live", 0);
  reveal.update(text, "succeeded", 100);
  const initial = reveal.frame(100).text.length;
  expect(reveal.frame(200).text.length - initial).toBe(5);
  speed = 400;
  expect(reveal.frame(300).text.length - initial).toBe(45);
  expect(reveal.frame(1000)).toEqual({ text, pending: false });
});

test("immediate messages show all text on the first frame", () => {
  const reveal = createLiveTextReveal(() => 50);
  const text = "x".repeat(100);
  reveal.update(text, "immediate", 0);
  expect(reveal.frame(0)).toEqual({ text, pending: false });
});

test("split graphemes and Markdown survive reveal", () => {
  const reveal = createLiveTextReveal(() => 100);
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
