import { effect, platform, signal, Text, View, type ViewRef } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  groundGradient, PANEL_PANE_SURFACE, PanelAction, PanelCardChoice, PanelField, PanelInput, PanelSection, PanelSheet, PanelSegmented, type CardChoice,
  type SegmentChoice,
} from "../ui";
import { ALTITUDE_CHINESE, type Altitude, type AppearancePickerState, DENSITY_CLASSES, type DiffViewMode, type Prefs, SCHEMES, TRANSLUCENCIES } from "./prefs";

type AxisKey = Exclude<keyof Prefs["appearance"], "fontFamily">;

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
  const width = signal(0);
  const compact = () => width() < 360 * (props.prefs().fontFactor ?? 1);
  const family = signal("");
  const size = signal("");
  const scale = () => appearance().fontScale;
  const selected = (axis: AxisKey) => {
    const value = appearance()[axis];
    return typeof value === "string" ? value : "custom";
  };
  const resetInputs = () => {
    family.set("");
    size.set("");
  };
  let lastFamily: string | undefined;
  let lastSize: string | undefined;
  effect(() => {
    const current = appearance().fontFamily ?? "";
    const value = scale();
    const pixels = typeof value === "string" ? "" : String(value.custom);
    if (lastFamily !== current) family.set(lastFamily = current);
    if (lastSize !== pixels) size.set(lastSize = pixels);
  });
  return (
    <View class={gap()} onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <PanelSection gap={gap()}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-sm font-medium text-card-foreground">{t("Live preview", "实时预览")}</Text>
          <PanelAction tone="quiet" accessibilityLabel={t("Reset appearance", "重置外观")} label={t("Reset appearance", "重置外观")}
            onPress={() => { resetInputs(); props.reset(); }} />
        </View>
        <AppearancePreview t={t} compact={compact} />
        <Text class="text-xs text-muted-foreground">{appearance().fontFamily
          ? t("Requested family · host selection unverified", "已请求字体 · 宿主实际选择未验证") : t("System font", "系统字体")}
          {" · "}{(props.prefs().fontFactor ?? 1) * 100}%</Text>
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
                selected={selected(axis().key)} change={(value) => props.change(axis().key, value)} />
              <If when={axis().key === "fontScale"}>
                <View class="flex-row flex-wrap items-center gap-2">
                  <PanelInput class={compact() ? "w-full" : "min-w-0 flex-1"} accessibilityLabel={t("Font family", "字族")} placeholder={t("System font", "系统字体")}
                    value={family()} onChange={({ value }) => family.set(value)} onSubmit={() => props.change("fontFamily", family())} />
                  <PanelAction label={t("Set family", "设置字族")} onPress={() => props.change("fontFamily", family())} />
                  <PanelAction label={t("System font", "系统字体")} onPress={() => { family.set(""); props.change("fontFamily", ""); }} />
                </View>
                <View class="flex-row flex-wrap items-center gap-2">
                  <PanelInput class={compact() ? "w-full" : "min-w-0 flex-1"} accessibilityLabel={t("Font size", "字号")} placeholder="8–48 px · 16 = 100%"
                    value={size()} onChange={({ value }) => size.set(value)} onSubmit={() => props.change("size", size())} />
                  <PanelAction label={t("Set size", "设置字号")} onPress={() => props.change("size", size())} />
                  <PanelAction label={t("System size", "系统字号")} onPress={() => { size.set(""); props.change("size", ""); }} />
                </View>
                <PanelAction tone="quiet" label={t("Reset font", "重置字体")} onPress={() => { resetInputs(); props.change("resetFont", ""); }} />
              </If>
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
function AppearancePreview(props: { compact: () => boolean; t: (en: string, zh: string) => string }) {
  const t = props.t;
  const sample = signal("");
  const saved = signal(false);
  return (<>
    {/* style-guard-exempt bordered-box: The miniature intentionally draws its own window frame. */}
    <View class="min-h-36 flex-row gap-2 overflow-hidden rounded-(--radius) border border-(--edge) p-2"
      style={{ backgroundImage: groundGradient() }}>
      <If when={!props.compact()}>
        <View accessibilityElementsHidden class="w-24 gap-1 pt-1">
          <View class="h-5 rounded-sm bg-(--pane-raised)" />
          <View class="h-1.5 w-16 rounded-full bg-muted" />
          <View class="h-1.5 w-12 rounded-full bg-muted" />
          <View class="h-1.5 w-14 rounded-full bg-muted" />
        </View>
      </If>
      <View class={`${PANEL_PANE_SURFACE} min-w-0 flex-1 gap-2 p-3`}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Text class="text-sm font-semibold text-foreground">{t("Sample card", "样例卡片")}</Text>
          <Text class="rounded-full bg-accent px-2 py-0.5 text-2xs text-accent-foreground">{t("Sample tag", "样例标签")}</Text>
        </View>
        <PanelInput value={sample()} placeholder={t("Sample input", "样例输入")} accessibilityLabel={t("Sample input", "样例输入")}
          onChange={({ value }) => { sample.set(value); saved.set(false); }} />
        <View class="flex-row flex-wrap items-center gap-2">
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

export function AppearancePicker(props: {
  state: () => AppearancePickerState;
  prefs: () => Prefs;
  tui: () => { family?: string; size?: number; theme: string } | undefined;
  chinese: () => boolean;
  select: (command: string | null) => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const browse = () => props.state().browse;
  const step = () => browse().step;
  const target = () => {
    const value = browse();
    return "target" in value ? value.target : null;
  };
  const desktop = () => target() === "desktop";
  const input = signal("");
  const cancel = () => props.select(null);
  let first: ViewRef | undefined;
  const choices = () => {
    const value = browse();
    const choice = (name: string, args: string) => ({ name, command: `/config ${args}` });
    switch (value.step) {
      case "root": return [choice(t("Configure font", "设置字体"), "font"), choice(t("Configure theme", "设置主题"), "theme")];
      case "theme": case "font": return [choice(t("Configure Desktop", "设置桌面"), `${value.step} desktop`),
        ...(platform.os === "web" ? [] : [choice(t("Configure TUI", "设置 TUI"), `${value.step} tui`)])];
      case "typography": return [choice(t("Font family", "字族"), `font ${value.target} family`),
        choice(t("Font size", "字号"), `font ${value.target} size`), choice(t("Reset font", "重置字体"), `font ${value.target} reset`)];
      case "size": case "family": return [choice(t("System", "系统"), `font ${value.target} ${value.step} system`)];
      case "palette": return [...(desktop() ? [
        ...SCHEMES.map(s => choice(t(s.label, s.chinese), `theme desktop ${s.value}`)),
        ...ALTITUDES.map(a => choice(t(a.name, ALTITUDE_CHINESE[a.id]), `theme desktop ${a.scheme} ${a.id}`)),
      ] : props.state().themes.map(name => choice(name, `theme tui ${name}`))),
        choice(t("Reset theme", "重置主题"), `theme ${value.target} reset`)];
    }
  };
  const entry = () => step() === "family" || step() === "size" || (step() === "palette" && !desktop());
  const submit = () => {
    if (!input().trim()) return;
    props.select(step() === "palette" ? `/config theme tui ${input()}` : `/config font ${target()} ${step()} ${input()}`);
  };
  const summary = () => {
    const a = props.prefs().appearance;
    const system = t("System", "系统");
    if (!target()) return platform.os === "web" ? t("This browser · Desktop only", "本浏览器 · 仅桌面") : t("Local preferences", "本机偏好");
    const source = platform.os === "web" ? t("This browser", "此浏览器") : t("Local preferences", "本机偏好");
    if (desktop()) return `Desktop · ${source} · ${step() === "palette" ? `${a.scheme} · ${a.light} / ${a.dark}`
      : `${a.fontFamily ? a.fontFamily + t(" (unverified)", "（未验证）") : system} · ${(props.prefs().fontFactor ?? 1) * 100}% · 8–48 px (16 = 100%)`}`;
    const tui = props.tui();
    return `TUI · ${source} · ${step() === "palette" ? tui?.theme : `${tui?.family ?? system} · ${tui?.size ?? system} · 8–48 px`} · ${t("Check terminal for results", "实际效果请查看终端")}`;
  };
  effect(() => {
    input.set("");
    if (!entry()) requestAnimationFrame(() => first?.focus());
  });
  return (
    <PanelSheet title={t("Appearance", "外观")} close={cancel}
      footer={<PanelAction tone="quiet" label={t("Cancel", "取消")} accessibilityLabel={t("Cancel appearance", "取消外观")} onPress={cancel} />}>
      <Text class="text-xs text-muted-foreground">{summary()}</Text>
      <If when={entry()}>
        <View class="flex-row items-center gap-2">
          <PanelInput autoFocus class="min-w-0 flex-1" value={input()} accessibilityLabel={t("Appearance value", "外观值")}
            onChange={({ value }) => input.set(value)} onSubmit={submit} />
          <PanelAction label={t("Save", "保存")} disabled={!input().trim()} onPress={submit} />
        </View>
      </If>
      <Each of={choices()} key={item => item.command}>{(item, index) => (
        <PanelAction tone="quiet" label={item().name} ref={view => { if (index() === 0) first = view; }}
          onPress={() => props.select(item().command)} />
      )}</Each>
    </PanelSheet>
  );
}
