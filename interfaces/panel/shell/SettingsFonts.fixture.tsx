import { createTranslator } from "../i18n";
import { mount, signal, Text, View } from "nsh";
import { PanelAction } from "../ui";
import { SettingsFonts, type FontPreferences } from "./SettingsFonts";

function FontsFixture() {
  const prefs = signal<FontPreferences>({ fontScale: "default" });
  const last = signal("Untouched");
  const chinese = signal(false);
  const change = (axis: string, value: string) => {
    last.set(`${axis}=${value}`);
    if (axis === "fontFamily") prefs.set({ ...prefs(), fontFamily: value === "system" ? null : value });
    if (axis === "fontSize" || axis === "fontScale") {
      const fontSize = axis === "fontSize" && value !== "system" ? Number(value) : null;
      const fontScale = axis === "fontScale" ? value as FontPreferences["fontScale"] : "default";
      prefs.set({ ...prefs(), fontSize, fontScale, fontScaleExplicit: axis === "fontScale" });
    }
  };
  return <View class="flex-1 gap-2">
    <SettingsFonts appearance={prefs} t={createTranslator(() => chinese() ? "zh-Hans" : "en")} change={change} fontScaleSupported={() => true}
      fontFamilyStatus={() => chinese() ? "unverified" : "missing"}
      fontSizeStatus={() => chinese() ? "unsupported" : "applied"} />
    <Text>{last()}</Text>
    <PanelAction label="中文" onPress={() => chinese.set(true)} />
    <PanelAction label="English" onPress={() => chinese.set(false)} />
    <PanelAction label="Legacy scale" onPress={() => prefs.set({ fontScale: "large" })} />
  </View>;
}

mount(FontsFixture);
