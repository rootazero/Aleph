import type { Translator } from "../../i18n";
import { computed, List, signal, Text, token, View } from "nsh";
import { PanelAction, PanelSection } from "../../ui";

type Span = { text: string; emphasis: boolean };
type Line = { old_no: number | null; new_no: number | null; tag: "add" | "del" | "ctx"; spans: Span[] };
type Pair = { old: Line | null; new: Line | null };
export type Change = {
  path: string;
  label: string;
  unavailable: string | null;
  lines: Line[];
  pairs: Pair[];
  hidden: number;
  hiddenHunks: number;
};

const marker = { add: "+", del: "−", ctx: " " };
const lineRole = { add: "tr-diff-add", del: "tr-diff-del", ctx: "tr-diff-ctx" } as const;
const gutterColor = () => token("tr-diff-gutter") || token("muted-foreground");

const emphasisClass = "font-bold underline";

function DiffLine(props: { line: Line; side?: "old" | "new" }) {
  const role = () => lineRole[props.line.tag];
  const ink = () => token(role()) || token("foreground");
  const background = () => {
    const tag = props.line.tag;
    return tag === "ctx" ? undefined : token(`${lineRole[tag]}-bg`);
  };
  return <View class="min-w-0 flex-1 flex-row items-start gap-1 px-1"
    style={{ backgroundColor: background() }}>
    <If when={props.side !== "new"}>
      <Text class="min-w-9 shrink-0 text-right font-mono" style={{ color: gutterColor() }}>{props.line.old_no ?? ""}</Text>
    </If>
    <If when={props.side !== "old"}>
      <Text class="min-w-9 shrink-0 text-right font-mono" style={{ color: gutterColor() }}>{props.line.new_no ?? ""}</Text>
    </If>
    <Text class="w-3 shrink-0 font-mono" style={{ color: ink() }}>{marker[props.line.tag]}</Text>
    <Text class="min-w-0 flex-1 font-mono" style={{ color: ink() }}>{props.line.spans.map((span) => (
      <Text class={span.emphasis ? emphasisClass : ""}>{span.text}</Text>
    ))}</Text>
  </View>;
}

export type DiffSource = {
  splitAt: (width: number) => boolean;
  read: (key: string, expanded: boolean, split: boolean) => Change[];
};

export function Diff(props: { t: Translator; source: DiffSource; callKey: () => string; empty?: string }) {
  const full = signal(false);
  const width = signal(0);
  const split = computed(() => props.source.splitAt(width()));
  const changes = computed(() => props.source.read(props.callKey(), full(), split()));
  return (
    <View class="gap-2" selectable onLayout={({ bounds }) => width.set(Math.floor(bounds.size.width) - 26)}>
      <If when={!changes().length && props.empty}><Text class="text-muted-foreground">{props.empty}</Text></If>
      <Each of={changes()}>
        {(change) => (
          <PanelSection gap="gap-1">
            <Text class="font-mono text-sm">{change().path}{change().label && ` · ${change().label}`}</Text>
            <If when={change().unavailable}>
              <Text class="text-muted-foreground">{change().unavailable}</Text>
            </If>
            <If when={!change().unavailable && !change().lines.length && !change().pairs.length}>
              <Text class="text-muted-foreground">{props.t("transcript.panel.no_changed_lines")}</Text>
            </If>
            <Each of={change().lines}>{(line) => <DiffLine line={line()} />}</Each>
            <If when={change().pairs.length > 0}>
              <View class="flex-row gap-2">
                <Text class="min-w-0 flex-1 text-muted-foreground">{props.t("transcript.panel.before")}</Text>
                <Text class="min-w-0 flex-1 text-muted-foreground">{props.t("transcript.panel.after")}</Text>
              </View>
            </If>
            <Each of={change().pairs}>
              {(pair) => <View class="flex-row gap-2">
                <If when={pair().old} else={<View class="min-w-0 flex-1" />}>
                  {(line) => <DiffLine line={line()} side="old" />}
                </If>
                <If when={pair().new} else={<View class="min-w-0 flex-1" />}>
                  {(line) => <DiffLine line={line()} side="new" />}
                </If>
              </View>}
            </Each>
            <If when={change().hidden > 0}>
              <Text class="text-muted-foreground">
                {props.t("transcript.panel.more_lines", { count: change().hidden })}{change().hiddenHunks ? " · " + props.t("transcript.panel.hidden_hunks", { count: change().hiddenHunks }) : ""}
              </Text>
            </If>
          </PanelSection>
        )}
      </Each>
      <If when={changes().length > 0 && (full() || changes().some((change) => change.hidden > 0))}>
        <PanelAction onPress={() => full.update((value) => !value)} tone="quiet" class="self-start" label={full() ? props.t("transcript.panel.show_less_diff") : props.t("transcript.panel.show_full_diff")} />
      </If>
    </View>
  );
}

/** Keep Git headers, rename and mode information alongside the shared line renderer. */
export function GitPatch(props: { patch: () => string; virtualized?: boolean }) {
  const rows = computed(() => {
    let old = 0, next = 0;
    const lines = props.patch().split("\n");
    if (lines[lines.length - 1] === "") lines.pop();
    return lines.map((text): Line | string => {
      const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(text);
      if (hunk) {
        old = Number(hunk[1]);
        next = Number(hunk[2]);
        return text;
      }
      if (text.startsWith("diff --git ")) old = next = 0;
      if ((!old && !next && (text.startsWith("--- ") || text.startsWith("+++ "))) || !/^[+ -]/.test(text)) return text;
      const tag = text[0] === "+" ? "add" : text[0] === "-" ? "del" : "ctx";
      return { tag, old_no: tag === "add" || !old ? null : old++, new_no: tag === "del" || !next ? null : next++,
        spans: [{ text: text.slice(1), emphasis: false }] };
    });
  });
  const line = (row: () => string | Line) => <If when={typeof row() === "string"} else={<DiffLine line={row() as Line} />}>
    <Text class="font-mono text-muted-foreground">{row() as string}</Text>
  </If>;
  if (props.virtualized) {
    const items = computed(() => rows().map((row, index) => ({ row, key: String(index) })));
    return <List class="min-h-0 flex-1" each={items()} keyExtractor={item => item.key}>
      {item => <View class="mb-1" selectable>{line(() => item().row)}</View>}
    </List>;
  }
  return <View class="gap-1" selectable><Each of={rows()}>{line}</Each></View>;
}
