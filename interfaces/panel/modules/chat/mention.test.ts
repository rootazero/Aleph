import { expect, test } from "nsh/test";
import { editTeamDraft, insertTeamMention, matchMention, prepareTeamPaste, teamMessage } from "./mention";

test("mention matches a query at the UTF-16 caret and replaces the whole word", () => {
  expect(matchMention("@", 1, false)).toEqual({ start: 0, end: 1, query: "" });
  expect(matchMention("🙂问，@小李。正文", 6, false)).toEqual({ start: 4, end: 7, query: "小" });
  expect(matchMention("问@li-2_a!", 4, false)).toEqual({ start: 1, end: 8, query: "li" });
  expect(matchMention("@𠮷，", 3, false)).toEqual({ start: 0, end: 3, query: "𠮷" });
  for (const caret of [-1, 0, 2, 4, 1.5]) expect(matchMention("@𠮷", caret, false)).toBeNull();
});

test("mention respects Core identifier boundaries, escapes and composition", () => {
  for (const text of ["a@b.com", "a@b", "_@b", "-@b", "2@b", "\\@b", "@a ", "@名，", "＠李"]) {
    expect(matchMention(text, text.length, false)).toBeNull();
  }
  expect(matchMention("问 @li", 5, true)).toBeNull();
  expect(matchMention("\\\\@li", 5, false)).toEqual({ start: 2, end: 5, query: "li" });
  expect(matchMention("\\` @li", 6, false)).toEqual({ start: 3, end: 6, query: "li" });
});

test("mention ignores inline and indented fenced code following Core line rules", () => {
  for (const text of ["` @li", "  ```ts\n@li", "```\nx\n``` @li", "``` @li"]) {
    expect(matchMention(text, text.length, false)).toBeNull();
  }
  for (const prefix of ["` @a`", "` @a\n", "  ```ts\n` @a\n```\n"]) {
    expect(matchMention(prefix + "@李", prefix.length + 2, false))
      .toEqual({ start: prefix.length, end: prefix.length + 2, query: "李" });
  }
});

test("team mention replaces the word around the caret and follows edits before it", () => {
  const text = "🙂，@小错。@qa";
  const result = insertTeamMention({ text, mentions: [] }, matchMention(text, 5, false)!, "dev", "小李 (dev)");
  expect(result.draft.text).toBe("🙂，@小李 (dev) 。@qa");
  expect(result.caret).toBe(13);
  const before = editTeamDraft(result.draft, "y" + result.draft.text, { start: 0, end: 0 });
  const after = editTeamDraft(before, "y🙂，@小李 (dev) x。@qa", { start: 14, end: 14 });
  expect(teamMessage(after)).toBe("y🙂，@dev x。@qa");
  expect(teamMessage(editTeamDraft(after, "y🙂，@qa x。@qa", { start: 4, end: 13 }))).toBe("y🙂，@qa x。@qa");
});

test("team mention keeps adjacent selections distinct and rejects a lost identifier boundary", () => {
  const first = insertTeamMention({ text: "@a @b", mentions: [] }, matchMention("@a @b", 2, false)!, "dev", "Lee");
  expect(first.caret).toBe(5);
  const both = insertTeamMention(first.draft, matchMention(first.draft.text, 7, false)!, "qa", "Reviewer");
  expect(teamMessage(both.draft)).toBe("@dev @qa ");
  const reselect = insertTeamMention(both.draft, matchMention(both.draft.text, 2, false)!, "ops", "值班");
  expect(teamMessage(reselect.draft)).toBe("@ops @qa ");
  expect(teamMessage(editTeamDraft(both.draft, "a@Lee @Reviewer ", { start: 0, end: 0 }))).toBeNull();
  expect(teamMessage(editTeamDraft(both.draft, "@LeeX @Reviewer ", { start: 4, end: 4 }))).toBeNull();
});

test("team mention blocks a damaged reserved name until reselection or removal", () => {
  const chosen = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "qa", "[all]").draft;
  const damaged = editTeamDraft(chosen, "@all] ", { start: 1, end: 2 });
  expect(teamMessage(damaged)).toBeNull();
  const moved = editTeamDraft(damaged, "问 @all] ", { start: 0, end: 0 });
  expect(teamMessage(moved)).toBeNull();
  const fixed = insertTeamMention(moved, matchMention(moved.text, 3, false)!, "ops", "值班");
  expect(teamMessage(fixed.draft)).toBe("问 @ops ");
  expect(teamMessage(editTeamDraft(moved, "问  ", { start: 2, end: 7 }))).toBe("问  ");
  expect(teamMessage(editTeamDraft(moved, "问 @everyone ", { start: 2, end: 7 }))).toBe("问 @everyone ");
});

