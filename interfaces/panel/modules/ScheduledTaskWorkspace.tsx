import { horizontalSizeClass, Scroll, Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";
import { PANEL_CONTROL, PANEL_DIVIDER } from "../shell/panelLook";

export function ScheduledTaskWorkspace(props: {
  detailOpen: boolean;
  onBack: () => void;
  list: JSX.Element;
  detail: JSX.Element;
  feedback?: JSX.Element;
  editing?: boolean;
  chinese?: boolean;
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
            <Button class={PANEL_CONTROL} onPress={props.onBack}>
              <Text>{props.chinese ? "返回任务列表" : "Back to task list"}</Text>
            </Button>
          </View>
        </If>
        {props.detail}
      </View>
    </View>
  </View>;
}
