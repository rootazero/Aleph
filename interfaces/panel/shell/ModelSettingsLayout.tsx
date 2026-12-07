import { computed, Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { Button, type InputProps } from "nsh/base";
import { ListFilter } from "./ListFilter";
import { PaneFrame } from "./PanelChrome";
import { PANEL_CONTROL, PANEL_FIELD, PANEL_HEADING } from "./panelLook";
import { SettingsButton, SettingsInput } from "./SettingsControls";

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
    <SettingsButton class="self-start" label={backLabel()} disabled={props.backDisabled?.()} onPress={props.onBack} />
  </If>;
  return <View class={props.wide() ? "min-h-0 flex-1 flex-row" : "min-h-0 flex-1"}>
    <If when={props.wide() || !props.detailOpen()}>
      {() => <PaneFrame role="navigation" class={props.wide() ? "min-w-0" : "min-w-0 border-r-0"} style={paneStyle(5)}>
        <View class="gap-1 border-b border-sidebar-border px-6 pb-4 pt-6">
          <Text class={PANEL_HEADING}>{localized(title)}</Text>
          <Text class="text-sm text-muted-foreground">{localized(description)}</Text>
        </View>
        <Scroll class="min-h-0 flex-1" scrollbar contentOffset={props.page === "search" ? { y: listOffset } : undefined}
          onScroll={props.page === "search" ? ({ offset }) => { listOffset = offset.y; } : undefined}>
          <View class="gap-4 p-6">{props.list()}</View>
        </Scroll>
      </PaneFrame>}
    </If>
    <If when={props.wide() || props.detailOpen()}>
      {() => <PaneFrame role="detail" detailEdge="none" style={paneStyle(7)}>
        <If when={props.detailHeader && !props.wide()}><View class="px-6 pt-4">{back()}</View></If>
        {props.detailHeader?.()}
        <Scroll class="min-h-0 flex-1" scrollbar>
          <View class="gap-4 p-6">{!props.detailHeader && back()}{props.detail()}</View>
        </Scroll>
      </PaneFrame>}
    </If>
  </View>;
}

export function ProviderDirectoryRow(props: {
  title: string;
  subtitle?: string;
  color?: string;
  mark?: string;
  badge?: string;
  defaultBadge?: string;
  verifiedBadge?: string;
  chevron?: boolean;
  selected?: boolean;
  disabled?: boolean;
  onPress: () => void;
}) {
  return <Button accessibilityLabel={[props.title, props.defaultBadge, props.verifiedBadge, props.badge].filter(Boolean).join(" · ")}
    accessibilityState={{ selected: props.selected ?? false }} disabled={props.disabled} onPress={props.onPress}
    class={`w-full justify-start rounded-(--radius) border p-3 focus-visible:border-ring ${props.selected ? "border-primary bg-sidebar-accent" : "border-border bg-card hover:bg-muted"}`}>
    <View class="min-w-0 flex-1 flex-row items-center gap-3">
      <View class="relative size-8 shrink-0 items-center justify-center rounded-(--radius) bg-secondary"
        style={{ backgroundColor: props.color || undefined }}>
        <Text class={props.color ? "text-sm font-semibold text-white" : "text-sm font-semibold text-secondary-foreground"}>
          {props.mark || props.title.slice(0, 1).toUpperCase()}
        </Text>
        <If when={props.verifiedBadge}>
          <View class="absolute -right-0.5 -top-0.5 size-2.5 rounded-full border-2 border-card bg-emerald-600" accessibilityElementsHidden />
        </If>
      </View>
      <View class="min-w-0 flex-1 gap-1">
        <View class="flex-row flex-wrap items-center gap-1.5">
          <Text class="min-w-0 truncate text-sm font-medium text-foreground">{props.title}</Text>
          <ProviderStatusBadge label={props.defaultBadge} tone="primary" />
          <ProviderStatusBadge label={props.verifiedBadge} tone="success" />
          <ProviderStatusBadge label={props.badge} tone="neutral" />
        </View>
        <If when={props.subtitle}><Text class="truncate text-xs text-muted-foreground">{props.subtitle}</Text></If>
      </View>
      <If when={props.chevron}><Text class="shrink-0 text-muted-foreground" accessibilityElementsHidden>›</Text></If>
    </View>
  </Button>;
}

