import { cleanup, host, signal, View, type JSX } from "nsh";
import { PanelModel } from "aleph/panel";
import { PanelAction, PanelStatus } from "../ui";
import type { PanelSdk } from "../shell/sdk";

const FACT_LIMIT = 1000;

type ExportOutcome = "saved" | "canceled" | "download-started";

export async function saveMemoryExport(content: string, format: "json" | "markdown" = "json"): Promise<ExportOutcome> {
  if (PanelModel.nativeExportAvailable()) {
    return await PanelModel.saveNativeMemoryExport(content, format) ? "saved" : "canceled";
  }
  const response = await host.call("aleph.saveMemoryExport", format === "json" ? { content } : { content, format }) as { ok?: boolean } | null;
  if (response?.ok !== true) throw new Error("The host could not save the memory export");
  return "download-started";
}

export function memoryExportStatus(outcome: ExportOutcome, chinese: boolean, details = "") {
  const label = outcome === "saved" ? (chinese ? "已保存" : "Saved")
    : outcome === "canceled" ? (chinese ? "已取消导出" : "Export canceled")
    : chinese ? "已发起下载" : "Download started";
  return details ? `${label} · ${details}` : `${label}.`;
}

export function MemoryExport(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  agentId?: () => string;
  toolbar?: (action: JSX.Element) => JSX.Element;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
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
      const outcome = await saveMemoryExport(content);
      if (scoped()) status.set(memoryExportStatus(outcome, props.chinese(), truncated
        ? label(`${page.total} 条可用记忆事实中的 ${count} 条`, `${count} of ${page.total} available memory facts`)
        : label(`${count} 条记忆事实`, `${count} memory facts`)));
    } catch {
      if (scoped()) status.set(label("无法导出记忆事实。", "Unable to export memory facts."));
    } finally {
      if (active()) saving.set(false);
    }
  }

  const action = <PanelAction class="self-start" disabled={saving()} onPress={() => void save()}
    label={saving() ? label("正在准备导出…", "Preparing export…") : label("导出记忆事实", "Export memory facts")} />;
  const feedback = <If when={status()}>{(message) => <PanelStatus message={message()} />}</If>;
  if (props.toolbar) return <>{props.toolbar(action)}{feedback}</>;
  return <View class="gap-1">{action}{feedback}</View>;
}
