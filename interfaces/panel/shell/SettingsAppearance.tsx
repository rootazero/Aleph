import { signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  groundGradient, PANEL_PANE_SURFACE, PanelAction, PanelCardChoice, PanelField, PanelInput, PanelSection, PanelSegmented, type CardChoice,
  type SegmentChoice,
} from "../ui";
import { ALTITUDE_CHINESE, type Altitude, DENSITY_CLASSES, type DiffViewMode, type Prefs, SCHEMES, TRANSLUCENCIES } from "./prefs";

type AxisKey = keyof Prefs["appearance"];

// The ten altitude gradients, light first; the table lives in Rust.
const ALTITUDES = PanelModel.altitudes() as Altitude[];
const altitudeCards = (scheme: Altitude["scheme"]): CardChoice[] => ALTITUDES
  .filter((altitude) => altitude.scheme === scheme)
  .map((altitude) => ({
    value: altitude.id, label: altitude.name, chinese: ALTITUDE_CHINESE[altitude.id],
    swatch: altitude.stops, meta: altitude.height,
  }));
const LIGHT_CARDS = altitudeCards("light");
const DARK_CARDS = altitudeCards("dark");

// The remaining axes, each a few named values shown side by side.
const AXES: readonly { key: AxisKey; title: string; chinese: string; choices: readonly SegmentChoice[] }[] = [
  { key: "translucency", title: "Translucency", chinese: "透明度", choices: TRANSLUCENCIES },
  { key: "fontScale", title: "Text size", chinese: "文字大小", choices: [
    { value: "compact", label: "Small", chinese: "小" },
    { value: "default", label: "Default", chinese: "默认" },
    { value: "cozy", label: "Medium", chinese: "中" },
    { value: "large", label: "Large", chinese: "大" },
    { value: "largest", label: "Largest", chinese: "特大" },
  ] },
  { key: "roundness", title: "Corners", chinese: "圆角", choices: [
    { value: "sharp", label: "Sharp", chinese: "直角" },
    { value: "slight", label: "Slight", chinese: "微圆" },
    { value: "default", label: "Default", chinese: "默认" },
    { value: "round", label: "Round", chinese: "圆润" },
    { value: "extra", label: "Extra round", chinese: "更圆" },
  ] },
  { key: "density", title: "Density", chinese: "界面密度", choices: [
    { value: "compact", label: "Compact", chinese: "紧凑" },
    { value: "cozy", label: "Cozy", chinese: "舒适" },
    { value: "spacious", label: "Spacious", chinese: "宽松" },
  ] },
  { key: "pixelCompanion", title: "Pixel companion", chinese: "像素伙伴", choices: [
    { value: "on", label: "Show", chinese: "显示" },
    { value: "off", label: "Hide", chinese: "隐藏" },
  ] },
];

const DIFF_CHOICES = [
  { value: "auto", label: "Auto", chinese: "自动" },
  { value: "unified", label: "Unified", chinese: "统一" },
  { value: "split", label: "Split", chinese: "并排" },
] as const;

