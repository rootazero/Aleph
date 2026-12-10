import { mount, signal, Text, View } from "nsh";
import { PanelAction } from "./Button";
import { PanelTitleBand } from "./TitleBand";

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
    <PanelTitleBand
      left={<PanelAction icon accessibilityLabel="Left button" onPress={() => leftPresses.set(leftPresses() + 1)} />}
      right={<PanelAction class="w-16" accessibilityLabel="Right button" onPress={() => rightPresses.set(rightPresses() + 1)} />}
    />
  </View>;
}

mount(TitleBandFixture);
