import { computed, effect, signal, Text, View } from "nsh";
import { PanelAction, PanelInput, PanelSegmented, type SegmentChoice } from "../ui";
import type { FontScale } from "./prefs";

export type FontPreferences = {
  fontFamily?: string | null;
  fontSize?: number | null;
  fontScale: FontScale;
  fontScaleExplicit?: boolean;
};

export type FontStatusProps = {
  fontScaleSupported: () => boolean;
  fontFamilyStatus?: () => "applied" | "missing" | "unverified" | "unsupported";
  fontSizeStatus?: () => "applied" | "unverified" | "unsupported";
};

const SIZES: readonly SegmentChoice[] = [
  { value: "system", label: "System", chinese: "跟随系统" },
  { value: "compact", label: "Small", chinese: "小" },
  { value: "default", label: "Default", chinese: "默认" },
  { value: "cozy", label: "Medium", chinese: "中" },
  { value: "large", label: "Large", chinese: "大" },
  { value: "largest", label: "Largest", chinese: "特大" },
];

export function SettingsFonts(props: FontStatusProps & {
  appearance: () => FontPreferences;
  chinese: () => boolean;
  change: (axis: string, value: string) => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const family = computed(() => props.appearance().fontFamily ?? "");
  const size = computed(() => {
    const { fontSize, fontScale, fontScaleExplicit } = props.appearance();
    if (fontSize != null) return fontSize;
    return fontScale === "default" && !fontScaleExplicit ? "system" : fontScale;
  });
  const name = signal("");
  const points = signal("");
  const invalidFamily = signal(false);
  const invalidSize = signal(false);
  // Only replace a draft when its own preference changes, including external edits.
  effect(() => { name.set(family()); invalidFamily.set(false); });
  effect(() => { points.set(typeof size() === "number" ? String(size()) : ""); invalidSize.set(false); });

  const useSystemFont = () => {
    name.set(family());
    invalidFamily.set(false);
    props.change("fontFamily", "system");
  };
  const applyFamily = () => {
    const value = name().trim();
    if (value === "system") return useSystemFont();
    // Mirror the Rust family validator for immediate feedback before submitting.
    if (value.startsWith("-") || !/[\p{Alphabetic}\p{N}]/u.test(value) || !/^[\p{Alphabetic}\p{N} ._+()-]{1,128}$/u.test(value)) {
      invalidFamily.set(true);
      return;
    }
    props.change("fontFamily", value);
  };
  const applySize = () => {
    const value = points().trim();
    if (!/^\d+$/.test(value) || Number(value) < 6 || Number(value) > 72) {
      invalidSize.set(true);
      return;
    }
    props.change("fontSize", String(Number(value)));
  };
  const familyNotice = () => {
    const status = props.fontFamilyStatus?.();
    if (status === "unsupported") return t("This platform cannot change the font.", "此平台不支持更改字体");
    if (!family() || status === "applied") return "";
    return status === "missing" ? t("Font unavailable. Using the system font.", "找不到该字体，已回退到系统字体")
      : t("Font availability could not be verified.", "无法确认字体是否可用");
  };
  const sizeNotice = () => {
    const status = props.fontSizeStatus?.() ?? (props.fontScaleSupported() ? "applied" : "unsupported");
    if (status === "unsupported") return t("Not supported here", "此平台不支持调整字号");
    return status === "unverified" ? t("Could not verify the text size.", "无法确认字号是否生效") : "";
  };
  return <View class="min-w-0 gap-3">
    <View class="gap-1.5">
      <Text class="text-sm font-medium text-foreground">{t("Font family", "界面字体")}</Text>
      <PanelInput accessibilityLabel={t("Font family", "界面字体")} placeholder={t("System font", "系统字体")} value={name()}
        onChange={({ value }) => { name.set(value); invalidFamily.set(false); }} onSubmit={applyFamily} />
      <View class="flex-row flex-wrap gap-1.5">
        <PanelAction label={t("Apply font", "应用字体")} accessibilityLabel={t("Apply font family", "应用字体")} onPress={applyFamily} />
        <PanelAction label={family() ? t("Use system font", "使用系统字体") : t("System font ✓", "系统字体 ✓")}
          accessibilityLabel={t("Use system font", "使用系统字体")} selected={!family()} onPress={useSystemFont} />
      </View>
      <If when={invalidFamily()}><Text accessibilityLiveRegion="polite" class="text-xs text-destructive">
        {t("Enter one font family (up to 128 characters).", "请输入单个字体名称，最多 128 个字符。")}
      </Text></If>
      <If when={familyNotice()}><Text class="text-xs text-muted-foreground">{familyNotice()}</Text></If>
    </View>
    <View class="gap-1.5">
      <Text class="text-sm font-medium text-foreground">{t("Text size", "文字大小")}</Text>
      <PanelSegmented label="Text size" chineseLabel="文字大小" chinese={props.chinese()} choices={SIZES} selected={String(size())}
        change={(value) => props.change(value === "system" ? "fontSize" : "fontScale", value)} />
      <View class="flex-row flex-wrap items-center gap-1.5">
        <PanelInput class="w-24" accessibilityLabel={t("Font size (pt)", "字号（磅）")} placeholder={t("6–72 pt", "6–72 磅")} value={points()}
          onChange={({ value }) => { points.set(value); invalidSize.set(false); }} onSubmit={applySize} />
        <PanelAction accessibilityLabel={t("Apply font size", "应用字号")} label={t("Apply size", "应用字号")} onPress={applySize} />
        <If when={typeof size() === "number"}><Text class="text-sm font-medium text-foreground">{`${size()} ${t("pt", "磅")} ✓`}</Text></If>
      </View>
      <If when={invalidSize()} else={<Text class="text-xs text-muted-foreground">{t("Points set the size of body text.", "固定字号以正文为基准。")}</Text>}>
        <Text accessibilityLiveRegion="polite" class="text-xs text-destructive">{t("Enter a whole number from 6 to 72.", "请输入 6 到 72 之间的整数。")}</Text>
      </If>
      <If when={sizeNotice()}><Text class="text-xs text-muted-foreground">{sizeNotice()}</Text></If>
    </View>
  </View>;
}