const providerBadgeColors = {
  primary: "bg-primary/10 text-primary",
  success: "bg-emerald-500/15 text-foreground",
  neutral: "bg-secondary text-secondary-foreground",
};

export function ProviderStatusBadge(props: { label?: string; tone: keyof typeof providerBadgeColors }) {
  return <If when={props.label}>
    <Text class={`shrink-0 rounded-full px-2 py-0.5 text-xs ${providerBadgeColors[props.tone]}`}>{props.label}</Text>
  </If>;
}

export function ModelSettingsField(props: Pick<InputProps, "value" | "placeholder" | "disabled" | "masked" | "keyboardType" | "onChange" | "onSubmit"> & {
  title: string;
  accessibilityLabel?: string;
  hint?: string;
  headerAction?: () => JSX.Element;
  children?: JSX.Element;
}) {
  return <View class="min-w-0 gap-1">
    {props.headerAction ? <View class="flex-row flex-wrap items-center justify-between gap-1">
      <Text class="text-sm font-medium text-foreground">{props.title}</Text>
      {props.headerAction()}
    </View> : <Text class="text-sm font-medium text-foreground">{props.title}</Text>}
    <SettingsInput accessibilityLabel={props.accessibilityLabel ?? props.title} value={props.value}
      placeholder={props.placeholder} disabled={props.disabled} masked={props.masked} keyboardType={props.keyboardType}
      onChange={props.onChange} onSubmit={props.onSubmit} />
    <If when={props.hint}><Text class="text-xs text-muted-foreground">{props.hint}</Text></If>
    {props.children}
  </View>;
}

export function ProviderPresetPicker<Entry extends object>(props: {
  expanded: boolean;
  disabled?: boolean;
  title: string;
  filterLabel: string;
  emptyLabel: string;
  offer: (query: string) => readonly Entry[];
  identify: (entry: Entry) => string;
  select: (entry: Entry) => void;
  render: (entry: () => Entry, select: () => void, highlighted: () => boolean) => JSX.Element;
  toggle: () => void;
}) {
  return <View class="gap-2">
    <SettingsButton label={props.title} disabled={props.disabled} onPress={props.toggle} />
    <If when={props.expanded}>{() => {
      const query = signal("");
      const highlighted = signal(0);
      const rows = computed(() => props.offer(query()));
      const currentIndex = () => Math.min(highlighted(), Math.max(rows().length - 1, 0));
      const refs = new WeakMap<Entry, ViewRef>();
      const choose = (row: Entry) => { if (!props.disabled) props.select(row); };
      return <View class="gap-2">
        <ListFilter label={props.filterLabel} value={query}
          onChange={(value) => { query.set(value); highlighted.set(0); }}
          onEscape={() => { if (!props.disabled) props.toggle(); }}
          onMove={(offset) => {
            const index = Math.max(0, Math.min(currentIndex() + offset, rows().length - 1));
            highlighted.set(index);
            const row = rows()[index];
            if (row) refs.get(row)?.reveal({ vertical: "nearest", animated: false });
          }}
          onSubmit={() => { const row = rows()[currentIndex()]; if (row !== undefined) choose(row); }} />
        <If when={!rows().length}><Text class="text-sm text-muted-foreground">{props.emptyLabel}</Text></If>
        <Each of={rows()} key={props.identify}>{(row, index) => <View ref={(ref) => refs.set(row(), ref)}>
          {props.render(row, () => choose(row()), () => index() === currentIndex())}
        </View>}</Each>
      </View>;
    }}</If>
  </View>;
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