test("team mention never treats part of a duplicate name or another member's ID as handwritten", () => {
  const query = { text: "@", mentions: [] };
  const duplicate = insertTeamMention(query, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  expect(teamMessage(editTeamDraft(duplicate, "@小李 ", { start: 3, end: 9 }))).toBeNull();
  const missingAt = editTeamDraft(duplicate, "小李 (dev) ", { start: 0, end: 1 });
  expect(teamMessage(missingAt)).toBeNull();
  const restored = editTeamDraft(missingAt, duplicate.text, { start: 0, end: 0 });
  const fixed = insertTeamMention(restored, matchMention(restored.text, 1, false)!, "qa", "小李 (qa)");
  expect(teamMessage(fixed.draft)).toBe("@qa ");
  const alias = insertTeamMention(query, { start: 0, end: 1 }, "qa", "ops").draft;
  const changed = editTeamDraft(alias, "@dev ", { start: 1, end: 4 });
  expect(teamMessage(changed)).toBeNull();
  const shortened = editTeamDraft(changed, "@ ", { start: 1, end: 4 });
  const typed = editTeamDraft(shortened, "@qa ", { start: 1, end: 1 });
  const reselected = insertTeamMention(typed, matchMention(typed.text, 3, false)!, "qa", "ops");
  expect(teamMessage(reselected.draft)).toBe("@qa ");
  expect(teamMessage(editTeamDraft(alias, "@ops! ", { start: 4, end: 4 }))).toBe("@qa! ");
});

test("team mention keeps a selected alias when the selection contradicts the text change", () => {
  const chosen = insertTeamMention({ text: "x @", mentions: [] }, { start: 2, end: 3 }, "qa", "ops").draft;
  for (const selection of [{ start: 7, end: 7 }, { start: 2, end: 6 }]) {
    const edited = editTeamDraft(chosen, " @ops ", selection);
    expect(teamMessage(edited)).toBe(" @qa ");
  }
  expect(teamMessage(editTeamDraft(chosen, chosen.text, { start: 3, end: 3 }))).toBe("x @qa ");
  expect(teamMessage(editTeamDraft(chosen, "x @op ", { start: 0, end: 0 }))).toBeNull();
});

test("team mention consumes a replacement query before a duplicate name suffix", () => {
  const dev = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  const typed = editTeamDraft(dev, "@qa (dev) ", { start: 1, end: 3 });
  const fixed = insertTeamMention(typed, matchMention(typed.text, 3, false)!, "qa", "小李 (qa)");
  expect(fixed.draft.text).toBe("@小李 (qa) ");
  expect(teamMessage(fixed.draft)).toBe("@qa ");
});

test("team mention consumes a query overlapping a remnant without consuming following prose", () => {
  const dev = insertTeamMention({ text: "@ 正文", mentions: [] }, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  const typed = editTeamDraft(dev, "@大李 (dev) 正文", { start: 1, end: 2 });
  const fixed = insertTeamMention(typed, matchMention(typed.text, 3, false)!, "qa", "大李");
  expect(teamMessage(fixed.draft)).toBe("@qa 正文");
});

test("team mention reselects a split duplicate name without losing another recipient", () => {
  const dev = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  const query = editTeamDraft(dev, "@小李 @op (dev) ", { start: 3, end: 3 });
  const both = insertTeamMention(query, matchMention(query.text, 7, false)!, "ops", "值班").draft;
  expect(both.text).toBe("@小李 @值班 (dev) ");
  expect(teamMessage(both)).toBeNull();
  const restored = insertTeamMention(both, matchMention(both.text, 3, false)!, "dev", "小李 (dev)");
  expect(teamMessage(restored.draft)).toBe("@dev @ops ");
  expect(restored.draft.text).toBe("@小李 (dev) @值班 ");
  expect(restored.caret).toBe(10);
  const edited = editTeamDraft(restored.draft, "@小李 (dev) 请核对 @值班 ", { start: 10, end: 10 });
  expect(teamMessage(edited)).toBe("@dev 请核对 @ops ");
});

test("team mention clears only deleted remnants after editing a split name", () => {
  const dev = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  const query = editTeamDraft(dev, "@小李 @op (dev) ", { start: 3, end: 3 });
  const both = insertTeamMention(query, matchMention(query.text, 7, false)!, "ops", "值班").draft;
  const edited = editTeamDraft(both, "@小李 请 @值班 (dev) ", { start: 4, end: 4 });
  const removedName = editTeamDraft(edited, "请 @值班 (dev) ", { start: 0, end: 4 });
  expect(teamMessage(removedName)).toBeNull();
  const cleared = editTeamDraft(removedName, "请 @值班 ", { start: 5, end: 11 });
  expect(teamMessage(cleared)).toBe("请 @ops ");
});

test("team mention preserves inserted prose even inside the matched word", () => {
  const dev = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "dev", "小李 (dev)").draft;
  const inserted = editTeamDraft(dev, "@小正李 (dev) ", { start: 2, end: 2 });
  const revised = editTeamDraft(inserted, "@小正文李 (dev) ", { start: 3, end: 3 });
  expect(teamMessage(revised)).toBeNull();
  const fixed = insertTeamMention(revised, matchMention(revised.text, 2, false)!, "qa", "小李 (qa)");
  expect(fixed.draft.text).toBe("@小李 (qa) 正文 ");
  expect(teamMessage(fixed.draft)).toBe("@qa 正文 ");
  const shortened = editTeamDraft(revised, "@小正文 ", { start: 4, end: 11 });
  const reselected = insertTeamMention(shortened, matchMention(shortened.text, 2, false)!, "dev", "小李 (dev)");
  expect(teamMessage(reselected.draft)).toBe("@dev 正文 ");
});

test("team mention checks boundaries after all display names become IDs", () => {
  const first = insertTeamMention({ text: "@ @", mentions: [] }, { start: 0, end: 1 }, "qa", "小李").draft;
  const both = insertTeamMention(first, { start: 4, end: 5 }, "ops", "值班").draft;
  const joined = editTeamDraft(both, "@小李@值班 ", { start: 3, end: 4 });
  expect(teamMessage(joined)).toBeNull();
  expect(teamMessage(editTeamDraft(joined, "@小李，@值班 ", { start: 3, end: 3 }))).toBe("@qa，@ops ");
});

test("team mention does not hide an adjacent handwritten recipient or broadcast", () => {
  for (const tail of ["@ops", "@all"]) {
    const first = insertTeamMention({ text: "@ " + tail, mentions: [] }, { start: 0, end: 1 }, "qa", "小李").draft;
    expect(teamMessage(first)).toBe("@qa " + tail);
    expect(teamMessage(editTeamDraft(first, "@小李" + tail, { start: 3, end: 4 }))).toBeNull();
  }
});

test("team mention follows Core fence indentation in the final trimmed message", () => {
  const chosen = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "qa", "小李").draft;
  for (const prefix of ["\u0085```\n", "\ufeff```\n", "\\", "` "]) {
    expect(teamMessage(editTeamDraft(chosen, prefix + chosen.text, { start: 0, end: 0 }))).toBeNull();
  }
});

