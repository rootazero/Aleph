import { ResultLinks } from "./MessageBody";
import type { ResultActions } from "./workspaceReferences";
import type { Translator } from "../../i18n";
import { cleanup, effect, Text, token, untracked, View, type ViewRef } from "nsh";
import { PanelAction, PanelMeta, PanelStatus } from "../../ui";
import type { ToolRow } from "../Chat";
import { Diff, type DiffSource } from "./Diff";
import type { outputReader } from "./output";

const status: Record<ToolRow["status"], (t: Translator) => string> = {
  pending: (t: Translator) => t("transcript.panel.status_unknown"),
  running: (t: Translator) => t("transcript.panel.running"),
  ok: (t: Translator) => t("transcript.panel.done"),
  error: (t: Translator) => t("transcript.panel.failed"),
};

const statusRole = {
  pending: "tr-tool-pending", running: "tr-tool-running", ok: "tr-tool-ok", error: "tr-tool-err",
} as const satisfies Record<ToolRow["status"], string>;

type Reader = ReturnType<typeof outputReader>;

export function ToolCard(props: { t: Translator;
  results: ResultActions;
  row: () => ToolRow;
  reader: () => Reader | undefined;
  diff: DiffSource;
  focusedReader: () => boolean;
  onToggle: () => void;
  onFullscreen: () => void;
  bindFullscreen: (ref?: ViewRef) => void;
}) {
  const row = props.row;
  const open = () => props.reader() !== undefined;
  const title = () => row().display_name + (row().args_text ? ` · ${row().args_text}` : "");
  const settled = () => row().status === "ok" || row().status === "error";
  const output = () => props.reader()?.state();
  const load = () => void props.reader()?.load(row());
  const expectsDiff = () => row().display_name === "Edit" || row().display_name === "Write";
  let toggleRef: ViewRef | undefined;
  const toggle = () => {
    const closingReader = props.focusedReader();
    props.onToggle();
    if (closingReader) requestAnimationFrame(() => toggleRef?.focus());
  };
  effect(() => {
    const reader = props.reader();
    if (!reader || !settled()) return;
    untracked(() => {
      const state = reader.state();
      if (state.total === null && !state.error) void reader.load(row());
    });
  });
  cleanup(() => props.bindFullscreen());

  return (
    <View class="gap-1 py-1">
      <PanelAction ref={(ref) => { toggleRef = ref; }} onPress={toggle}
        accessibilityLabel={open() ? props.t("transcript.panel.collapse_title", { title: String(title()) }) : props.t("transcript.panel.expand_title", { title: String(title()) })}
        class={`items-stretch px-3 py-2 ${props.focusedReader() ? "border-primary bg-muted" : ""}`}>
        <View class="flex-row flex-wrap items-center justify-between gap-1">
          <Text class="text-sm text-foreground">{title()}</Text>
          <View class="flex-row gap-2">
            <Text style={{ color: token(statusRole[row().status]) || token("muted-foreground") }}>{row().working ? props.t("transcript.panel.in_progress") : status[row().status](props.t)}</Text>
            <If when={row().duration_ms !== null}><PanelMeta numeric>{`${row().duration_ms} ms`}</PanelMeta></If>
          </View>
        </View>
      </PanelAction>
      <If when={settled()}>
        <ResultLinks t={props.t} results={props.results} run={row().run_id} call={row().tool_call_id} />
        <If when={props.results.available()}>
          <PanelAction tone="quiet" class="self-start" label={props.t("workbench.panel.view_evidence")} onPress={() => props.results.evidence(row())} />
        </If>
      </If>
      <If when={open()}>
        <View class="gap-2 border-l border-border pl-3 py-2">
          <PanelAction ref={(ref) => props.bindFullscreen(ref)} onPress={props.onFullscreen}
            tone="quiet" class="self-start" label={props.focusedReader() ? props.t("transcript.panel.exit_full_screen") : props.t("transcript.panel.open_full_screen")} />
          <If when={row().has_diff}><Diff t={props.t} source={props.diff} callKey={() => row().key} /></If>
          <If when={row().presentation_omitted}><Text class="text-muted-foreground">{props.t("transcript.panel.recorded_changes_were_omitted")}</Text></If>
          <If when={settled() && expectsDiff() && !row().has_diff && !row().presentation_omitted}>
            <Text class="text-muted-foreground">{props.t("transcript.panel.no_recorded_diff")}</Text>
          </If>
          <If when={!settled()}><Text class="text-muted-foreground">{props.t("transcript.panel.output_is_not_available_until_the_call_finishes")}</Text></If>
          <If when={output()?.text}>
            <View selectable class="rounded bg-muted p-2"><Text class="font-mono text-sm">{output()?.text}</Text></View>
          </If>
          <If when={output()?.total === 0 && !output()?.expired}><Text class="text-muted-foreground">{props.t("transcript.panel.no_output")}</Text></If>
          <If when={output()?.expired}><Text class="text-muted-foreground">{props.t("transcript.panel.tool_output_expired")}</Text></If>
          <If when={output()?.limited}><Text class="text-muted-foreground">{props.t("transcript.panel.output_preview_limited_to_256_kib")}</Text></If>
          <If when={output()?.loading}><Text class="text-muted-foreground">{props.t("transcript.panel.loading_tool_output")}</Text></If>
          <If when={output()?.error}>
            <PanelStatus error message={output()?.error ?? ""} />
            <PanelAction onPress={load} tone="quiet" class="self-start" label={props.t("transcript.panel.retry_output")} />
          </If>
          <If when={!output()?.error && !output()?.loading && !output()?.limited && (output()?.next ?? 0) < (output()?.total ?? 0)}>
            <PanelAction onPress={load} tone="quiet" class="self-start" label={props.t("transcript.panel.load_more_output")} />
          </If>
        </View>
      </If>
    </View>
  );
}
