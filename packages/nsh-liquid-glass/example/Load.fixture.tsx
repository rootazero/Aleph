// Run as Load.test.tsx in a disposable native kit. Use wall timestamps to
// match external process samples. The harness time includes command delivery.
import { open, test } from "nsh/test";

test("compare grouped, single and bare foregrounds", async () => {
  const app = await open("./App.tsx");
  for (const scene of ["Gallery", "Lens", "Bare", "Gallery"]) {
    if (!app.shows(scene)) throw Error("Expected " + scene);
    await app.wait(900);
    const idle = Date.now();
    await app.wait(2400);
    const start = Date.now();
    for (let step = 0; step < 16; step++) {
      await app.scroll("id:bands", step % 2 ? -50 : 50);
      await app.wait(80);
    }
    console.log("LOAD " + JSON.stringify({ scene, idle, start, end: Date.now() }));
    await app.press("id:scene");
  }
}, 120000);
