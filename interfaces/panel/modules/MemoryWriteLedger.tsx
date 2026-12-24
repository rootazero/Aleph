import type { Translator } from "../i18n";
import { cleanup, Overlay, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../shell/sdk";
import { PanelAction, PanelEmpty, PanelFloat, PanelStatus } from "../ui";

type Decision = { action: string; reason: string; subject: string; created_at: number };
type Ledger = { rows: Decision[]; truncated: boolean };

function isDecision(row: unknown): row is Decision {
  if (typeof row !== "object" || row === null) return false;
  const entry = row as Partial<Decision>;
  return typeof entry.action === "string" && typeof entry.reason === "string"
    && typeof entry.subject === "string" && typeof entry.created_at === "number"
    && Number.isFinite(new Date(entry.created_at * 1000).getTime());
}

export function MemoryWriteLedger(props: { t: Translator; sdk: PanelSdk; agentId: string; close: () => void }) {
  const agentId = props.agentId;
  const ledger = signal<Ledger | null>(null);
  const failed = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });

  async function load() {
    try {
      const result = await props.sdk.invoke("memory.trace", {
        agent_id: agentId, target: "", kind: "write_decision", max_results: 20,
      }) as { target: string; write_decisions?: unknown; truncated?: boolean };
      if (!mounted || !props.sdk.active()) return;
      const rows = result?.write_decisions === undefined ? [] : result.write_decisions;
      if (result?.target !== "" || !Array.isArray(rows) || !rows.every(isDecision)) {
        throw new Error("Invalid write decision ledger.");
      }
      ledger.set({ rows, truncated: result.truncated === true });
    } catch {
      if (mounted && props.sdk.active()) failed.set(true);
    }
  }

  void load();

  return <Overlay class="inset-0 items-center justify-center bg-black/30 p-4" onPressOutside={props.close} onCancel={props.close}>
    <PanelFloat class="w-full max-w-lg gap-3 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-lg font-semibold text-foreground">{props.t("memory.panel.recent_writes")}</Text>
        <PanelAction tone="quiet" onPress={props.close} label={props.t("memory.panel.hide_writes")} />
      </View>
      <If when={failed()}><PanelStatus error message={props.t("memory.panel.write_failed")} /></If>
      <If when={!ledger() && !failed()}><PanelStatus message={props.t("memory.panel.write_loading")} /></If>
      <If when={ledger()}>{(data) => <Scroll class="max-h-80" scrollbar>
        <View class="gap-2">
          <If when={!data().rows.length}><PanelEmpty text={props.t("memory.panel.no_writes")} /></If>
          <Each of={data().rows.map((entry, index) => ({ entry, index }))} key={(row) => row.index}>{(row) => <View>
            <Text class="text-sm text-foreground">{row().entry.subject}</Text>
            <Text class="text-sm text-muted-foreground">{`${row().entry.action} · ${row().entry.reason}`}</Text>
            <Text class="text-xs tabular-nums text-muted-foreground">{new Date(row().entry.created_at * 1000).toISOString()}</Text>
          </View>}</Each>
          <If when={data().truncated}><PanelStatus message={props.t("memory.panel.old_writes")} /></If>
        </View>
      </Scroll>}</If>
    </PanelFloat>
  </Overlay>;
}
