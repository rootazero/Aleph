import { cleanup, host, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelModel } from "aleph/panel";
import type { PanelSdk } from "../shell/sdk";

const FACT_LIMIT = 1000;

export async function saveMemoryExport(content: string): Promise<boolean> {
  if (PanelModel.nativeExportAvailable()) return PanelModel.saveNativeMemoryExport(content);
  const response = await host.call("aleph.saveMemoryExport", { content }) as { ok?: boolean } | null;
  if (response?.ok !== true) throw new Error("The host could not save the memory export");
  return true;
}

export function MemoryExport(props: { sdk: PanelSdk; agentId?: () => string }) {
  const saving = signal(false);
  const status = signal("");
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  async function save() {
    if (!active() || saving()) return;
    const agentId = () => props.agentId?.() ?? "main";
    const requestedAgent = agentId();
    const scoped = () => active() && requestedAgent === agentId();
    saving.set(true);
    status.set("");
    try {
      const page = await props.sdk.invoke("memory.listFacts", { agent_id: requestedAgent, limit: FACT_LIMIT, offset: 0 }) as {
        facts: unknown[]; total: number;
      };
      if (!scoped()) return;
      if (!Array.isArray(page?.facts) || page.facts.length > FACT_LIMIT ||
          !Number.isSafeInteger(page.total) || page.total < page.facts.length) {
        throw new Error("Invalid memory export response");
      }
      const count = page.facts.length;
      const truncated = page.total > count;
      const content = JSON.stringify({
        export_type: "memory_facts",
        exported_at: new Date().toISOString(),
        total_facts: count,
        available_facts: page.total,
        truncated,
        facts: page.facts,
      }, null, 2);
      const saved = await saveMemoryExport(content);
      if (scoped() && saved) {
        status.set(truncated ? `Exported ${count} of ${page.total} available memory facts.` : `Exported ${count} memory facts.`);
      }
    } catch {
      if (scoped()) status.set("Unable to export memory facts.");
    } finally {
      if (active()) saving.set(false);
    }
  }

  return <View class="gap-1">
    <Button disabled={saving()} onPress={() => void save()}><Text>{saving() ? "Preparing export…" : "Export memory facts"}</Text></Button>
    <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
  </View>;
}
