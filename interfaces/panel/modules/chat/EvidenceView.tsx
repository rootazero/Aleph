import { ChatModel } from "aleph/panel";
import { computed, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { Diff, type Change, type DiffSource } from "./Diff";
import { completeOwner, evidenceLines, type LineRange, type EvidenceOwner, type EvidenceChange } from "./workspaceReferences";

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

type FileHunks = { added: number; removed: number; hunks: { old_start: number; new_start: number;
  lines: { tag: "add" | "del" | "ctx"; text: string }[] }[] };

// The Rust decoder checks file shape. Reject partial or inconsistent coordinates before exposing gutters.
function intact(file: FileHunks) {
  let old = 1, next = 1, total = 0, added = 0, removed = 0;
  for (const hunk of file.hunks) {
    if (hunk.old_start < old || hunk.old_start - old !== hunk.new_start - next) return false;
    old = hunk.old_start;
    next = hunk.new_start;
    for (const line of hunk.lines) {
      if (++total > 400 || line.text.includes("\n")) return false;
      if (line.tag === "add") added++; else old++;
      if (line.tag === "del") removed++; else next++;
      if (old > 0xffffffff || next > 0xffffffff) return false;
    }
  }
  return added === file.added && removed === file.removed;
}

function visibleRange(change: Change, { side, start, end }: LineRange) {
  const rows = change.pairs.length ? change.pairs.map(pair => side === "before" ? pair.old : pair.new) : change.lines;
  let expected = start;
  for (const row of rows) {
    const number = side === "before" ? row?.old_no : row?.new_no;
    if (number === expected && ++expected > end) return true;
  }
  return false;
}

export function containsLines(source: EvidenceSource, range: LineRange) {
  if (!source.owner || source.code_check || !Array.isArray(source.changes)) return false;
  const changes = evidenceChanges(source.owner, source.changes, true, false);
  const match = evidenceLines(range.owner, changes, range.path);
  return !!match && match.versions[range.side] === range.version && intact(source.changes[changes.indexOf(match)]) &&
    visibleRange(match.change, range);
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
  source?: EvidenceSource; reference?: string; feedback?(range: LineRange, summary: string): void; splitAt: DiffSource["splitAt"] }) {
  const missing = () => <Text class="text-muted-foreground">{props.t("chat.panel.evidence_missing")}</Text>;
  if (props.role === "diff") {
    const pick = signal<{ source: EvidenceSource; range: LineRange; anchor: number } | undefined>(undefined);
    const invalid = signal<EvidenceSource | undefined>(undefined);
    const source: DiffSource = { splitAt: props.splitAt, read: (_, expanded, split) => {
      const s = props.source;
      if (!s?.owner || s.code_check || !Array.isArray(s.changes)) return [];
      const files = s.changes, reference = props.reference, feedback = props.feedback;
      return evidenceChanges(s.owner, files, expanded, split).map(({ change, owner, versions }, index) => {
        if (!reference || !feedback || !intact(files[index])) return change;
        const current = computed(() => {
          const selected = pick();
          return selected?.source === s && selected.range.path === change.path && selected.range.reference === reference &&
            visibleRange(change, selected.range) ? selected : undefined;
        });
        const summary = () => {
          const r = current()?.range;
          if (!r) return;
          const message = /:(\d{1,12})$/.exec(owner.message)?.[1] ?? owner.message.slice(-8);
          const side = props.t(r.side === "before" ? "transcript.panel.before" : "transcript.panel.after");
          return `${r.path} · ${side} ${r.start}–${r.end} · #${message} · ${r.version.slice(0, 8)}`;
        };
        change.picker = {
          selected(side, line) {
            const r = current()?.range;
            return r?.side === side && line >= r.start && line <= r.end;
          },
          pick(side, line) {
            const prior = current();
            const anchor = prior?.range.side === side ? prior.anchor : line;
            const range: LineRange = { type: "lines", owner, reference, path: change.path, side, version: versions[side],
              start: Math.min(anchor, line), end: Math.max(anchor, line) };
            if (range.end - range.start >= 256 || !visibleRange(change, range)) {
              pick.set(undefined);
              invalid.set(s);
              return;
            }
            invalid.set(undefined);
            pick.set({ source: s, range, anchor });
          },
          summary,
          attach() {
            const r = current()?.range, label = summary();
            if (r && label && props.source === s && props.feedback) feedback(r, label);
          },
        };
        return change;
      });
    } };
    return <View class="gap-1">
      <Diff t={props.t} source={source} empty={props.t("chat.panel.evidence_missing")} callKey={() => props.source?.owner?.call ?? ""} />
      <If when={invalid() && invalid() === props.source}><Text>{props.t("workbench.panel.selection_unavailable")}</Text></If>
    </View>;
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
