import { type Translator } from "../i18n";
import { horizontalSizeClass, Scroll, View, type JSX } from "nsh";
import { PANEL_DIVIDER, PanelAction } from "../ui";

export function ScheduledTaskWorkspace(props: {
  detailOpen: boolean;
  onBack: () => void;
  list: JSX.Element;
  detail: JSX.Element;
  feedback?: JSX.Element;
  editing?: boolean;
  t: Translator;
}) {
  const compact = () => horizontalSizeClass() === "compact";
  return <View class="min-h-0 flex-1">
    {props.feedback}
    <View class="min-h-0 flex-1 flex-row">
      <View testID="scheduled-task-list" class={compact()
        ? (props.detailOpen ? "hidden" : "min-h-0 flex-1")
        : `min-h-0 w-64 shrink-0 border-r ${PANEL_DIVIDER}`}>
        <Scroll class="min-h-0 flex-1" scrollbar>{props.list}</Scroll>
      </View>
      <View testID="scheduled-task-detail" class={compact() && !props.detailOpen ? "hidden" : "min-h-0 min-w-0 flex-1"}>
        <If when={compact() && props.detailOpen && !props.editing}>
          <View class={`shrink-0 border-b ${PANEL_DIVIDER} px-3 py-1`}>
            <PanelAction tone="quiet" class="self-start" onPress={props.onBack}
              label={props.t("tasks.panel.back_to_task_list")} />
          </View>
        </If>
        {props.detail}
      </View>
    </View>
  </View>;
}
