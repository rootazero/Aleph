import { expect, open, test } from "nsh/test";
import { glassStyle } from "../index";

test("motion and material policy", () => {
  expect(glassStyle(true, true, false).glassEffect).toBe("regular interactive");
  expect(glassStyle(true, true, true).glassEffect).toBe("regular");
  expect(glassStyle(true, false, false).glassEffect).toBe("regular");
  expect(glassStyle(false, true, false).glassEffect).toBe("none");
});

test("independent controls retain semantics", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 720, height: 530 });
  await app.press("id:count");
  expect(app.shows("Count 1")).toBe(true);
  expect(app.enabled("id:disabled")).toBe(false);
  expect(app.count("id:count")).toBe(1);
  await app.press("id:material");
  expect(app.shows("Count 1")).toBe(true);
  await app.press("id:reset");
  expect(app.shows("Count 0")).toBe(true);
});
