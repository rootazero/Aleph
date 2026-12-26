// Run on a portrait device without synthetic window or keyboard overrides.
import { open, test } from "nsh/test";
import { captureGallery } from "./captureGallery";

test("glass touch capture", async () => {
  await captureGallery(await open("./Mobile.tsx"), "touch");
}, 240000);
