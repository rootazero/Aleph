// Copy to Capture.test.tsx in a disposable kit for native screenshots only.
import { open, test } from "nsh/test";
import { captureGallery } from "./captureGallery";

test("glass capture", async () => {
  await captureGallery(await open("./App.tsx"), "desktop");
}, 150000);
