import { MessageError, type Translator } from "../i18n";
import { Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelRow, PanelSection } from "../ui";
import { ModelSettingsField, ProviderSectionTitle } from "./ModelSettingsLayout";

type Translate = Translator;
type NumberInput = string | number;
export type ModelOverride = {
  id: string;
  name?: string;
  base_url?: string;
  context_window?: NumberInput;
  max_output_tokens?: NumberInput;
  reasoning?: boolean;
  input?: { text: boolean; image: boolean };
  cost?: { input?: NumberInput; output?: NumberInput; [key: string]: unknown };
  [key: string]: unknown;
};

const limits = [
  ["context_window", (t: Translator) => t("providers.panel.field_context_window")],
  ["max_output_tokens", (t: Translator) => t("providers.panel.field_max_output_tokens")],
] as const;
const costs = [
  ["input", (t: Translator) => t("providers.panel.field_input_cost_usd_per_1m_tokens")],
  ["output", (t: Translator) => t("providers.panel.field_output_cost_usd_per_1m_tokens")],
] as const;

export function modelDefinitions(rows: ModelOverride[], t: Translate) {
  const ids = new Set<string>();
  function readNumber(input: NumberInput | undefined, field: string, isLimit: boolean) {
    if (input === undefined || String(input).trim() === "") return undefined;
    const number = Number(input);
    if (!Number.isFinite(number) || number < 0 || (isLimit && (!Number.isInteger(number) || number < 1 || number > 0xffffffff))) {
      throw new MessageError(t, { key: "providers.panel.provider_model_overrides_invalid_field_in_model_override", args: { field: String(field) } });
    }
    return number;
  }

  return rows.map((row) => {
    const id = row.id.trim();
    if (!id) throw new MessageError(t, { key: "providers.panel.provider_model_overrides_enter_a_model_id_for_each_override", args: undefined });
    if (ids.has(id)) throw new MessageError(t, { key: "providers.panel.provider_model_overrides_multiple_overrides_use_id", args: { id: String(id) } });
    ids.add(id);
    const cost = row.cost && {
      ...row.cost,
      input: readNumber(row.cost.input, costs[0][1](t), false),
      output: readNumber(row.cost.output, costs[1][1](t), false),
    };
    return {
      ...row,
      id,
      name: row.name?.trim() || undefined,
      base_url: row.base_url?.trim() || undefined,
      context_window: readNumber(row.context_window, limits[0][1](t), true),
      max_output_tokens: readNumber(row.max_output_tokens, limits[1][1](t), true),
      cost: cost && Object.values(cost).some((value) => value !== undefined) ? cost : undefined,
    };
  });
}

export function ProviderModelOverrides(props: {
  rows: ModelOverride[];
  disabled: boolean;
  t: Translate;
  change: (rows: ModelOverride[]) => void;
}) {
  const t = props.t;
  const update = (index: number, patch: Partial<ModelOverride>) => {
    props.change(props.rows.map((row, position) => position === index ? { ...row, ...patch } : row));
  };

  return <View class="gap-3">
    <ProviderSectionTitle>{t("providers.panel.provider_model_overrides_per_model_overrides")}</ProviderSectionTitle>
    <Each of={props.rows} key={(_row, index) => index}>{(row, index) => <PanelSection gap="gap-3">
      <PanelRow>
        <Text class="flex-1 text-sm font-medium text-foreground">{t("providers.panel.provider_model_overrides_model_override_index", { index: String(index() + 1) })}</Text>
        <PanelAction tone="danger" label={t("providers.panel.providers_remove")} accessibilityLabel={t("providers.panel.provider_model_overrides_remove_model_override_index", { index: String(index() + 1) })}
          disabled={props.disabled} onPress={() => props.change(props.rows.filter((_row, position) => position !== index()))} />
      </PanelRow>
      <ModelSettingsField title={t("providers.panel.provider_model_overrides_model_id")} value={row().id} disabled={props.disabled}
        onChange={({ value }) => update(index(), { id: value })} />
      <ModelSettingsField title={t("providers.panel.provider_model_overrides_display_name")} value={row().name ?? ""} disabled={props.disabled}
        onChange={({ value }) => update(index(), { name: value })} />
      <ModelSettingsField title={t("providers.panel.provider_model_overrides_model_base_url")} value={row().base_url ?? ""} disabled={props.disabled}
        onChange={({ value }) => update(index(), { base_url: value })} />
      <Each of={limits} key={(field) => field[0]}>{(field) => <ModelSettingsField title={field()[1](t)}
        value={String(row()[field()[0]] ?? "")} disabled={props.disabled}
        onChange={({ value }) => update(index(), { [field()[0]]: value })} />}</Each>
      <PanelRow gap="gap-4">
        <PanelCheck label={t("providers.panel.provider_model_overrides_reasoning")} checked={row().reasoning ?? false}
          disabled={props.disabled} change={(checked) => update(index(), { reasoning: checked })} />
        <PanelCheck label={t("providers.panel.provider_model_overrides_text_input")} checked={row().input?.text ?? true}
          disabled={props.disabled} change={(checked) => update(index(), { input: { text: checked, image: row().input?.image ?? false } })} />
        <PanelCheck label={t("providers.panel.provider_model_overrides_image_input")} checked={row().input?.image ?? false}
          disabled={props.disabled} change={(checked) => update(index(), { input: { text: row().input?.text ?? true, image: checked } })} />
      </PanelRow>
      <Each of={costs} key={(field) => field[0]}>{(field) => <ModelSettingsField title={field()[1](t)}
        value={String(row().cost?.[field()[0]] ?? "")} disabled={props.disabled}
        onChange={({ value }) => update(index(), { cost: { ...row().cost, [field()[0]]: value } })} />}</Each>
    </PanelSection>}</Each>
    <PanelAction label={t("providers.panel.provider_model_overrides_add_model_override")} class="self-start" disabled={props.disabled}
      onPress={() => props.change([...props.rows, { id: "" }])} />
  </View>;
}
