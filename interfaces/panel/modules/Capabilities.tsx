import { type Translator } from "../i18n";
// Every Panel tab the current snapshot declares, with its status and which
// renderer draws it.
import { Scroll, Text, View } from "nsh";
import { localizedTabLabel, type PanelTab } from "../shell/view";
import { PANEL_PAGE_BODY, PanelSection } from "../ui";

const statusLabels: Record<PanelTab["status"], (t: Translator) => string> = {
  enabled: t => t("shell.panel.enabled"),
  disabled: t => t("shell.panel.disabled"),
  incompatible: t => t("shell.panel.incompatible"),
  failed: t => t("shell.panel.failed"),
};

export function Capabilities(props: { tabs: PanelTab[]; t: Translator }) {
  return (
    <Scroll class="flex-1" scrollbar>
      <View class={PANEL_PAGE_BODY}>
        <Each of={props.tabs} key={(tab) => tab.key}>
          {(tab) => (
            <PanelSection>
              <View class="flex-row flex-wrap justify-between gap-3">
                <Text class="min-w-0 flex-1 text-card-foreground">{localizedTabLabel(tab().key, tab().label, props.t)}</Text>
                <Text class="text-muted-foreground">
                  {statusLabels[tab().status](props.t)}
                  {tab().renderer === "dom" ? " · " + props.t("shell.panel.gateway_web") : ""}
                </Text>
              </View>
            </PanelSection>
          )}
        </Each>
      </View>
    </Scroll>
  );
}
