import type { Translator } from "../i18n";
import { signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import {
  groundGradient, PANEL_PANE_SURFACE, PanelAction, PanelCardChoice, PanelField, PanelInput, PanelSection, PanelSegmented, type CardChoice,
  type SegmentChoice,
} from "../ui";
import { ALTITUDE_LABELS, type Altitude, DENSITY_CLASSES, type DiffViewMode, type Prefs, SCHEMES, TRANSLUCENCIES } from "./prefs";
import { desktopMaterials, desktopMaterialAvailable } from "../ui/Glass";
import { SettingsFonts, type FontStatusProps } from "./SettingsFonts";

type AxisKey = "roundness" | "density";

// The ten altitude gradients, light first; the table lives in Rust.
const ALTITUDES = PanelModel.altitudes() as Altitude[];
const altitudeCards = (t: Translator, scheme: Altitude["scheme"]): CardChoice[] => ALTITUDES
  .filter((altitude) => altitude.scheme === scheme)
  .map((altitude) => ({
    value: altitude.id, label: ALTITUDE_LABELS[altitude.id](t),
    swatch: altitude.stops, meta: altitude.height,
  }));
const LIGHT_CARDS = (t: Translator) => altitudeCards(t, "light");
const DARK_CARDS = (t: Translator) => altitudeCards(t, "dark");

// The remaining axes, each a few named values shown side by side.
const AXES = (t: Translator): readonly { key: AxisKey; id: string; title: string; choices: readonly SegmentChoice[] }[] => [
  { key: "roundness", id: "Corners", title: t("settings.panel.appearance_corners"), choices: [
    { value: "sharp", label: t("settings.panel.appearance_sharp") },
    { value: "slight", label: t("settings.panel.appearance_slight") },
    { value: "default", label: t("settings.panel.appearance_default") },
    { value: "round", label: t("settings.panel.appearance_round") },
    { value: "extra", label: t("settings.panel.appearance_extra_round") },
  ] },
  { key: "density", id: "Density", title: t("settings.panel.appearance_density"), choices: [
    { value: "compact", label: t("settings.panel.appearance_compact") },
    { value: "cozy", label: t("settings.panel.appearance_cozy") },
    { value: "spacious", label: t("settings.panel.appearance_spacious") },
  ] },
];

const DIFF_CHOICES = (t: Translator) => [
  { value: "auto", label: t("settings.panel.appearance_auto") },
  { value: "unified", label: t("settings.panel.appearance_unified") },
  { value: "split", label: t("settings.panel.appearance_split") },
] as const;

export function SettingsAppearance(props: FontStatusProps & {
  prefs: () => Prefs;
  t: Translator;
  change: (axis: string, value: string) => void;
  reset: () => void;
  changeDiff: (mode: DiffViewMode) => void;
}) {
  const { t } = props;
  const gap = () => DENSITY_CLASSES[props.prefs().density].gap;
  const appearance = () => props.prefs().appearance;
  const glass = () => appearance().translucency !== "solid";
  // The page remembers the current finish only while standard is selected.
  let lastGlass = "frosted";
  function changeMaterial(value: string) {
    const current = appearance().translucency;
    if (current !== "solid") lastGlass = current;
    props.change("translucency", value === "glass" ? lastGlass : "solid");
  }
  return (
    <View class={gap()}>
      <PanelSection gap={gap()}>
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-sm font-medium text-card-foreground">{t("settings.panel.appearance_live_preview")}</Text>
          <PanelAction tone="quiet" accessibilityLabel={t("settings.panel.appearance_reset_appearance")} label={t("settings.panel.appearance_reset_appearance")}
            onPress={props.reset} />
        </View>
        <AppearancePreview t={t} />
      </PanelSection>
      <PanelSection title={t("settings.panel.appearance_theme")} gap={gap()}>
        <Text class="text-xs font-medium text-muted-foreground">{t("settings.panel.appearance_scheme")}</Text>
        <PanelSegmented testIDPrefix="Scheme" label={t("settings.panel.appearance_scheme")} choices={SCHEMES(t)}
          selected={appearance().scheme} change={(value) => props.change("scheme", value)} />
        <Text class="mt-1 text-xs font-medium text-muted-foreground">{t("settings.panel.appearance_light_theme")}</Text>
        <PanelCardChoice testIDPrefix="Light theme" label={t("settings.panel.appearance_light_theme")} choices={LIGHT_CARDS(t)}
          selected={appearance().light} change={(value) => props.change("light", value)} />
        <Text class="mt-1 text-xs font-medium text-muted-foreground">{t("settings.panel.appearance_dark_theme")}</Text>
        <PanelCardChoice testIDPrefix="Dark theme" label={t("settings.panel.appearance_dark_theme")} choices={DARK_CARDS(t)}
          selected={appearance().dark} change={(value) => props.change("dark", value)} />
      </PanelSection>
      <If when={desktopMaterials()}>
        <PanelSection title={t("settings.panel.appearance_material")} gap={gap()}>
          <PanelSegmented testIDPrefix="Material" label={t("settings.panel.appearance_material")}
            choices={[
              { value: "solid", label: t("settings.panel.appearance_standard") },
              { value: "glass", label: t("settings.panel.appearance_glass") },
            ]} selected={glass() ? "glass" : "solid"} change={changeMaterial} />
          <If when={glass()}>
            <PanelField label={t("settings.panel.appearance_finish")}
              help={desktopMaterialAvailable() ? undefined : t("settings.panel.appearance_material_fallback")}>
              <PanelSegmented testIDPrefix="Glass effect" label={t("settings.panel.appearance_finish")}
                choices={TRANSLUCENCIES(t).filter(choice => choice.value !== "solid")}
                selected={appearance().translucency} change={value => props.change("translucency", value)} />
            </PanelField>
          </If>
        </PanelSection>
      </If>
      <PanelSection title={t("settings.panel.appearance_typography")} gap={gap()}>
        <SettingsFonts appearance={appearance} t={t} change={props.change}
          fontScaleSupported={props.fontScaleSupported} fontFamilyStatus={props.fontFamilyStatus} fontSizeStatus={props.fontSizeStatus} />
      </PanelSection>
      <PanelSection title={t("settings.panel.appearance_interface")} gap={gap()}>
        <If when={!desktopMaterials()}>
          <PanelField label={t("settings.panel.appearance_translucency")}>
            <PanelSegmented testIDPrefix="Translucency" label={t("settings.panel.appearance_translucency")}
              choices={TRANSLUCENCIES(t)} selected={appearance().translucency} change={value => props.change("translucency", value)} />
          </PanelField>
        </If>
        <Each of={AXES(t)} key={(axis) => axis.key}>
          {(axis) => (
            <PanelField label={axis().title}>
              <PanelSegmented testIDPrefix={axis().id} label={axis().title} choices={axis().choices}
                selected={appearance()[axis().key] ?? "default"} change={(value) => props.change(axis().key, value)} />
            </PanelField>
          )}
        </Each>
        <PanelField label={t("settings.panel.appearance_chat_diff_layout")}>
          <PanelSegmented testIDPrefix="Chat diff layout" label={t("settings.panel.appearance_chat_diff_layout")} choices={DIFF_CHOICES(t)}
            selected={props.prefs().diffViewMode} change={(value) => {
              const mode = DIFF_CHOICES(t).find((choice) => choice.value === value);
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
function AppearancePreview(props: { t: Translator }) {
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
          <Text class="text-sm font-semibold text-foreground">{t("settings.panel.appearance_sample_card")}</Text>
          <Text class="rounded-full bg-accent px-2 py-0.5 text-2xs text-accent-foreground">{t("settings.panel.appearance_sample_tag")}</Text>
        </View>
        <PanelInput value={sample()} placeholder={t("settings.panel.appearance_sample_input")} accessibilityLabel={t("settings.panel.appearance_sample_input")}
          onChange={({ value }) => { sample.set(value); saved.set(false); }} />
        <View class="flex-row items-center gap-2">
          <PanelAction tone="primary" accessibilityLabel={t("settings.panel.appearance_sample_primary_action")} label={t("settings.panel.appearance_save")}
            onPress={() => saved.set(true)} />
          <PanelAction tone="neutral" accessibilityLabel={t("settings.panel.appearance_sample_secondary_action")} label={t("settings.panel.appearance_clear")}
            onPress={() => { sample.set(""); saved.set(false); }} />
          <If when={saved()}><Text class="text-xs text-muted-foreground">{t("settings.panel.appearance_sample_saved")}</Text></If>
        </View>
      </View>
    </View>
  </>);
}
