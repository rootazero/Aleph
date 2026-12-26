import type { App } from "nsh/test";

export async function captureGallery(app: App, input: "desktop" | "touch") {
  const snap = async (name: string) => {
    await app.wait(280);
    await app.screenshot(name + ".png");
  };
  const press = (id: string) => app.press("id:" + id);
  const log = (data: unknown) => console.log("GLASS " + JSON.stringify(data));
  const lens = app.layout("id:lens");
  if (!lens || lens.clipped) throw Error("Show the entire lens before capture");
  log({ count: app.layout("id:count"), lens, gallery: app.layout("id:gallery"), tree: app.accessibility() });
  const distances = [17, 29, 41, 53, 26, 34, 12, 19, 32, 15, 28, 43, 16, 22, 39];
  const sweep = async (label: string) => {
    await snap(label + 0);
    for (let i = 0; i < distances.length; ++i) {
      await app.scroll("id:bands", distances[i]);
      await snap(label + (i + 1));
    }
  };
  await snap("start");
  await sweep("lens");
  await app.wait(1100);
  await snap("idle");
  if (app.enabled("id:motion")) await press("motion");
  await press("top");
  await press("scene");
  await press("scene");
  await sweep("bare");
  await press("scene");
  await press("top");
  if (input === "touch") {
    await press("material");
    if (!app.shows("Clear")) throw Error("Clear material not selected");
    await sweep("clear-lens");
    await app.wait(1100);
    await snap("clear-idle");
    await press("top");
    await press("scene");
    await press("scene");
    await sweep("clear-bare");
    await press("scene");
    await press("top");
    await press("material");
    await press("material");
    if (!app.shows("Frosted") || !app.shows("Gallery")) throw Error("Gallery not restored");
  }
  if (input === "desktop") {
    await app.hover("id:material");
    await snap("button");
    await app.hover("id:count");
    await snap("feedback");
  }
  await press("count");
  if (!app.shows("Count 1") || app.enabled("id:disabled")) throw Error("Disabled control or count mismatch");
  await press("reset");
  if (input === "desktop") await app.hover("id:lake");
  if (!app.accessibility("id:hill")?.selected) throw Error("Lost Hill selection");
  await snap(input === "desktop" ? "hover" : "selected");
  await press("lake");
  if (!app.accessibility("id:lake")?.selected) throw Error("Lake not selected");
  const delays = [];
  for (let i = 0; i < 5; ++i) {
    const start = Date.now();
    await press("menu");
    await app.waitFor("id:close");
    delays.push(Date.now() - start);
    if (!i) await snap("menu");
    await press("close");
  }
  await app.type("id:editor", "Jade");
  await press("tone");
  await snap("dark");
  await press("tone");
  await press("material");
  await snap("clear");
  await press("material");
  await snap("solid");
  await press("material");
  if (app.count("id:editor") !== 1 || app.value("id:editor") !== "Jade") throw Error("Lost draft");
  await press("bottom");
  await snap("end");
  await press("top");
  await snap("restored");
  log({ interactions: true, popup_ms: delays, route: app.texts("id:route") });
}
