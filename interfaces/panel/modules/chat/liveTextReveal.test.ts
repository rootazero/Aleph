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

test("returning from immediate display only paces newly arrived text", () => {
  const reveal = createLiveTextReveal(() => 100);
  const text = "文".repeat(10000) + "👩";
  reveal.update(text, "immediate", 0);
  expect(reveal.frame(0).text).toBe(text);
  reveal.update(text + "🏽结束", "live", 2000);
  expect(reveal.frame(2000).text).toBe(text + "🏽");
  expect(reveal.frame(2020).text).toBe(text + "🏽结束");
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

test("split_surrogate never shows an unfinished emoji", () => {
  const r = createLiveTextReveal(() => 100);
  r.update("a\ud83d", "live", 0);
  expect(r.frame(0)).toEqual({ text: "a", pending: false });
  r.update("a😀", "live", 100);
  expect(r.frame(100).text).toBe("a😀");
});

test("a split skin tone modifier does not reveal the next character", () => {
  const r = createLiveTextReveal(() => 100);
  r.update("👩\ud83c", "live", 0);
  expect(r.frame(0).text).toBe("👩");
  r.update("👩🏽x", "live", 1000);
  expect(r.frame(1000).text).toBe("👩🏽");
  expect(r.frame(1010).text).toBe("👩🏽x");
});

test("a late suffix on success keeps the original backlog paced", () => {
  const r = createLiveTextReveal(() => 100);
  const text = "文".repeat(100);
  r.update(text, "live", 0);
  r.update(text, "succeeded", 20);
  r.update(text + "。", "succeeded", 30);
  expect(r.frame(30).text).toBe(text.slice(0, 7));
  expect(r.frame(1000).text).toBe(text + "。");
});

test("idle_credit only extends the previous grapheme on arrival", () => {
  for (const [start, end] of [["e", "\u0301"], ["🇨", "🇳"], ["👩", "‍💻"], ["\r", "\n"]]) {
    const r = createLiveTextReveal(() => 100);
    r.update(start, "live", 0);
    expect(r.frame(0).text).toBe(start);
    r.update(start + end + "x".repeat(100), "live", 10000);
    expect(r.frame(10000).text).toBe(start + end);
    expect(r.frame(10010).text).toBe(start + end + "x");
  }
});

test("background arrivals and speed changes apply only to their own intervals", () => {
  let speed = 100;
  const r = createLiveTextReveal(() => speed);
  r.update("abcd", "live", 0);
  expect(r.frame(0).text).toBe("abcd");
  const text = "abcd" + "x".repeat(100);
  r.update(text, "live", 1000);
  expect(r.frame(1100).text.length).toBe(14);
  speed = 400;
  r.update(text, "succeeded", 1200);
  expect(r.frame(1300).text.length).toBe(64);
  r.update(text, "immediate", 1301);
  expect(r.frame(1301)).toEqual({ text, pending: false });
});
