import { signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { ALTITUDE_CHINESE, type Altitude, DENSITY_CLASSES, type DiffViewMode, type Prefs, SCHEMES, TRANSLUCENCIES } from "./prefs";
import { SettingsChoices, SettingsGroup, SettingsRow, type SettingChoice } from "./SettingsControls";

type Axis = {
  key: keyof Prefs["appearance"];
  title: string;
  chinese: string;
  choices: readonly SettingChoice[];
};

// The ten altitude gradients, light first; the table lives in Rust.
const ALTITUDES = PanelModel.altitudes() as Altitude[];
const altitudeChoices = (scheme: Altitude["scheme"]) => ALTITUDES
  .filter((altitude) => altitude.scheme === scheme)
  .map((altitude) => ({ value: altitude.id, label: altitude.name, chinese: ALTITUDE_CHINESE[altitude.id] }));
const ALTITUDE_STOPS = new Map(ALTITUDES.map((altitude) => [altitude.id as string, altitude.stops]));

const AXES: readonly Axis[] = [
  { key: "scheme", title: "Scheme", chinese: "深浅", choices: SCHEMES },
  { key: "light", title: "Light theme", chinese: "浅色主题", choices: altitudeChoices("light") },
  { key: "dark", title: "Dark theme", chinese: "深色主题", choices: altitudeChoices("dark") },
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
  const colors = (axis: Axis["key"], value: string) =>
    axis === "light" || axis === "dark" ? ALTITUDE_STOPS.get(value) ?? [] : [];
  const sample = signal("");
  const saved = signal(false);
  return (
    <View class={gap()}>
      <SettingsGroup title={t("Live preview", "实时预览")} gap={gap()}>
        <View class={`rounded-(--radius) border border-border bg-background p-3 ${gap()}`}>
          <SettingsRow gap={gap()}>
            <Text class="text-lg font-semibold text-foreground">{t("Sample card", "样例卡片")}</Text>
            <Text class="rounded-(--radius) bg-accent px-2 py-1 text-accent-foreground">{t("Sample tag", "样例标签")}</Text>
          </SettingsRow>
          <Input value={sample()} placeholder={t("Sample input", "样例输入")}
            accessibilityLabel={t("Sample input", "样例输入")}
            onChange={({ value }) => { sample.set(value); saved.set(false); }}
            class="rounded-(--radius) border border-input px-2 py-1 text-foreground" />
          <SettingsRow gap={gap()}>
            <Button accessibilityLabel={t("Sample primary action", "样例主按钮")}
              class="rounded-(--radius) bg-primary px-3 py-1" onPress={() => saved.set(true)}>
              <Text class="text-primary-foreground">{t("Save", "保存")}</Text>
            </Button>
            <Button accessibilityLabel={t("Sample secondary action", "样例次按钮")}
              class="rounded-(--radius) border border-border px-3 py-1" onPress={() => { sample.set(""); saved.set(false); }}>
              <Text class="text-foreground">{t("Clear", "清空")}</Text>
            </Button>
            <If when={saved()}><Text class="text-muted-foreground">{t("Sample saved", "样例已保存")}</Text></If>
          </SettingsRow>
        </View>
        <Button accessibilityLabel={t("Reset appearance", "重置外观")}
          class="self-start rounded-(--radius) border border-border px-3 py-1" onPress={props.reset}>
          <Text class="text-foreground">{t("Reset appearance", "重置外观")}</Text>
        </Button>
      </SettingsGroup>
      <Each of={AXES} key={(axis) => axis.key}>
        {(axis) => (
          <SettingsGroup title={t(axis().title, axis().chinese)} gap={gap()}>
            <SettingsChoices choices={axis().choices} title={axis().title} chineseTitle={axis().chinese} chinese={props.chinese}
              selected={() => props.prefs().appearance[axis().key] ?? "default"}
              change={(value) => props.change(axis().key, value)} gap={gap}
              swatch={(value) => colors(axis().key, value)} />
            <If when={axis().key === "fontScale" && !props.fontScaleSupported()}>
              <Text class="text-muted-foreground">{t("Not supported here", "此平台不支持调整字号")}</Text>
            </If>
          </SettingsGroup>
        )}
      </Each>
      <SettingsGroup title={t("Chat diff layout", "聊天差异布局")} gap={gap()}>
        <SettingsChoices choices={DIFF_CHOICES} title="Chat diff layout" chineseTitle="聊天差异布局" chinese={props.chinese}
          selected={() => props.prefs().diffViewMode} gap={gap}
          change={(value) => { const mode = DIFF_CHOICES.find((choice) => choice.value === value); if (mode) props.changeDiff(mode.value); }} />
      </SettingsGroup>
    </View>
  );
}
