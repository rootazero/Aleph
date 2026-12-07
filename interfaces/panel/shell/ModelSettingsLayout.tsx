import { Scroll, Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CONTENT, PANEL_CONTROL, PANEL_FIELD, PANEL_HEADING, PANEL_NAVIGATION } from "./panelLook";

export const modelSettingsInput = `${PANEL_FIELD} disabled:opacity-40`;
export const modelSettingsButton = PANEL_CONTROL;
export const modelSettingsSave = "rounded-(--radius) bg-primary px-3 py-1.5 disabled:opacity-50";
export const modelSettingsCheck = "flex-row items-center gap-2 py-1 disabled:opacity-50";
export const modelSettingsIndicator = "size-4 shrink-0 rounded border border-border bg-background checked:border-primary checked:bg-primary";

export type ModelSettingsPresentation = {
  chinese: () => boolean;
  wide: () => boolean;
};

type Localized = readonly [english: string, chinese: string];

const headings = {
  providers: [["AI Providers", "AI 提供商"], ["Configure AI model providers", "配置 AI 模型提供商"]],
  generation: [["Generation Providers", "生成提供商"], ["Configure generation model providers", "配置生成模型提供商"]],
  reranking: [["Reranking Providers", "重排序提供商"], ["Configure reranking providers", "配置重排序提供商"]],
  embedding: [["Embedding Providers", "嵌入提供商"], ["Configure embedding model providers", "配置嵌入模型提供商"]],
  search: [["Search", "搜索"], ["Configure web search and URL fetch providers", "配置网页搜索和 URL 抓取服务"]],
  acp: [["ACP Harnesses", "ACP 适配器"], ["Configure external agent CLIs", "配置外部 Agent CLI"]],
} as const satisfies Record<string, readonly [Localized, Localized]>;

export function ModelSettingsLayout(props: ModelSettingsPresentation & {
  page: keyof typeof headings;
  detailOpen: () => boolean;
  onBack: () => void;
  backLabel?: () => string;
  backDisabled?: () => boolean;
  list: () => JSX.Element;
  detailHeader?: () => JSX.Element;
  detail: () => JSX.Element;
}) {
  const localized = (label: Localized) => label[props.chinese() ? 1 : 0];
  const backLabel = () => props.backLabel?.() ?? localized(["Back to list", "返回列表"]);
  let listOffset = 0;
  const [title, description] = headings[props.page];
  const paneStyle = (weight: number) => ({ flexBasis: props.wide() ? 0 : undefined, flexGrow: props.wide() ? weight : 1 });
  const back = () => <If when={!props.wide()}>
    <Button class={`${modelSettingsButton} self-start`} accessibilityLabel={backLabel()} disabled={props.backDisabled?.()} onPress={props.onBack}>
      <Text>{backLabel()}</Text>
    </Button>
  </If>;
  const body = () => <View class="gap-4 p-6">{!props.detailHeader && back()}{props.detail()}</View>;
  return <View class={props.wide() ? "min-h-0 flex-1 flex-row" : "min-h-0 flex-1"}>
    <If when={props.wide() || !props.detailOpen()}>
      {() => <View class={`min-h-0 min-w-0 ${props.wide() ? PANEL_NAVIGATION : "bg-sidebar"}`} style={paneStyle(5)}>
        <View class="gap-1 border-b border-sidebar-border px-6 pb-4 pt-6">
          <Text class={PANEL_HEADING}>{localized(title)}</Text>
          <Text class="text-sm text-muted-foreground">{localized(description)}</Text>
        </View>
        <Scroll class="min-h-0 flex-1" scrollbar contentOffset={props.page === "search" ? { y: listOffset } : undefined}
          onScroll={props.page === "search" ? ({ offset }) => { listOffset = offset.y; } : undefined}>
          <View class="gap-4 p-6">{props.list()}</View>
        </Scroll>
      </View>}
    </If>
    <If when={props.wide() || props.detailOpen()}>
      {() => props.detailHeader ? <View class={`min-h-0 min-w-0 ${PANEL_CONTENT}`} style={paneStyle(7)}>
        <If when={!props.wide()}><View class="px-6 pt-4">{back()}</View></If>
        {props.detailHeader()}
        <Scroll class="min-h-0 flex-1" scrollbar>{body()}</Scroll>
      </View> : <Scroll class={`min-h-0 ${PANEL_CONTENT}`} style={paneStyle(7)} scrollbar>{body()}</Scroll>}
    </If>
  </View>;
}

export function ProviderDirectoryRow(props: {
  title: string;
  subtitle?: string;
  color?: string;
  mark?: string;
  badge?: string;
  verifiedBadge?: string;
  selected?: boolean;
  disabled?: boolean;
  onPress: () => void;
}) {
  const badges = () => [props.badge, props.verifiedBadge].filter(Boolean);
  return <Button accessibilityLabel={[props.title, ...badges()].join(" · ")}
    accessibilityState={{ selected: props.selected ?? false }} disabled={props.disabled} onPress={props.onPress}
    class={`w-full justify-start rounded-(--radius) border p-3 ${props.selected ? "border-primary bg-sidebar-accent" : "border-border bg-card"}`}>
    <View class="min-w-0 flex-1 flex-row items-center gap-3">
      <View class="size-8 shrink-0 items-center justify-center rounded-(--radius) bg-secondary"
        style={{ backgroundColor: props.color || undefined }}>
        <Text class={props.color ? "text-sm font-semibold text-white" : "text-sm font-semibold text-secondary-foreground"}>
          {props.mark || props.title.slice(0, 1).toUpperCase()}
        </Text>
      </View>
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-sm font-medium text-foreground">{props.title}</Text>
        <If when={props.subtitle}><Text class="text-xs text-muted-foreground">{props.subtitle}</Text></If>
      </View>
      <If when={badges().length > 0}><View class="shrink-0 items-end gap-1">
        <ProviderBadge label={props.badge} />
        <ProviderBadge label={props.verifiedBadge} verified />
      </View></If>
    </View>
  </Button>;
}

export function ProviderBadge(props: { label?: string; verified?: boolean }) {
  return <If when={props.label}>
    <Text class={`rounded-full px-2 py-1 text-xs ${props.verified ? "bg-primary/10 text-primary" : "bg-secondary text-secondary-foreground"}`}>
      {props.label}
    </Text>
  </If>;
}

export function ProviderSectionTitle(props: { children: JSX.Element }) {
  return <Text class="text-sm font-medium uppercase tracking-wider text-muted-foreground">{props.children}</Text>;
}

export function AddProviderRow(props: { label: string; disabled?: boolean; onPress: () => void }) {
  return <Button accessibilityLabel={props.label} disabled={props.disabled} onPress={props.onPress}
    class="w-full justify-center rounded-(--radius) border-2 border-dashed border-border px-4 py-3">
    <View class="flex-row items-center gap-2">
      <Text class="text-muted-foreground">+</Text>
      <Text class="text-sm text-muted-foreground">{props.label}</Text>
    </View>
  </Button>;
}

export function ProviderDetailEmpty(props: { title: string; description?: string }) {
  return <View class="min-h-64 items-center justify-center gap-1 px-6 py-12">
    <Text class="text-lg text-muted-foreground">{props.title}</Text>
    <If when={props.description}><Text class="text-sm text-muted-foreground">{props.description}</Text></If>
  </View>;
}
