// Run on a portrait device without synthetic window or keyboard overrides.
import { open, test } from "nsh/test";
import { captureGallery } from "./captureGallery";

// Run each name with --filter in its own copy to keep the original frame names.
for (const variant of ["Clear", "Frosted"] as const) {
  test("glass touch capture " + variant, async () => {
    await captureGallery(await open("./Mobile.tsx"), "touch", variant);
  }, 150000);
}
