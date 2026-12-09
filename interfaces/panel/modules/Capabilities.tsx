// Every Panel tab the current snapshot declares, with its status and which
// renderer draws it.
import { Scroll, Text, View } from "nsh";
import { localizedTabLabel, type PanelTab } from "../shell/view";
import { PANEL_PAGE_BODY, PanelSection } from "../ui";

const CHINESE_STATUS: Record<PanelTab["status"], string> = {
  enabled: "已启用",
  disabled: "已停用",
  incompatible: "不兼容",
  failed: "失败",
};

export function Capabilities(props: { tabs: PanelTab[]; chinese: () => boolean }) {
  return (
    <Scroll class="flex-1" scrollbar>
      <View class={PANEL_PAGE_BODY}>
        <Each of={props.tabs} key={(tab) => tab.key}>
          {(tab) => (
            <PanelSection>
              <View class="flex-row flex-wrap justify-between gap-3">
                <Text class="min-w-0 flex-1 text-card-foreground">{localizedTabLabel(tab().key, tab().label, props.chinese())}</Text>
                <Text class="text-muted-foreground">
                  {props.chinese() ? CHINESE_STATUS[tab().status] : tab().status}
                  {tab().renderer === "dom" ? " · Gateway Web" : ""}
                </Text>
              </View>
            </PanelSection>
          )}
        </Each>
      </View>
    </Scroll>
  );
}
