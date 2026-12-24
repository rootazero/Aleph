import type { Translator } from "../../i18n";
import { computed, effect, signal, Text, token, View } from "nsh";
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

export function Diff(props: { t: Translator; source: DiffSource; callKey: () => string }) {
  const full = signal(false);
  const width = signal(0);
  const split = signal(false);
  effect(() => split.set(props.source.splitAt(width())));
  const changes = computed(() => props.source.read(props.callKey(), full(), split()));
  return (
    <View class="gap-2" selectable onLayout={({ bounds }) => width.set(Math.floor(bounds.size.width) - 26)}>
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
      <If when={full() || changes().some((change) => change.hidden > 0)}>
        <PanelAction onPress={() => full.update((value) => !value)} tone="quiet" class="self-start" label={full() ? props.t("transcript.panel.show_less_diff") : props.t("transcript.panel.show_full_diff")} />
      </If>
    </View>
  );
}
