import { Scroll, signal, Text, View, type JSX } from "nsh";
import type { Translator } from "../../i18n";
import type { ViewId } from "../../shell/view";
import { PanelAction, PanelInput, PanelStatus } from "../../ui";
import type { ResourceKey } from "./Workbench";

export type WorkspaceTab = ViewId | "context";
export type PickerItem = { id: WorkspaceTab; label: string; key?: ResourceKey; instance?: string };

export function pickerItems(items: readonly PickerItem[], query: string): PickerItem[] {
  const term = query.trim().toLowerCase();
  return items.filter(item => item.label.toLowerCase().includes(term))
    .sort((a, b) => Number(!!b.key) - Number(!!a.key));
}

function displayLabel(item: PickerItem) {
  const id = item.key?.id;
  if (!id || id.length <= 24 || !item.label.startsWith(id)) return item.label;
  const chars = Array.from(id);
  return `${chars.slice(0, 8).join("")}…${chars.slice(-10).join("")}${item.label.slice(id.length)}`;
}

export function WorkspacePicker(props: {
  items: readonly PickerItem[];
  choose(item: PickerItem): void;
  cancel(): void;
  t: Translator;
}): JSX.Element {
  const query = signal("");
  const matches = () => pickerItems(props.items, query());
  const search = () => props.t("workbench.panel.search_workspace");
  return <View class="flex-1 min-h-0 gap-2 p-2" accessibilityLabel={props.t("workbench.panel.workspace_views")}>
    <PanelInput accessibilityLabel={search()} placeholder={search()} value={query()} onChange={({ value }) => query.set(value)} />
    <Scroll class="flex-1 min-h-0" scrollbar>
      <Each of={matches()} key={item => JSON.stringify([item.id, item.key])}>{item =>
        <PanelAction tone="quiet" class="items-start" accessibilityLabel={item().label} onPress={() => props.choose(item())}>
          <Text class="truncate text-foreground">{displayLabel(item())}</Text>
        </PanelAction>}
      </Each>
      <If when={!matches().length}><PanelStatus message={props.items.length ? props.t("workbench.panel.no_matches") : props.t("workbench.panel.no_views")} /></If>
    </Scroll>
    <PanelAction label={props.t("common.cancel")} onPress={props.cancel} />
  </View>;
}