test("team mention requires reselection at every caret when identical copies collapse", () => {
  const original = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "qa", "ops (qa)").draft;
  const copy = original.text;
  for (const [start, end, value] of [[0, 0, copy], [10, 10, copy], [9, 10, " " + copy]] as const) {
    const paste = prepareTeamPaste(original, { start, end }, value);
    expect(paste.draft.text).toBe(copy + copy);
    for (const history of [paste.edit, undefined]) {
      for (let caret = 0; caret <= paste.draft.text.length; caret++) {
        const edited = editTeamDraft(paste.draft, copy, { start: caret, end: caret }, history);
        expect(teamMessage(edited)).toBeNull();
        const fixed = insertTeamMention(edited, matchMention(copy, 4, false)!, "dev", "值班");
        expect(teamMessage(fixed.draft)).toBe("@dev ");
      }
    }
  }
});

test("team mention keeps damage when deleting either side could expose a broadcast", () => {
  const original = insertTeamMention({ text: "@", mentions: [] }, { start: 0, end: 1 }, "qa", "[all]").draft;
  const damaged = editTeamDraft(original, "@all] ", { start: 1, end: 2 });
  const paste = prepareTeamPaste(damaged, { start: 6, end: 6 }, damaged.text);
  const edited = editTeamDraft(paste.draft, damaged.text, { start: 0, end: 0 }, paste.edit);
  expect(teamMessage(edited)).toBeNull();
  expect(teamMessage(editTeamDraft(edited, "Hello", { start: 0, end: 6 }))).toBe("Hello");
  expect(teamMessage(editTeamDraft({ text: "@ops @ops ", mentions: [] }, "@ops ", { start: 0, end: 0 }))).toBe("@ops ");
});

test("team mention keeps a partially overwritten alias on either surviving copy after undo", () => {
  const copy = "@ops (qa) ";
  const chosen = insertTeamMention({ text: "@ " + copy, mentions: [] }, { start: 0, end: 1 }, "qa", "ops (qa)").draft;
  const paste = prepareTeamPaste(chosen, { start: 0, end: 1 }, copy + "@");
  expect(paste.draft.text).toBe(copy.repeat(3));
  const undo = editTeamDraft(paste.draft, chosen.text, { start: 0, end: 0 }, paste.edit);
  for (const start of [0, copy.length]) {
    const one = editTeamDraft(undo, copy, { start, end: start + copy.length });
    expect(teamMessage(one)).toBeNull();
    const fixed = insertTeamMention(one, matchMention(copy, 4, false)!, "qa", "ops (qa)");
    expect(teamMessage(fixed.draft)).toBe("@qa ");
  }
});
