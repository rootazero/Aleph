import { computed, effect, signal, Text, token, View } from "nsh";
import { Button } from "nsh/base";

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
      <Text class={span.emphasis ? "font-bold underline" : ""}>{span.text}</Text>
    ))}</Text>
  </View>;
}

export type DiffSource = {
  splitAt: (width: number) => boolean;
  read: (key: string, expanded: boolean, split: boolean) => Change[];
};

export function Diff(props: { source: DiffSource; callKey: () => string }) {
  const full = signal(false);
  const width = signal(0);
  const split = signal(false);
  effect(() => split.set(props.source.splitAt(width())));
  const changes = computed(() => props.source.read(props.callKey(), full(), split()));
  return (
    <View class="gap-2" selectable onLayout={({ bounds }) => width.set(Math.floor(bounds.size.width) - 18)}>
      <Each of={changes()}>
        {(change) => (
          <View class="gap-1 rounded-(--radius) border border-border p-2">
            <Text class="font-mono text-sm">{change().path}{change().label && ` · ${change().label}`}</Text>
            <If when={change().unavailable}>
              <Text class="text-muted-foreground">{change().unavailable}</Text>
            </If>
            <If when={!change().unavailable && !change().lines.length && !change().pairs.length}>
              <Text class="text-muted-foreground">No changed lines.</Text>
            </If>
            <Each of={change().lines}>{(line) => <DiffLine line={line()} />}</Each>
            <If when={change().pairs.length > 0}>
              <View class="flex-row gap-2">
                <Text class="min-w-0 flex-1 text-muted-foreground">Before</Text>
                <Text class="min-w-0 flex-1 text-muted-foreground">After</Text>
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
                {change().hidden} more lines{change().hiddenHunks ? ` · ${change().hiddenHunks} hidden hunks` : ""}
              </Text>
            </If>
          </View>
        )}
      </Each>
      <If when={full() || changes().some((change) => change.hidden > 0)}>
        <Button onPress={() => full.update((value) => !value)} class="self-start rounded px-2 py-1 hover:bg-muted">
          <Text>{full() ? "Show less diff" : "Show full diff"}</Text>
        </Button>
      </If>
    </View>
  );
}
