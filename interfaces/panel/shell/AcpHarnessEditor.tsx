import { type Translator, MessageError } from "../i18n";
import { computed, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelDisclosure, PanelInput, PanelRow, PanelSection, PanelStatus, PanelSwitch } from "../ui";

export type HarnessMode = "oneshot" | "native_acp";
export type HarnessConfig = {
  display_name?: string;
  executable?: string;
  args?: string[];
  default_mode?: HarnessMode;
  output_format?: { type: "plain_text" } | { type: "json"; field: string };
  env?: Record<string, string>;
  cwd?: string;
  timeout_seconds?: number;
  enabled?: boolean;
};
export type Harness = {
  id: string;
  display_name: string;
  executable?: string;
  available: boolean;
  enabled: boolean;
  preset?: string | null;
  config: HarnessConfig;
};
type EnvField = { id: number; name: string; value: string };
export type HarnessDraft = {
  harness: Harness | null;
  id: string;
  config: HarnessConfig;
  args: string[];
  timeout: string;
  env: EnvField[];
};

export function harnessDraft(harness: Harness | null): HarnessDraft {
  const config: HarnessConfig = harness?.config ?? {
    enabled: true, default_mode: "oneshot", output_format: { type: "plain_text" },
  };
  return {
    harness, id: harness?.id ?? "", config,
    args: config.args ?? [],
    timeout: String(config.timeout_seconds ?? 300),
    env: Object.entries(config.env ?? {}).map(([name, value], id) => ({ id, name, value })),
  };
}

export function encodeHarness(draft: HarnessDraft, t: Translator): HarnessConfig {
  const original = draft.harness?.config;
  const timeoutChanged = !original || draft.timeout !== String(original.timeout_seconds ?? 300);
  const timeout = Number(draft.timeout);
  if (!original && !/^[a-z0-9][a-z0-9-]*$/.test(draft.id.trim())) {
    throw new MessageError(t, { key: "gateway.panel.use_lowercase_letters_numbers_and_hyphens_in_the_harness_id", args: undefined });
  }
  if (!original && !draft.config.executable?.trim()) throw new MessageError(t, { key: "gateway.panel.enter_an_executable", args: undefined });
  if (timeoutChanged && (!Number.isSafeInteger(timeout) || timeout < 1)) {
    throw new MessageError(t, { key: "gateway.panel.enter_a_positive_timeout_in_seconds", args: undefined });
  }
  const originalEnv = Object.entries(original?.env ?? {});
  const envChanged = !original || draft.env.length !== originalEnv.length ||
    draft.env.some((field, index) => field.name !== originalEnv[index][0] || field.value !== originalEnv[index][1]);
  const env = new Map<string, string>();
  if (envChanged) for (const { name, value } of draft.env) {
    if (!name && !value) continue;
    if (!name || name.includes("=") || name.includes("\0") || value.includes("\0") || env.has(name)) {
      throw new MessageError(t, { key: "gateway.panel.enter_a_valid_unique_name_for_each_environment_variable", args: undefined });
    }
    env.set(name, value);
  }
  const output = draft.config.output_format;
  if (draft.config.default_mode !== "native_acp" && output?.type === "json" && !output.field.trim() &&
      (output !== original?.output_format || draft.config.default_mode !== original.default_mode)) {
    throw new MessageError(t, { key: "gateway.panel.enter_the_json_result_field", args: undefined });
  }
  return {
    ...draft.config,
    enabled: draft.harness?.enabled ?? true,
    cwd: draft.config.cwd === original?.cwd ? original?.cwd : draft.config.cwd || undefined,
    args: draft.args === original?.args ? original?.args : draft.args,
    env: envChanged ? Object.fromEntries(env) : original?.env,
    timeout_seconds: timeoutChanged ? timeout : original?.timeout_seconds,
  };
}

export function AcpSwitch(props: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return <PanelSwitch class="self-start" label={props.label} checked={props.checked} disabled={props.disabled}
    change={props.onChange} />;
}

