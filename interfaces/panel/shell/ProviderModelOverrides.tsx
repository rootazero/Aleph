import { Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { ModelSettingsField, ProviderSectionTitle, modelSettingsCheck, modelSettingsIndicator } from "./ModelSettingsLayout";
import { SettingsButton, SettingsRow } from "./SettingsControls";
import { PANEL_CARD } from "./panelLook";

type Translate = (english: string, chinese: string) => string;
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
  ["context_window", "Context Window", "上下文窗口"],
  ["max_output_tokens", "Max Output Tokens", "最大输出令牌数"],
] as const;
const costs = [
  ["input", "Input Cost (USD per 1M tokens)", "输入费用（美元／百万令牌）"],
  ["output", "Output Cost (USD per 1M tokens)", "输出费用（美元／百万令牌）"],
] as const;

export function modelDefinitions(rows: ModelOverride[], t: Translate) {
  const ids = new Set<string>();
  function readNumber(input: NumberInput | undefined, field: string, isLimit: boolean) {
    if (input === undefined || String(input).trim() === "") return undefined;
    const number = Number(input);
    if (!Number.isFinite(number) || number < 0 || (isLimit && (!Number.isInteger(number) || number < 1 || number > 0xffffffff))) {
      throw new Error(t(`Invalid ${field} in model override.`, `逐模型覆盖中的「${field}」无效。`));
    }
    return number;
  }

  return rows.map((row) => {
    const id = row.id.trim();
    if (!id) throw new Error(t("Enter a model ID for each override.", "请为每条覆盖设置填写模型 ID。"));
    if (ids.has(id)) throw new Error(t(`Multiple overrides use ${id}.`, `模型 ${id} 有多条覆盖设置。`));
    ids.add(id);
    const cost = row.cost && {
      ...row.cost,
      input: readNumber(row.cost.input, t(costs[0][1], costs[0][2]), false),
      output: readNumber(row.cost.output, t(costs[1][1], costs[1][2]), false),
    };
    return {
      ...row,
      id,
      name: row.name?.trim() || undefined,
      base_url: row.base_url?.trim() || undefined,
      context_window: readNumber(row.context_window, t(limits[0][1], limits[0][2]), true),
      max_output_tokens: readNumber(row.max_output_tokens, t(limits[1][1], limits[1][2]), true),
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
    <ProviderSectionTitle>{t("Per-Model Overrides", "逐模型覆盖")}</ProviderSectionTitle>
    <Each of={props.rows} key={(_row, index) => index}>{(row, index) => <View class={`${PANEL_CARD} gap-3 p-3`}>
      <SettingsRow>
        <Text class="flex-1 text-sm font-medium text-foreground">{t(`Model Override #${index() + 1}`, `模型覆盖 ${index() + 1}`)}</Text>
        <SettingsButton label={t("Remove", "移除")} accessibilityLabel={t(`Remove model override ${index() + 1}`, `移除模型覆盖 ${index() + 1}`)}
          disabled={props.disabled} onPress={() => props.change(props.rows.filter((_row, position) => position !== index()))} />
      </SettingsRow>
      <ModelSettingsField title={t("Model ID", "模型 ID")} value={row().id} disabled={props.disabled}
        onChange={({ value }) => update(index(), { id: value })} />
      <ModelSettingsField title={t("Display Name", "显示名称")} value={row().name ?? ""} disabled={props.disabled}
        onChange={({ value }) => update(index(), { name: value })} />
      <ModelSettingsField title={t("Model Base URL", "模型基础地址")} value={row().base_url ?? ""} disabled={props.disabled}
        onChange={({ value }) => update(index(), { base_url: value })} />
      <Each of={limits} key={(field) => field[0]}>{(field) => <ModelSettingsField title={t(field()[1], field()[2])}
        value={String(row()[field()[0]] ?? "")} disabled={props.disabled}
        onChange={({ value }) => update(index(), { [field()[0]]: value })} />}</Each>
      <SettingsRow>
        <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={row().reasoning ?? false}
          disabled={props.disabled} onChange={({ checked }) => update(index(), { reasoning: checked })}>
          <Text>{t("Reasoning", "推理")}</Text>
        </Checkbox>
        <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={row().input?.text ?? true}
          disabled={props.disabled} onChange={({ checked }) => update(index(), { input: { text: checked, image: row().input?.image ?? false } })}>
          <Text>{t("Text Input", "文本输入")}</Text>
        </Checkbox>
        <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} checked={row().input?.image ?? false}
          disabled={props.disabled} onChange={({ checked }) => update(index(), { input: { text: row().input?.text ?? true, image: checked } })}>
          <Text>{t("Image Input", "图像输入")}</Text>
        </Checkbox>
      </SettingsRow>
      <Each of={costs} key={(field) => field[0]}>{(field) => <ModelSettingsField title={t(field()[1], field()[2])}
        value={String(row().cost?.[field()[0]] ?? "")} disabled={props.disabled}
        onChange={({ value }) => update(index(), { cost: { ...row().cost, [field()[0]]: value } })} />}</Each>
    </View>}</Each>
    <SettingsButton label={t("Add Model Override", "添加模型覆盖")} class="self-start" disabled={props.disabled}
      onPress={() => props.change([...props.rows, { id: "" }])} />
  </View>;
}
