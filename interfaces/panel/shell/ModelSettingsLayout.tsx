import { type MessageRef, type Translator } from "../i18n";
import { computed, Scroll, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { type InputProps } from "nsh/base";
import { ListFilter } from "./ListFilter";
import { NavigationRow, PaneFrame, PanelAction, PanelHeading, PanelInput, PanelVerifiedMark, touchLayout } from "../ui";
import { claimBandTitle } from "../ui/titleBandModel";

export type ModelSettingsPresentation = {
  t: Translator;
  wide: () => boolean;
};

type Localized = MessageRef;

const headings = {
  providers: [({ key: "providers.panel.model_settings_layout_ai_providers", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_ai_model_providers", args: undefined } as const)],
  generation: [({ key: "providers.panel.model_settings_layout_generation_providers", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_generation_model_providers", args: undefined } as const)],
  reranking: [({ key: "providers.panel.model_settings_layout_reranking_providers", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_reranking_providers", args: undefined } as const)],
  embedding: [({ key: "providers.panel.model_settings_layout_embedding_providers", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_embedding_model_providers", args: undefined } as const)],
  search: [({ key: "providers.panel.model_settings_layout_search", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_web_search_and_url_fetch_providers", args: undefined } as const)],
  acp: [({ key: "providers.panel.model_settings_layout_acp_harnesses", args: undefined } as const), ({ key: "providers.panel.model_settings_layout_configure_external_agent_clis", args: undefined } as const)],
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
  const localized = props.t;
  const backLabel = () => props.backLabel?.() ?? localized(({ key: "providers.panel.model_settings_layout_back_to_list", args: undefined } as const));
  let listOffset = 0;
  const [title, description] = headings[props.page];
  claimBandTitle(() => localized(title));
  const paneStyle = (weight: number) => ({ flexBasis: props.wide() ? 0 : undefined, flexGrow: props.wide() ? weight : 1 });
  const back = () => <If when={!props.wide()}>
    <PanelAction class="self-start" label={backLabel()} disabled={props.backDisabled?.()} onPress={props.onBack} />
  </If>;
  return <View class={props.wide() ? "min-h-0 flex-1 flex-row" : "min-h-0 flex-1"}>
    <If when={props.wide() || !props.detailOpen()}>
      {() => <PaneFrame role="navigation" class={props.wide() ? "min-w-0" : "min-w-0 border-r-0"} style={paneStyle(5)}>
        <View class="gap-1 border-b border-sidebar-border px-6 pb-4 pt-6">
          <If when={touchLayout()}><PanelHeading level={1}>{localized(title)}</PanelHeading></If>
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
  return <NavigationRow label={[props.title, props.defaultBadge, props.verifiedBadge, props.badge].filter(Boolean).join(" · ")}
    selected={props.selected ?? false} disabled={props.disabled} onPress={props.onPress}>
    <View class="min-w-0 flex-1 flex-row items-center gap-3">
      <View class="relative size-8 shrink-0 items-center justify-center rounded-(--radius) bg-secondary"
        style={{ backgroundColor: props.color || undefined }}>
        <Text class={props.color ? "text-sm font-semibold text-white" : "text-sm font-semibold text-secondary-foreground"}>
          {props.mark || props.title.slice(0, 1).toUpperCase()}
        </Text>
        <If when={props.verifiedBadge}>
          <PanelVerifiedMark />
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
  </NavigationRow>;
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
    <PanelInput accessibilityLabel={props.accessibilityLabel ?? props.title} value={props.value}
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
    <PanelAction class="self-start" label={props.title} disabled={props.disabled} expanded={props.expanded} onPress={props.toggle} />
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
  return <PanelAction tone="quiet" accessibilityLabel={props.label} disabled={props.disabled} onPress={props.onPress}
    class="w-full border-dashed border-border px-4 py-3">
    <View class="flex-row items-center gap-2">
      <Text class="text-muted-foreground">+</Text>
      <Text class="text-sm text-muted-foreground">{props.label}</Text>
    </View>
  </PanelAction>;
}

export function ProviderDetailEmpty(props: { title: string; description?: string }) {
  return <View class="min-h-64 items-center justify-center gap-1 px-6 py-12">
    <Text class="text-lg text-muted-foreground">{props.title}</Text>
    <If when={props.description}><Text class="text-sm text-muted-foreground">{props.description}</Text></If>
  </View>;
}
