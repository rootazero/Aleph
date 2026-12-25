import { mount, signal, Text, View } from "nsh";
import { PanelAction } from "./Button";
import { PanelPaneTitle, PanelTitleBand } from "./TitleBand";

function TitleBandFixture() {
  const leftPresses = signal(0);
  const rightPresses = signal(0);
  const contentPresses = signal(0);
  return <View class="flex-1">
    <PanelAction class="h-10 self-stretch" accessibilityLabel="Content button"
      onPress={() => contentPresses.set(contentPresses() + 1)} />
    <Text>{`Left presses: ${leftPresses()}`}</Text>
    <Text>{`Right presses: ${rightPresses()}`}</Text>
    <Text>{`Content presses: ${contentPresses()}`}</Text>
    <View class="w-72" testID="title-region">
      <PanelPaneTitle title="这是一个很长的工作区标题 A long workspace title that needs truncation" leftInset={24} rightInset={138} />
    </View>
    <PanelTitleBand glass rightVisible={rightPresses() === 0}
      left={<PanelAction icon accessibilityLabel="Left button" onPress={() => leftPresses.set(leftPresses() + 1)} />}
      right={<PanelAction class="w-16" accessibilityLabel="Right button" onPress={() => rightPresses.set(rightPresses() + 1)} />}
    />
  </View>;
}

mount(TitleBandFixture);