export function SettingsAppearance(props: {
  prefs: () => Prefs;
  chinese: () => boolean;
  fontScaleSupported: () => boolean;
  change: (axis: string, value: string) => void;
  reset: () => void;
  changeDiff: (mode: DiffViewMode) => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const gap = () => DENSITY_CLASSES[props.prefs().density].gap;
  const appearance = () => props.prefs().appearance;
  return (
    <View class={gap()}>
      <PanelSection gap={gap()}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-sm font-medium text-card-foreground">{t("Live preview", "实时预览")}</Text>
          <PanelAction tone="quiet" accessibilityLabel={t("Reset appearance", "重置外观")} label={t("Reset appearance", "重置外观")}
            onPress={props.reset} />
        </View>
        <AppearancePreview t={t} />
      </PanelSection>
      <PanelSection title={t("Theme", "主题")} gap={gap()}>
        <PanelSegmented label="Scheme" chineseLabel="深浅" chinese={props.chinese()} choices={SCHEMES}
          selected={appearance().scheme} change={(value) => props.change("scheme", value)} />
        <Text class="mt-1 text-xs font-medium text-muted-foreground">{t("Light theme", "浅色主题")}</Text>
        <PanelCardChoice label="Light theme" chineseLabel="浅色主题" chinese={props.chinese()} choices={LIGHT_CARDS}
          selected={appearance().light} change={(value) => props.change("light", value)} />
        <Text class="mt-1 text-xs font-medium text-muted-foreground">{t("Dark theme", "深色主题")}</Text>
        <PanelCardChoice label="Dark theme" chineseLabel="深色主题" chinese={props.chinese()} choices={DARK_CARDS}
          selected={appearance().dark} change={(value) => props.change("dark", value)} />
      </PanelSection>
      <PanelSection title={t("Interface", "界面")} gap={gap()}>
        <Each of={AXES} key={(axis) => axis.key}>
          {(axis) => (
            <PanelField label={t(axis().title, axis().chinese)}
              help={axis().key === "fontScale" && !props.fontScaleSupported() ? t("Not supported here", "此平台不支持调整字号") : undefined}>
              <PanelSegmented label={axis().title} chineseLabel={axis().chinese} chinese={props.chinese()} choices={axis().choices}
                selected={appearance()[axis().key] ?? "default"} change={(value) => props.change(axis().key, value)} />
            </PanelField>
          )}
        </Each>
        <PanelField label={t("Chat diff layout", "聊天差异布局")}>
          <PanelSegmented label="Chat diff layout" chineseLabel="聊天差异布局" chinese={props.chinese()} choices={DIFF_CHOICES}
            selected={props.prefs().diffViewMode} change={(value) => {
              const mode = DIFF_CHOICES.find((choice) => choice.value === value);
              if (mode) props.changeDiff(mode.value);
            }} />
        </PanelField>
      </PanelSection>
    </View>
  );
}

/**
 * A small window in the current theme: the altitude ground, a navigation
 * column lying on it, and a pane floating over it with a field and both
 * kinds of action, so every choice above shows where it lands.
 */
function AppearancePreview(props: { t: (en: string, zh: string) => string }) {
  const t = props.t;
  const sample = signal("");
  const saved = signal(false);
  return (<>
    {/* style-guard-exempt bordered-box: The miniature intentionally draws its own window frame. */}
    <View class="h-36 flex-row gap-2 overflow-hidden rounded-(--radius) border border-(--edge) p-2"
      style={{ backgroundImage: groundGradient() }}>
      <View accessibilityElementsHidden class="w-24 gap-1 pt-1">
        <View class="h-5 rounded-sm bg-(--pane-raised)" />
        <View class="h-1.5 w-16 rounded-full bg-muted" />
        <View class="h-1.5 w-12 rounded-full bg-muted" />
        <View class="h-1.5 w-14 rounded-full bg-muted" />
      </View>
      <View class={`${PANEL_PANE_SURFACE} min-w-0 flex-1 gap-2 p-3`}>
        <View class="flex-row items-center gap-2">
          <Text class="text-sm font-semibold text-foreground">{t("Sample card", "样例卡片")}</Text>
          <Text class="rounded-full bg-accent px-2 py-0.5 text-2xs text-accent-foreground">{t("Sample tag", "样例标签")}</Text>
        </View>
        <PanelInput value={sample()} placeholder={t("Sample input", "样例输入")} accessibilityLabel={t("Sample input", "样例输入")}
          onChange={({ value }) => { sample.set(value); saved.set(false); }} />
        <View class="flex-row items-center gap-2">
          <PanelAction tone="primary" accessibilityLabel={t("Sample primary action", "样例主按钮")} label={t("Save", "保存")}
            onPress={() => saved.set(true)} />
          <PanelAction tone="neutral" accessibilityLabel={t("Sample secondary action", "样例次按钮")} label={t("Clear", "清空")}
            onPress={() => { sample.set(""); saved.set(false); }} />
          <If when={saved()}><Text class="text-xs text-muted-foreground">{t("Sample saved", "样例已保存")}</Text></If>
        </View>
      </View>
    </View>
  </>);
}