function AcpField(props: {
  label: string;
  value: string;
  disabled?: boolean;
  multiline?: boolean;
  placeholder?: string;
  onChange: (value: string) => void;
}) {
  return <View class="min-w-0 gap-1">
    <Text class="text-sm font-medium text-foreground">{props.label}</Text>
    <PanelInput accessibilityLabel={props.label} placeholder={props.placeholder}
      value={props.value} disabled={props.disabled} multiline={props.multiline} autoCorrect={false}
      autoComplete="off" onChange={({ value }) => props.onChange(value)} />
  </View>;
}

export function AcpHarnessEditor(props: {
  t: Translator;
  draft: () => HarnessDraft;
  disabled: () => boolean;
  probing: () => boolean;
  preset: () => boolean;
  probe: () => { success: boolean; message: string; duration_ms?: number } | null;
  onChange: (draft: HarnessDraft) => void;
  onSave: () => void;
  onToggle: (enabled: boolean) => void;
  onTest: () => void;
  onDelete: () => void;
  onCancel: () => void;
}) {
  const t = props.t;
  const d = props.draft;
  const disabled = props.disabled;
  const confirm = signal(false);
  const native = computed(() => d().config.default_mode === "native_acp");
  const json = computed(() => d().config.output_format?.type === "json");
  const patchConfig = (patch: Partial<HarnessConfig>) => props.onChange({ ...d(), config: { ...d().config, ...patch } });
  const changeEnv = (id: number, patch: Partial<EnvField>) => props.onChange({
    ...d(), env: d().env.map(field => field.id === id ? { ...field, ...patch } : field),
  });
  const addEnv = () => props.onChange({
    ...d(), env: [...d().env, { id: (d().env.at(-1)?.id ?? -1) + 1, name: "", value: "" }],
  });

  return <View class="gap-4">
    <View class="gap-1">
      <Text role="header" class="text-lg font-semibold text-foreground">{d().harness?.display_name || t("gateway.panel.add_custom_cli")}</Text>
      <If when={d().harness}><Text class="font-mono text-xs text-muted-foreground">{d().id}</Text></If>
    </View>
    <If when={d().harness}>
      <AcpSwitch label={t("gateway.panel.enable_harness")} checked={d().harness?.enabled ?? false}
        disabled={disabled()} onChange={props.onToggle} />
    </If>
    <If when={!d().harness}>
      <AcpField label={t("gateway.panel.harness_id")} value={d().id} disabled={disabled()}
        placeholder={t("gateway.panel.my_cli")} onChange={id => props.onChange({ ...d(), id })} />
    </If>
    <AcpField label={t("gateway.panel.display_name")} value={d().config.display_name ?? ""} disabled={disabled()}
      onChange={display_name => patchConfig({ display_name })} />
    <AcpField label={t("gateway.panel.executable")} value={d().config.executable ?? ""} disabled={disabled()}
      onChange={executable => patchConfig({ executable })} />
    <View class="gap-1">
      <Text class="text-sm font-medium text-foreground">{t("gateway.panel.execution_mode")}</Text>
      <PanelRow>
        <PanelAction tone={native() ? "neutral" : "primary"} selected={!native()} accessibilityState={{ selected: !native() }}
          disabled={disabled()} onPress={() => patchConfig({ default_mode: "oneshot" })} label={t("gateway.panel.oneshot")} />
        <PanelAction tone={native() ? "primary" : "neutral"} selected={native()} accessibilityState={{ selected: native() }}
          disabled={disabled()} onPress={() => patchConfig({ default_mode: "native_acp" })} label={t("gateway.panel.native_acp")} />
      </PanelRow>
    </View>
    <AcpField label={t("gateway.panel.timeout_in_seconds")} value={d().timeout} disabled={disabled()}
      onChange={timeout => props.onChange({ ...d(), timeout })} />
    <PanelDisclosure title={t("gateway.panel.advanced_settings")} persistKey="acp-harness-advanced">
      <View class="gap-3">
        <View class="gap-2">
          <Text class="text-sm font-medium text-foreground">{t("gateway.panel.arguments")}</Text>
          <Each of={d().args.map((value, index) => ({ value, index }))} key={item => item.index}>
            {item => <View class="gap-2">
              <AcpField label={t("gateway.panel.argument_value1", { value1: String(item().index + 1) })} value={item().value}
                disabled={disabled()} multiline onChange={value => props.onChange({ ...d(),
                  args: d().args.map((arg, index) => index === item().index ? value : arg) })} />
              <PanelAction tone="quiet" class="self-start" disabled={disabled()} label={t("gateway.panel.remove_argument")}
                onPress={() => props.onChange({ ...d(), args: d().args.filter((_arg, index) => index !== item().index) })} />
            </View>}
          </Each>
          <PanelAction class="self-start" disabled={disabled()} label={t("gateway.panel.add_argument")}
            onPress={() => props.onChange({ ...d(), args: [...d().args, ""] })} />
        </View>
        <If when={!native()}>
          <AcpSwitch label={t("gateway.panel.read_result_from_json_output")} checked={json()}
            disabled={disabled()} onChange={checked => patchConfig({ output_format: checked ? { type: "json", field: "" } : { type: "plain_text" } })} />
          <If when={json()}>
            <AcpField label={t("gateway.panel.json_result_field")}
              value={(d().config.output_format as { field?: string }).field ?? ""} disabled={disabled()}
              onChange={field => patchConfig({ output_format: { type: "json", field } })} />
          </If>
        </If>
        <AcpField label={t("gateway.panel.working_directory")} value={d().config.cwd ?? ""} disabled={disabled()}
          onChange={cwd => patchConfig({ cwd })} />
        <View class="gap-2">
          <Text class="text-sm font-medium text-foreground">{t("gateway.panel.environment_variables")}</Text>
          <Each of={d().env} key={field => field.id}>
            {(field, index) => <PanelSection>
              <AcpField label={t("gateway.panel.variable_name_index", { index: String(index() + 1) })} value={field().name}
                disabled={disabled()} onChange={name => changeEnv(field().id, { name })} />
              <AcpField label={t("gateway.panel.variable_value_index", { index: String(index() + 1) })} value={field().value}
                disabled={disabled()} onChange={value => changeEnv(field().id, { value })} />
              <PanelAction tone="quiet" class="self-start" disabled={disabled()} label={t("gateway.panel.remove_variable")}
                onPress={() => props.onChange({ ...d(), env: d().env.filter(item => item.id !== field().id) })} />
            </PanelSection>}
          </Each>
          <PanelAction class="self-start" disabled={disabled()} onPress={addEnv}
            label={t("gateway.panel.add_environment_variable")} />
        </View>
      </View>
    </PanelDisclosure>
    <PanelRow>
      <PanelAction tone="primary" disabled={disabled()} onPress={props.onSave} label={t("gateway.panel.save_acp_harness")} />
      <If when={d().harness}>
        <PanelAction disabled={disabled() || !d().harness?.enabled} onPress={props.onTest} busy={props.probing()}
          label={props.probing() ? t("gateway.panel.checking") : t("gateway.panel.check_availability")} />
        <If when={!props.preset()}>
          <PanelAction tone="danger" disabled={disabled()} onPress={() => confirm.set(true)} label={t("gateway.panel.remove_acp_harness")} />
        </If>
      </If>
      <If when={!d().harness}>
        <PanelAction tone="quiet" disabled={disabled()} onPress={props.onCancel} label={t("common.cancel")} />
      </If>
    </PanelRow>
    <If when={props.probe()}>{result => <PanelStatus error={!result().success} message={[
      result().success ? t("gateway.panel.harness_available") : t("gateway.panel.harness_unavailable"),
      result().duration_ms === undefined ? "" : ` · ${result().duration_ms} ms`,
      ` · ${result().message}`,
    ].join("")} />}</If>
    <If when={confirm()}>
      <PanelDialog title={t("gateway.panel.confirm_remove_id", { id: String(d().id) })}
        confirm={{ label: t("gateway.panel.confirm_removal"), tone: "danger", disabled: disabled(),
          run: () => { confirm.set(false); props.onDelete(); } }}
        cancel={{ label: t("gateway.panel.cancel_removal"), run: () => confirm.set(false) }} />
    </If>
  </View>;
}
