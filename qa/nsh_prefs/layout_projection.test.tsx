import { PanelModel } from "aleph/panel";
import { test, expect } from "nsh/test";

test("measure layout projection", () => {
  for (const count of [0, 100, 1000]) {
    const order = Array.from({ length: count }, (_, index) => ({ plugin_id: "fixture", tab_id: `tab-${index}` }));
    const stored = JSON.stringify({ version: 1, order, hidden: order.filter((_, index) => index % 2 === 0), active: null });
    for (let i = 0; i < 20; i++) PanelModel.view(null, stored);
    const samples = Array.from({ length: 9 }, () => {
      const started = performance.now();
      for (let i = 0; i < 120; i++) PanelModel.view(null, stored);
      return (performance.now() - started) / 120;
    });
    samples.sort((a, b) => a - b);
    console.log(`layout-projection stored=${count} median_ms=${samples[4].toFixed(4)} min_ms=${samples[0].toFixed(4)} max_ms=${samples[8].toFixed(4)}`);
    const projected = PanelModel.view(null, stored) as { layout: { order: string[] } };
    expect(projected.layout.order.length).toBe(count + 4);
  }
});
