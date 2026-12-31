import { ChatModel } from "aleph/panel";
import { computed, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { Diff, type Change, type DiffSource } from "./Diff";
import { completeOwner, type EvidenceOwner, type EvidenceChange } from "./workspaceReferences";

export type EvidenceSource = { available?: boolean; owner?: EvidenceOwner; changes?: unknown; code_check?: unknown };
type Check = {
  diagnostics: { file: string; line: number; col: number; severity: string; message: string }[];
  truncated: boolean;
  execution?: { kind: "check" | "test" | "other"; output_truncated: boolean; drain_incomplete: boolean;
    process: { status: "not_run" | "timed_out" | "missing_exit" | "failed" } |
      { status: "exited"; exit_code: number } | { status: "signaled"; signal: number } };
};

export function evidenceChanges(owner: EvidenceOwner, input: unknown, expanded: boolean, split: boolean): EvidenceChange[] {
  const version = (v: unknown) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v);
  if (!completeOwner(owner) || !Array.isArray(input) || !input.every(c => version(c?.versions?.before) && version(c?.versions?.after))) return [];
  const changes = ChatModel.evidenceDiff(input, expanded, split) as Change[];
  return changes.map((change, i) => ({ owner, versions: input[i].versions, change }));
}

function processLabel(t: Translator, execution: Check["execution"]) {
  if (!execution) return t("chat.panel.evidence_missing");
  const p = execution.process;
  switch (p.status) {
    case "not_run": return t("chat.panel.evidence_not_run");
    case "exited": return t("chat.panel.evidence_exited", { code: String(p.exit_code) });
    case "timed_out": return t("chat.panel.evidence_timeout");
    case "signaled": return t("chat.panel.evidence_signal", { signal: String(p.signal) });
    case "missing_exit": return t("chat.panel.evidence_missing_exit");
    case "failed": return t("chat.panel.evidence_failed");
  }
}

export function EvidenceView(props: { t: Translator; role: "diff" | "diagnostic" | "verification";
  source?: EvidenceSource; splitAt: DiffSource["splitAt"] }) {
  const missing = () => <Text class="text-muted-foreground">{props.t("chat.panel.evidence_missing")}</Text>;
  if (props.role === "diff") {
    const source: DiffSource = { splitAt: props.splitAt, read: (_, expanded, split) => {
      const s = props.source;
      return s?.owner && !s.code_check ? evidenceChanges(s.owner, s.changes, expanded, split).map(r => r.change) : [];
    } };
    return <Diff t={props.t} source={source} empty={props.t("chat.panel.evidence_missing")}
      callKey={() => props.source?.owner?.call ?? ""} />;
  }
  const check = computed(() => props.source?.code_check && !props.source.changes ?
    ChatModel.evidenceCheck(props.source.code_check) as Check | null : null);
  return <If when={check()} else={missing()}>{value => <View class="gap-1" selectable>
    <If when={value().truncated || value().execution?.output_truncated || value().execution?.drain_incomplete}>
      <Text class="text-muted-foreground">{props.t("chat.panel.evidence_truncated")}</Text>
    </If>
    <If when={props.role === "verification"} else={<If when={value().diagnostics.length > 0} else={missing()}>
      <Each of={value().diagnostics}>{d => <View class="gap-1">
        <Text class="font-mono">{d().file}:{d().line}:{d().col} · {d().severity}</Text>
        <Text>{d().message}</Text>
      </View>}</Each>
    </If>}>
      <Text>{processLabel(props.t, value().execution)}</Text>
    </If>
  </View>}</If>;
}
