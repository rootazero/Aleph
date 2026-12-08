// Transitional aliases over the kit (`interfaces/panel/ui`); pages move to
// the kit names as they are migrated, then this file goes.
import { PanelSegmented, type SegmentChoice } from "../ui";
export { PanelAction as SettingsButton, PanelInput as SettingsInput, PanelRow as SettingsRow, PanelSection as SettingsGroup } from "../ui";

export type SettingChoice = SegmentChoice;

export function SettingsChoices(props: {
  choices: readonly SettingChoice[];
  title: string;
  chineseTitle: string;
  chinese: () => boolean;
  selected: () => string;
  change: (value: string) => void;
  gap: () => string;
  swatch?: (value: string) => readonly string[];
}) {
  const choices = () => props.choices.map((choice) => ({ ...choice, swatch: props.swatch?.(choice.value) ?? choice.swatch }));
  return <PanelSegmented label={props.title} chineseLabel={props.chineseTitle} chinese={props.chinese()}
    choices={choices()} selected={props.selected()} change={props.change} gap={props.gap()} />;
}
