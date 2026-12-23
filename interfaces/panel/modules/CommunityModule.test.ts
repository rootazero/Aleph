import { expect, test } from "nsh/test";
import { createTranslator } from "../i18n";
import { communityFailureReply } from "./CommunityModule";

test("i18n_community_protocol keeps third-party replies in English in a Chinese panel", () => {
  const t = createTranslator(() => "zh-Hans");
  expect(t("operations.panel.loading_name", { name: "Notes" })).toBe("正在加载Notes…");
  expect(communityFailureReply("identity")).toEqual({ error: "Panel module identity mismatch" });
  expect(communityFailureReply("denied")).toEqual({ error: "Panel capability denied" });
  expect(communityFailureReply("call", null)).toEqual({ error: "Panel call failed" });
  expect(communityFailureReply("call", new Error("Remote detail"))).toEqual({ error: "Remote detail" });
});
