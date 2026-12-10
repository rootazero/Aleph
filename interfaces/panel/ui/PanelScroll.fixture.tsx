import { mount, Text, View } from "nsh";
import { PanelScroll } from "./Layout";
import { PaneFrame } from "./Surface";

function PanelScrollFixture() {
  return <View class="flex-1 flex-row">
    <PaneFrame role="main" column testID="top-column">
      <PanelScroll restoreKey="test:top-column" class="flex-1" testID="top-scroll">
        <View testID="top-content" class="h-96"><Text>Top content</Text></View>
      </PanelScroll>
    </PaneFrame>
    <PaneFrame role="page" testID="lower-column">
      <PanelScroll belowHeader restoreKey="test:lower-column" class="flex-1" testID="lower-scroll">
        <View testID="lower-content" class="h-96"><Text>Lower content</Text></View>
      </PanelScroll>
    </PaneFrame>
  </View>;
}

mount(PanelScrollFixture);
