import type { Translator } from "../i18n";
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

const SIZES = (t: Translator) => [
  { value: "system", label: t("settings.panel.appearance_system") },
  { value: "compact", label: t("settings.panel.appearance_small") },
  { value: "default", label: t("settings.panel.appearance_default") },
  { value: "cozy", label: t("settings.panel.appearance_medium") },
  { value: "large", label: t("settings.panel.appearance_large") },
  { value: "largest", label: t("settings.panel.appearance_largest") },
];

export function SettingsFonts(props: FontStatusProps & {
  appearance: () => FontPreferences;
  t: Translator;
  change: (axis: string, value: string) => void;
}) {
  const { t } = props;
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
    if (status === "unsupported") return t("settings.panel.appearance_this_platform_cannot_change_the_font");
    if (!family() || status === "applied") return "";
    return status === "missing" ? t("settings.panel.appearance_font_unavailable_using_the_system_font")
      : t("settings.panel.appearance_font_availability_could_not_be_verified");
  };
  const sizeNotice = () => {
    const status = props.fontSizeStatus?.() ?? (props.fontScaleSupported() ? "applied" : "unsupported");
    if (status === "unsupported") return t("settings.panel.appearance_not_supported_here");
    return status === "unverified" ? t("settings.panel.appearance_could_not_verify_the_text_size") : "";
  };
  return <View class="min-w-0 gap-3">
    <View class="gap-1.5">
      <Text class="text-sm font-medium text-foreground">{t("settings.panel.appearance_font_family")}</Text>
      <PanelInput accessibilityLabel={t("settings.panel.appearance_font_family")} placeholder={t("settings.panel.appearance_system_font")} value={name()}
        onChange={({ value }) => { name.set(value); invalidFamily.set(false); }} onSubmit={applyFamily} />
      <View class="flex-row flex-wrap gap-1.5">
        <PanelAction label={t("settings.panel.appearance_apply_font")} accessibilityLabel={t("settings.panel.appearance_apply_font_family")} onPress={applyFamily} />
        <PanelAction label={family() ? t("settings.panel.appearance_use_system_font") : t("settings.panel.appearance_system_font_selected")}
          accessibilityLabel={t("settings.panel.appearance_use_system_font")} selected={!family()} onPress={useSystemFont} />
      </View>
      <If when={invalidFamily()}><Text accessibilityLiveRegion="polite" class="text-xs text-destructive">
        {t("settings.panel.appearance_enter_one_font_family_up_to_128_characters")}
      </Text></If>
      <If when={familyNotice()}><Text class="text-xs text-muted-foreground">{familyNotice()}</Text></If>
    </View>
    <View class="gap-1.5">
      <Text class="text-sm font-medium text-foreground">{t("settings.panel.appearance_text_size")}</Text>
      <PanelSegmented testIDPrefix="Text size" label={t("settings.panel.appearance_text_size")} choices={SIZES(t)} selected={String(size())}
        change={(value) => props.change(value === "system" ? "fontSize" : "fontScale", value)} />
      <View class="flex-row flex-wrap items-center gap-1.5">
        <PanelInput class="w-24" accessibilityLabel={t("settings.panel.appearance_font_size_pt")} placeholder={t("settings.panel.appearance_6_72_pt")} value={points()}
          onChange={({ value }) => { points.set(value); invalidSize.set(false); }} onSubmit={applySize} />
        <PanelAction accessibilityLabel={t("settings.panel.appearance_apply_font_size")} label={t("settings.panel.appearance_apply_size")} onPress={applySize} />
        <If when={typeof size() === "number"}><Text class="text-sm font-medium text-foreground">{`${size()} ${t("settings.panel.appearance_pt")} ✓`}</Text></If>
      </View>
      <If when={invalidSize()} else={<Text class="text-xs text-muted-foreground">{t("settings.panel.appearance_points_set_the_size_of_body_text")}</Text>}>
        <Text accessibilityLiveRegion="polite" class="text-xs text-destructive">{t("settings.panel.appearance_enter_a_whole_number_from_6_to_72")}</Text>
      </If>
      <If when={sizeNotice()}><Text class="text-xs text-muted-foreground">{sizeNotice()}</Text></If>
    </View>
  </View>;
}
