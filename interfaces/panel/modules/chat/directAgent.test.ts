import { createTranslator } from "../../i18n";
import { expect, test } from "nsh/test";
import { matchMention } from "./mention";
import { editDirectMention, removeDirectMention, switchMessage } from "./directAgent";

test("removeDirectMention keeps the text on both sides of a partially typed name and restores the caret", () => {
  const text = "🙂问，@小李。\n后文";
  const match = matchMention(text, 6, false)!;
  expect(removeDirectMention(text, match, { start: 6, end: 6 })).toEqual({ text: "🙂问，。\n后文", selection: { start: 4, end: 4 } });
});

test("removeDirectMention shifts the caret and selection only past the original token", () => {
  const text = "问题 @work 请继续 @work";
  const match = matchMention(text, 8, false)!;
  expect(removeDirectMention(text, match, { start: 11, end: 11 })).toEqual({
    text: "问题  请继续 @work", selection: { start: 6, end: 6 },
  });
  expect(removeDirectMention(text, match, { start: 1, end: 10 }).selection).toEqual({ start: 1, end: 5 });
});

test("editDirectMention distinguishes the newly pasted copy from the original at the reported caret", () => {
  const original = { text: "@work", start: 0, end: 5 };
  const text = "@work @work";
  const before = editDirectMention(original, text, { start: 6, end: 6 })!;
  const after = editDirectMention(original, text, { start: 11, end: 11 })!;
  expect(removeDirectMention(text, before, { start: 6, end: 6 }).text).toBe("@work ");
  expect(removeDirectMention(text, after, { start: 11, end: 11 }).text).toBe(" @work");
  expect(editDirectMention(original, "@works!", { start: 3, end: 3 })).toBeNull();
});

test("switchMessage follows the current locale for the same blocked switch", () => {
  let locale: "en" | "zh-Hans" = "en";
  const t = createTranslator(() => locale);
  expect(switchMessage("shared", t)).toBe("Shared conversations cannot switch agents.");
  locale = "zh-Hans";
  expect(switchMessage("shared", t)).toBe("共享会话不能切换 Agent。");
});
