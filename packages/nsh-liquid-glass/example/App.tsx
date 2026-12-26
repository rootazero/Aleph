import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { Gallery } from "./Gallery";

mount(() => <Window id="gallery" ref={window => window.focus()} title="Liquid Glass" defaultSize={{ width: 760, height: 520 }}>
  <Gallery />
</Window>);
