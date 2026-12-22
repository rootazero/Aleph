import { signal, Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { PANEL_HEADING } from "./Layout";
import { springTransition } from "./motion";

// The Panel's type roles. Sizes come from `nsh.json`'s scale (body 13 px,
// small 12 px, meta 10 px); pages pick a role, not a size.

const HEADING = {
  1: PANEL_HEADING,
  2: "text-sm font-semibold text-foreground",
} as const;

/** A page title (level 1) or a section title (level 2). */
export function PanelHeading(props: { level: 1 | 2; children: string }) {
  return <Text role="header" accessibilityLevel={props.level} class={HEADING[props.level]}>{props.children}</Text>;
}

/**
 * Small metadata: counts, timestamps, token totals, states. The text is shown
 * as written (units such as `ms` keep their case). `numeric` sets monospaced
 * tabular figures, so changing digits do not shift the line.
 */
export function PanelMeta(props: { children: string | (() => string); numeric?: boolean }) {
  return <Text class={`text-2xs text-muted-foreground ${props.numeric ? "font-mono tabular-nums" : ""}`}>
    {props.children}
  </Text>;
}

/**
 * A key or chord as a keycap: monospaced, tabular, the bottom edge a hair
 * heavier so the cap reads as raised (an optical cue, not a shadow).
 */
export function PanelKey(props: { children: string }) {
  return <Text class="rounded-sm border border-b-2 border-border bg-muted px-1.5 font-mono text-2xs tabular-nums text-foreground">
    {props.children}
  </Text>;
}

/** A short status or tag that fits beside a title. */
export function PanelBadge(props: { label: string; tone?: "positive" | "error" }) {
  const colors = () => props.tone === "error" ? "text-destructive" : props.tone === "positive" ? "text-primary" : "text-muted-foreground";
  return <Text class={`self-start rounded-sm bg-muted px-1.5 py-px text-2xs font-medium ${colors()}`}>{props.label}</Text>;
}

export function PanelConnectionMark(props: { connected: boolean; label: string }) {
  return <View accessibilityLabel={props.label} tooltip={props.label}
    class={`absolute bottom-0 left-6 size-2.5 rounded-full border border-background ${props.connected ? "bg-emerald-600" : "bg-muted-foreground"}`} />;
}

/** Decorative verification mark that accompanies a visible status label. */
export function PanelVerifiedMark() {
  return <View class="absolute -right-0.5 -top-0.5 size-2.5 rounded-full border-2 border-card bg-emerald-600" accessibilityElementsHidden />;
}

/** What a list shows while it has nothing: one sentence, and the action that fills it. */
export function PanelEmpty(props: { text: string; action?: JSX.Element }) {
  return <View class="items-center justify-center gap-2 px-4 py-8">
    <Text class="text-center text-sm text-muted-foreground">{props.text}</Text>
    {props.action}
  </View>;
}

// Open disclosures for this run of the Panel: leaving a page and coming
// back finds the advanced section as it was left.
const openDisclosures = new Set<string>();

/** Advanced settings, collapsed until asked for (progressive disclosure). */
export function PanelDisclosure(props: { title: string; persistKey: string; children: JSX.Element }) {
  const open = signal(openDisclosures.has(props.persistKey));
  const toggle = () => {
    const next = !open();
    if (next) openDisclosures.add(props.persistKey);
    else openDisclosures.delete(props.persistKey);
    open.set(next);
  };
  return <View class="gap-2">
    <Button accessibilityLabel={props.title} expanded={open()} accessibilityState={{ expanded: open() }} onPress={toggle}
      class="min-h-7 flex-row items-center gap-1.5 self-start rounded-(--radius) px-1 hover:bg-muted focus-visible:bg-muted">
      <View accessibilityElementsHidden class={`transition ${springTransition("snap")} ${open() ? "rotate-90" : ""}`}>
        <Text class="text-xs text-muted-foreground">›</Text>
      </View>
      <Text class="text-sm font-medium text-muted-foreground">{props.title}</Text>
    </Button>
    <If when={open()}>{props.children}</If>
  </View>;
}
