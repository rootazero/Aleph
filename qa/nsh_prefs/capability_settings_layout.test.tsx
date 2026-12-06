import { expect, open, test } from "nsh/test";
import type { CapabilitySetting } from "./shell/capabilitySettings";

for (const page of ["commands", "capability-groups"] as const) {
  test(`measure capability settings layout ${page}`, async () => {
    const groups = page === "capability-groups";
    const endpoint = "https://aleph-bench.test";
    const subject = "0123456789abcdef0123456789abcdef";
    const count = groups ? 2 : 48;
    const rows = Array.from({ length: count }, (_, index) => ({
      id: `benchmark-${index}`, kind: groups ? "group" : "builtin", label: `Bench row ${index}`,
      category: groups ? "capability groups" : "built-in commands", origin: "Aleph",
      configured_enabled: true, effective_enabled: true, runtime_state: "enabled", editable: true,
      aliases: groups ? [] : [`/command-${index}`], revision: "1",
      ...(groups ? { members: [{
        id: index ? "memory" : "terminal", provider: index ? "memory" : "terminal",
        status: index ? "running" : "cold", native_enabled: true, effective_enabled: true, outcome: "applied",
      }] } : {
        group: ["cron", "agent", "session", "task"][index % 4],
        description: `Description for built-in command ${index}`, param_hint: "[action] [id]",
      }),
    }));
    let revision = 0;
    const label = () => `Bench changed ${revision}`;
    const app = await open("./App.tsx", { platform: "web", width: 1100, height: 780, host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false }),
      "aleph.initialRoute": () => ({ settings: page }),
      "aleph.navigate": () => ({ result: null }),
      "aleph.rpc": ({ method }: { method: string }) => {
        if (method === "health") return { result: { status: "healthy" } };
        if (method === "panel.capabilities.snapshot") {
          return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        }
        if (method === "capabilities.settings.list") {
          const items: CapabilitySetting[] = [{ ...rows[0], label: label() }, ...rows.slice(1)];
          return { result: { items } };
        }
        return { error: { code: -32601, message: "Fixture method unavailable" } };
      },
    } } });
    await app.waitFor(label());
    const sample = async () => {
      const started = performance.now();
      revision += 1;
      await app.host.send("aleph.event", { topic: "config.changed", data: {} });
      await app.waitFor(label());
      const layout = app.layout(label());
      expect(layout !== null).toBe(true);
      return performance.now() - started;
    };
    for (let index = 0; index < 20; index += 1) await sample();
    const measured: number[] = [];
    for (let block = 0; block < 9; block += 1) {
      const values: number[] = [];
      for (let index = 0; index < 120; index += 1) values.push(await sample());
      values.sort((left, right) => left - right);
      measured.push((values[59] + values[60]) / 2);
    }
    measured.sort((left, right) => left - right);
    console.log(`SETTINGS_BENCH ${JSON.stringify({ page, rows: count, median: measured[4], min: measured[0], max: measured[8], samples: measured })}`);
  }, 300_000);
}
