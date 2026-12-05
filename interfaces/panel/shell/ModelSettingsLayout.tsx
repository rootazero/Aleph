import { Text, View, type JSX } from "nsh";
import { Button } from "nsh/base";

export type ModelSettingsPresentation = {
  chinese: () => boolean;
  wide: () => boolean;
};

export function ModelSettingsLayout(props: ModelSettingsPresentation & {
  detailOpen: () => boolean;
  onBack: () => void;
  backLabel?: () => string;
  backDisabled?: () => boolean;
  list: () => JSX.Element;
  detail: () => JSX.Element;
}) {
  const backLabel = () => props.backLabel?.() ?? (props.chinese() ? "返回列表" : "Back to list");
  return <View class={props.wide() ? "flex-row items-start gap-4" : "gap-4"}>
    <If when={props.wide() || !props.detailOpen()}>
      {() => <View class="min-w-0 gap-3" style={{
        flexBasis: props.wide() ? 0 : undefined,
        flexGrow: props.wide() ? 5 : 0,
      }}>{props.list()}</View>}
    </If>
    <If when={props.wide() || props.detailOpen()}>
      {() => <View class="min-w-0 gap-3" style={{
        flexBasis: props.wide() ? 0 : undefined,
        flexGrow: props.wide() ? 7 : 0,
      }}>
        <If when={!props.wide()}>
          <Button class="self-start" accessibilityLabel={backLabel()} disabled={props.backDisabled?.()} onPress={props.onBack}>
            <Text>{backLabel()}</Text>
          </Button>
        </If>
        {props.detail()}
      </View>}
    </If>
  </View>;
}
