import { type MessageRef, type Translator } from "../i18n";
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

export type ExportNotice = { outcome: ExportOutcome; detail: MessageRef } | MessageRef | string;
export function memoryExportStatus(t: Translator, notice: ExportNotice) {
  if (typeof notice === "string") return notice;
  if (!("outcome" in notice)) return t(notice);
  const { outcome, detail } = notice;
  const label = outcome === "saved" ? (t("memory.panel.export_saved"))
    : outcome === "canceled" ? (t("memory.panel.export_export_canceled"))
    : t("memory.panel.export_download_started");
  return t("memory.panel.export_summary", { status: label, details: t(detail) });
}

export function MemoryExport(props: {
  sdk: PanelSdk;
  t: Translator;
  agentId?: () => string;
  toolbar?: (action: JSX.Element) => JSX.Element;
}) {
  const saving = signal(false);
  const status = signal<ExportNotice>("");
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
      if (scoped()) status.set({ outcome, detail: truncated
        ? { key: "memory.panel.export_count_of_total_available_memory_facts", args: { count: String(count), total: String(page.total) } }
        : { key: "memory.panel.export_count_memory_facts", args: { count: String(count) } } });
    } catch {
      if (scoped()) status.set({ key: "memory.panel.export_unable_to_export_memory_facts", args: undefined });
    } finally {
      if (active()) saving.set(false);
    }
  }

  const action = <PanelAction class="self-start" disabled={saving()} onPress={() => void save()}
    label={saving() ? props.t("memory.panel.export_preparing_export") : props.t("memory.panel.export_export_memory_facts")} />;
  const feedback = <If when={status()}>{(message) => <PanelStatus message={memoryExportStatus(props.t, message())} />}</If>;
  if (props.toolbar) return <>{props.toolbar(action)}{feedback}</>;
  return <View class="gap-1">{action}{feedback}</View>;
}
