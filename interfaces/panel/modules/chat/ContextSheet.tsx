import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelOverlaySurface } from "../../shell/panelLook";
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
  chinese: () => boolean;
  close: () => void;
}) {
  const label = (zh: string, en: string) => props.chinese() ? zh : en;
  const unknown = () => label("未知", "Unknown");
  const zoneLabel = (zone: string) => {
    if (zone === "stable") return label("稳定", "stable");
    if (zone === "dynamic") return label("动态", "dynamic");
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
    <PanelOverlaySurface inset class="gap-2 p-3">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="font-semibold">{label("上下文", "Context")}</Text>
        <View class="flex-row gap-2">
          <PanelAction onPress={() => void load(props.session())} disabled={state().kind === "loading"}>
            <Text>{label("刷新上下文", "Refresh Context")}</Text>
          </PanelAction>
          <PanelAction onPress={props.close}><Text>{label("关闭上下文", "Close Context")}</Text></PanelAction>
        </View>
      </View>
      <If when={props.turnTokens() !== null}>
        <Text>{label(`最近完成的回合累计 · ${props.turnTokens()} 个 token`,
          `Last completed turn · ${props.turnTokens()} tokens`)}</Text>
      </If>
      <If when={state().kind === "loading"}><Text>{label("正在加载上下文…", "Loading Context…")}</Text></If>
      <If when={state().kind === "unmeasured"}>
        <Text class="text-muted-foreground">{label("尚未测量任何请求。", "No request measured yet.")}</Text>
      </If>
      <If when={state().kind === "unavailable"}>
        <Text class="text-muted-foreground">{label("无法获取上下文。", "Context is unavailable.")}</Text>
      </If>
      <If when={counts()}>
        {(view) => (
          <Scroll class="max-h-56">
            <View class="gap-1">
              <Text class="text-muted-foreground">
                {label(`最近一次测量的请求 · 第 ${view().turn} 轮`, `Last measured request · turn ${view().turn}`)}
              </Text>
              <Text>
                {label("系统提示词", "System Prompt")} · {view().system_prompt_bytes === null ? unknown() :
                  label(`发送了 ${view().system_prompt_bytes} 字节`, `${view().system_prompt_bytes} bytes sent`)}
              </Text>
              <Text>{label(`技能 · 裁剪前 ${view().skill_pre_trim_bytes} 字节（属于系统提示词）`,
                `Skill · ${view().skill_pre_trim_bytes} bytes before trimming (part of System Prompt)`)}</Text>
              <Text>{label(`工具定义 · ${view().tool_schema_bytes} 字节`, `Tool schemas · ${view().tool_schema_bytes} bytes`)}</Text>
              <Text>
                {label("工具结果", "Tool results")} · {view().tool_result_tokens === null ? unknown() :
                  label(`约 ${view().tool_result_tokens} 个 token`, `${view().tool_result_tokens} estimated tokens`)}
              </Text>
              <Text>
                {label("提供商输入", "Provider input")} · {view().provider_total === null ? unknown() :
                  label(`${view().provider_total} 个 token`, `${view().provider_total} tokens`)}
              </Text>
              <If when={view().tools.length > 0}>
                <Text class="mt-2 text-muted-foreground">{label("工具定义测量", "Tool schema measurements")}</Text>
                <Each of={view().tools} key={(tool) => tool.name}>
                  {(tool) => <Text>{tool().name} · {label(`定义 ${tool().schema_bytes} 字节 · 描述 ${tool().description_bytes} 字节`,
                    `${tool().schema_bytes} schema bytes · ${tool().description_bytes} description bytes`)}</Text>}
                </Each>
              </If>
              <If when={view().layers.length > 0}>
                <Text class="mt-2 text-muted-foreground">{label("裁剪前的系统提示词分层", "System Prompt layers before trimming")}</Text>
                <Each of={view().layers} key={(layer) => `${layer.zone}/${layer.name}`}>
                  {(layer) => <Text>{layer().name} · {label(`${layer().bytes} 字节`, `${layer().bytes} bytes`)} ({zoneLabel(layer().zone)})</Text>}
                </Each>
              </If>
            </View>
          </Scroll>
        )}
      </If>
    </PanelOverlaySurface>
  );
}
