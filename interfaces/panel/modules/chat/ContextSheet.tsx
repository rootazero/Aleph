import type { Translator } from "../../i18n";
import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { PanelFloat } from "../../ui";
import { PanelAction } from "../../ui";
import { RpcError, type PanelSdk } from "../../shell/sdk";

type Counts = {
  session_key: string;
  turn: number;
  system_prompt_bytes: number | null;
  skill_pre_trim_bytes: number;
  tool_schema_bytes: number;
  tools: { name: string; schema_bytes: number; description_bytes: number }[];
  tool_result_tokens: number | null;
  provider_total: number | null;
  layers: { name: string; zone: string; bytes: number }[];
};

type State = { kind: "loading" | "unmeasured" | "unavailable" } | { kind: "ready"; counts: Counts };

export function ContextSheet(props: {
  session: () => string | null;
  turnTokens: () => number | null;
  sdk: PanelSdk;
  project: (data: unknown) => unknown;
  t: Translator;
  close?: () => void;
}) {
  const unknown = () => props.t("chat.panel.context_sheet_unknown");
  const zoneLabel = (zone: string) => {
    if (zone === "stable") return props.t("chat.panel.context_sheet_stable");
    if (zone === "dynamic") return props.t("chat.panel.context_sheet_dynamic");
    return zone;
  };
  const state = signal<State>({ kind: "loading" });
  let generation = 0;
  cleanup(() => { generation += 1; });
  const load = async (key: string | null) => {
    const request = ++generation;
    if (!key) {
      state.set({ kind: "unavailable" });
      return;
    }
    const current = () => generation === request && props.session() === key;
    state.set({ kind: "loading" });
    try {
      const result = await props.sdk.invoke("context.breakdown", { session_key: key });
      if (!current()) return;
      const counts = props.project(result) as Counts | null;
      if (!counts || counts.session_key !== key) throw new Error("Unexpected context response");
      state.set({ kind: "ready", counts });
    } catch (err) {
      if (!current()) return;
      const unmeasured = err instanceof RpcError && err.message === "no measured prompt for this session yet";
      state.set({ kind: unmeasured ? "unmeasured" : "unavailable" });
    }
  };
  effect(() => void load(props.session()));

  const counts = () => {
    const current = state();
    return current.kind === "ready" ? current.counts : null;
  };
  return (
    <PanelFloat inset class="gap-2 p-3">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <If when={props.close}><Text class="font-semibold">{props.t("chat.panel.context")}</Text></If>
        <View class="flex-row gap-2">
          <PanelAction onPress={() => void load(props.session())} disabled={state().kind === "loading"}>
            <Text>{props.t("chat.panel.context_sheet_refresh_context")}</Text>
          </PanelAction>
          <If when={props.close}><PanelAction onPress={() => props.close?.()}><Text>{props.t("chat.panel.context_sheet_close_context")}</Text></PanelAction></If>
        </View>
      </View>
      <If when={props.turnTokens() !== null}>
        <Text>{props.t("chat.panel.context_sheet_last_completed_turn_turn_tokens_tokens", { turn_tokens: props.turnTokens()! })}</Text>
      </If>
      <If when={state().kind === "loading"}><Text>{props.t("chat.panel.context_sheet_loading_context")}</Text></If>
      <If when={state().kind === "unmeasured"}>
        <Text class="text-muted-foreground">{props.t("chat.panel.context_sheet_no_request_measured_yet")}</Text>
      </If>
      <If when={state().kind === "unavailable"}>
        <Text class="text-muted-foreground">{props.t("chat.panel.context_sheet_context_is_unavailable")}</Text>
      </If>
      <If when={counts()}>
        {(view) => (
          <Scroll class="max-h-56">
            <View class="gap-1">
              <Text class="text-muted-foreground">
                {props.t("chat.panel.context_sheet_last_measured_request_turn_turn", { turn: String(view().turn) })}
              </Text>
              <Text>
                {props.t("chat.panel.context_sheet_system_prompt")} · {view().system_prompt_bytes === null ? unknown() :
                  props.t("chat.panel.context_sheet_system_prompt_bytes_bytes_sent", { system_prompt_bytes: String(view().system_prompt_bytes) })}
              </Text>
              <Text>{props.t("chat.panel.context_sheet_skill_skill_pre_trim_bytes_bytes", { skill_pre_trim_bytes: String(view().skill_pre_trim_bytes) })}</Text>
              <Text>{props.t("chat.panel.context_sheet_tool_schemas_tool_schema_bytes_bytes", { tool_schema_bytes: String(view().tool_schema_bytes) })}</Text>
              <Text>
                {props.t("chat.panel.context_sheet_tool_results")} · {view().tool_result_tokens === null ? unknown() :
                  props.t("chat.panel.context_sheet_tool_result_tokens_estimated_tokens", { tool_result_tokens: String(view().tool_result_tokens) })}
              </Text>
              <Text>
                {props.t("chat.panel.context_sheet_provider_input")} · {view().provider_total === null ? unknown() :
                  props.t("chat.panel.context_sheet_provider_total_tokens", { provider_total: view().provider_total! })}
              </Text>
              <If when={view().tools.length > 0}>
                <Text class="mt-2 text-muted-foreground">{props.t("chat.panel.context_sheet_tool_schema_measurements")}</Text>
                <Each of={view().tools} key={(tool) => tool.name}>
                  {(tool) => <Text>{tool().name} · {props.t("chat.panel.context_sheet_schema_bytes_schema_bytes_description_bytes", { schema_bytes: String(tool().schema_bytes), description_bytes: String(tool().description_bytes) })}</Text>}
                </Each>
              </If>
              <If when={view().layers.length > 0}>
                <Text class="mt-2 text-muted-foreground">{props.t("chat.panel.context_sheet_system_prompt_layers_before_trimming")}</Text>
                <Each of={view().layers} key={(layer) => `${layer.zone}/${layer.name}`}>
                  {(layer) => <Text>{layer().name} · {props.t("chat.panel.context_sheet_bytes_bytes", { bytes: String(layer().bytes) })} ({zoneLabel(layer().zone)})</Text>}
                </Each>
              </If>
            </View>
          </Scroll>
        )}
      </If>
    </PanelFloat>
  );
}
