import { cleanup, host, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { PANEL_CONTROL } from "../shell/panelLook";
import type { PanelSdk } from "../shell/sdk";

const FACT_LIMIT = 1000;

export function MemoryExport(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const saving = signal(false);
  const status = signal("");
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  async function save() {
    if (!active() || saving()) return;
    saving.set(true);
    status.set("");
    try {
      const page = await props.sdk.invoke("memory.listFacts", { agent_id: "main", limit: FACT_LIMIT, offset: 0 }) as {
        facts: unknown[]; total: number;
      };
      if (!active()) return;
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
      let saved: boolean;
      if (PanelModel.nativeExportAvailable()) {
        saved = await PanelModel.saveNativeMemoryExport(content);
      } else {
        const response = await host.call("aleph.saveMemoryExport", { content }) as { ok?: boolean } | null;
        if (response?.ok !== true) throw new Error("The host could not save the memory export");
        saved = true;
      }
      if (active() && saved) {
        status.set(truncated ? t(`Exported ${count} of ${page.total} available memory facts.`, `已导出 ${page.total} 条事实中的 ${count} 条。`)
          : t(`Exported ${count} memory facts.`, `已导出 ${count} 条记忆事实。`));
      }
    } catch {
      if (active()) status.set(t("Unable to export memory facts.", "无法导出记忆事实。"));
    } finally {
      if (active()) saving.set(false);
    }
  }

  return <View class="gap-1">
    <Button class={PANEL_CONTROL} disabled={saving()} onPress={() => void save()}><Text>{saving()
      ? t("Preparing export…", "正在准备导出…") : t("Export memory facts", "导出记忆事实")}</Text></Button>
    <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
  </View>;
}
