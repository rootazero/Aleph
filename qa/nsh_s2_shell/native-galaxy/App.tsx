import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NebulaCanvas } from "../../../interfaces/panel/modules/NebulaCanvas";
import type { Scene } from "../../../interfaces/panel/modules/nebulaViewport";
import { ListFilter } from "../../../interfaces/panel/shell/ListFilter";

const scene: Scene = {
  points: [[0, 0, 0], [30, 10, 10], [-12, 20, -2]],
  edges: [{ from: 0, to: 1, kind: "refers" }, { from: 0, to: 2, kind: "related_similarity" }],
};

function App() {
  const selected = signal(0);
  const search = signal("");
  const showGraph = signal(true);
  return <View class="flex-1 gap-2 p-2">
    <ListFilter label="Search notes" value={search} onChange={search.set} onSubmit={() => {}} />
    <Button onPress={() => showGraph.set(false)}><Text>Hide graph</Text></Button>
    <Text>{selected() < 0 ? "No note selected" : "Orbit note selected"}</Text>
    <View class={showGraph() ? "flex-1 min-h-0" : "hidden"}>
      <NebulaCanvas scene={scene} windowKey="test" selected={selected} onSelect={selected.set}
        onClear={() => selected.set(-1)} prominence={() => [1, 0.5, 0.5]} density={() => 5}
        visible={showGraph} hasOverlay={() => false} />
    </View>
  </View>;
}

mount(App);
