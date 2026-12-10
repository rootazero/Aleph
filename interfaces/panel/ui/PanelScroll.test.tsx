import { expect, open, test } from "nsh/test";

test("PanelScroll touches the column top and insets its content once", async () => {
  const app = await open("./PanelScroll.fixture.tsx", { platform: "web", width: 1024, height: 240 });
  const column = app.layout("id:top-column")!;
  const scroll = app.layout("id:top-scroll");
  const content = app.layout("id:top-content")!;
  expect(scroll?.y ?? content.y).toBeLessThan(column.y + 2);
  expect(content.y - scroll!.y).toBe(40);
  await app.scroll("id:top-scroll", 24);
  expect(app.layout("id:top-content")!.y).toBeLessThan(content.y);
});

test("PanelScroll below a header adds no band inset", async () => {
  const app = await open("./PanelScroll.fixture.tsx", { platform: "web", width: 1024, height: 240 });
  const column = app.layout("id:lower-column")!;
  const scroll = app.layout("id:lower-scroll");
  const content = app.layout("id:lower-content")!;
  expect(scroll?.y ?? content.y).toBe(column.y);
  expect(content.y).toBe(scroll?.y ?? column.y);
});
