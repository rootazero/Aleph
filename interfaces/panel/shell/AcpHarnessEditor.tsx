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
export type AcpLabel = (english: string, chinese: string) => string;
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

export function encodeHarness(draft: HarnessDraft, t: AcpLabel): HarnessConfig {
  const original = draft.harness?.config;
  const timeoutChanged = !original || draft.timeout !== String(original.timeout_seconds ?? 300);
  const timeout = Number(draft.timeout);
  if (!original && !/^[a-z0-9][a-z0-9-]*$/.test(draft.id.trim())) {
    throw new Error(t("Use lowercase letters, numbers and hyphens in the harness ID.", "适配器标识只能使用小写字母、数字和连字符，且不能以连字符开头。"));
  }
  if (!original && !draft.config.executable?.trim()) throw new Error(t("Enter an executable.", "请输入可执行文件。"));
  if (timeoutChanged && (!Number.isSafeInteger(timeout) || timeout < 1)) {
    throw new Error(t("Enter a positive timeout in seconds.", "请输入正整数秒数。"));
  }
  const originalEnv = Object.entries(original?.env ?? {});
  const envChanged = !original || draft.env.length !== originalEnv.length ||
    draft.env.some((field, index) => field.name !== originalEnv[index][0] || field.value !== originalEnv[index][1]);
  const env = new Map<string, string>();
  if (envChanged) for (const { name, value } of draft.env) {
    if (!name && !value) continue;
    if (!name || name.includes("=") || name.includes("\0") || value.includes("\0") || env.has(name)) {
      throw new Error(t("Enter a valid, unique name for each environment variable.", "请为每个环境变量输入有效且唯一的名称。"));
    }
    env.set(name, value);
  }
  const output = draft.config.output_format;
  if (draft.config.default_mode !== "native_acp" && output?.type === "json" && !output.field.trim() &&
      (output !== original?.output_format || draft.config.default_mode !== original.default_mode)) {
    throw new Error(t("Enter the JSON result field.", "请输入 JSON 结果字段。"));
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
  t: AcpLabel;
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
      <Text role="header" class="text-lg font-semibold text-foreground">{d().harness?.display_name || t("Add Custom CLI", "添加自定义 CLI")}</Text>
      <If when={d().harness}><Text class="font-mono text-xs text-muted-foreground">{d().id}</Text></If>
    </View>
    <If when={d().harness}>
      <AcpSwitch label={t("Enable harness", "启用适配器")} checked={d().harness?.enabled ?? false}
        disabled={disabled()} onChange={props.onToggle} />
    </If>
    <If when={!d().harness}>
      <AcpField label={t("Harness ID", "适配器标识")} value={d().id} disabled={disabled()}
        placeholder="my-cli" onChange={id => props.onChange({ ...d(), id })} />
    </If>
    <AcpField label={t("Display name", "显示名称")} value={d().config.display_name ?? ""} disabled={disabled()}
      onChange={display_name => patchConfig({ display_name })} />
    <AcpField label={t("Executable", "可执行文件")} value={d().config.executable ?? ""} disabled={disabled()}
      onChange={executable => patchConfig({ executable })} />
    <View class="gap-1">
      <Text class="text-sm font-medium text-foreground">{t("Execution mode", "执行模式")}</Text>
      <PanelRow>
        <PanelAction tone={native() ? "neutral" : "primary"} selected={!native()} accessibilityState={{ selected: !native() }}
          disabled={disabled()} onPress={() => patchConfig({ default_mode: "oneshot" })} label={t("Oneshot", "单次执行")} />
        <PanelAction tone={native() ? "primary" : "neutral"} selected={native()} accessibilityState={{ selected: native() }}
          disabled={disabled()} onPress={() => patchConfig({ default_mode: "native_acp" })} label={t("Native ACP", "原生 ACP")} />
      </PanelRow>
    </View>
    <AcpField label={t("Timeout in seconds", "超时（秒）")} value={d().timeout} disabled={disabled()}
      onChange={timeout => props.onChange({ ...d(), timeout })} />
    <PanelDisclosure title={t("Advanced settings", "高级设置")} persistKey="acp-harness-advanced">
      <View class="gap-3">
        <View class="gap-2">
          <Text class="text-sm font-medium text-foreground">{t("Arguments", "命令参数")}</Text>
          <Each of={d().args.map((value, index) => ({ value, index }))} key={item => item.index}>
            {item => <View class="gap-2">
              <AcpField label={t(`Argument ${item().index + 1}`, `参数 ${item().index + 1}`)} value={item().value}
                disabled={disabled()} multiline onChange={value => props.onChange({ ...d(),
                  args: d().args.map((arg, index) => index === item().index ? value : arg) })} />
              <PanelAction tone="quiet" class="self-start" disabled={disabled()} label={t("Remove argument", "删除参数")}
                onPress={() => props.onChange({ ...d(), args: d().args.filter((_arg, index) => index !== item().index) })} />
            </View>}
          </Each>
          <PanelAction class="self-start" disabled={disabled()} label={t("Add argument", "添加参数")}
            onPress={() => props.onChange({ ...d(), args: [...d().args, ""] })} />
        </View>
        <If when={!native()}>
          <AcpSwitch label={t("Read result from JSON output", "从 JSON 输出读取结果")} checked={json()}
            disabled={disabled()} onChange={checked => patchConfig({ output_format: checked ? { type: "json", field: "" } : { type: "plain_text" } })} />
          <If when={json()}>
            <AcpField label={t("JSON result field", "JSON 结果字段")}
              value={(d().config.output_format as { field?: string }).field ?? ""} disabled={disabled()}
              onChange={field => patchConfig({ output_format: { type: "json", field } })} />
          </If>
        </If>
        <AcpField label={t("Working directory", "工作目录")} value={d().config.cwd ?? ""} disabled={disabled()}
          onChange={cwd => patchConfig({ cwd })} />
        <View class="gap-2">
          <Text class="text-sm font-medium text-foreground">{t("Environment variables", "环境变量")}</Text>
          <Each of={d().env} key={field => field.id}>
            {(field, index) => <PanelSection>
              <AcpField label={t(`Variable name ${index() + 1}`, `变量名 ${index() + 1}`)} value={field().name}
                disabled={disabled()} onChange={name => changeEnv(field().id, { name })} />
              <AcpField label={t(`Variable value ${index() + 1}`, `变量值 ${index() + 1}`)} value={field().value}
                disabled={disabled()} onChange={value => changeEnv(field().id, { value })} />
              <PanelAction tone="quiet" class="self-start" disabled={disabled()} label={t("Remove variable", "删除变量")}
                onPress={() => props.onChange({ ...d(), env: d().env.filter(item => item.id !== field().id) })} />
            </PanelSection>}
          </Each>
          <PanelAction class="self-start" disabled={disabled()} onPress={addEnv}
            label={t("Add environment variable", "添加环境变量")} />
        </View>
      </View>
    </PanelDisclosure>
    <PanelRow>
      <PanelAction tone="primary" disabled={disabled()} onPress={props.onSave} label={t("Save ACP harness", "保存 ACP 适配器")} />
      <If when={d().harness}>
        <PanelAction disabled={disabled() || !d().harness?.enabled} onPress={props.onTest} busy={props.probing()}
          label={props.probing() ? t("Checking…", "正在检查…") : t("Check Availability", "检查可用性")} />
        <If when={!props.preset()}>
          <PanelAction tone="danger" disabled={disabled()} onPress={() => confirm.set(true)} label={t("Remove ACP harness", "删除 ACP 适配器")} />
        </If>
      </If>
      <If when={!d().harness}>
        <PanelAction tone="quiet" disabled={disabled()} onPress={props.onCancel} label={t("Cancel", "取消")} />
      </If>
    </PanelRow>
    <If when={props.probe()}>{result => <PanelStatus error={!result().success} message={[
      result().success ? t("Harness available", "适配器可用") : t("Harness unavailable", "适配器不可用"),
      result().duration_ms === undefined ? "" : ` · ${result().duration_ms} ms`,
      ` · ${result().message}`,
    ].join("")} />}</If>
    <If when={confirm()}>
      <PanelDialog title={t(`Remove ${d().id}?`, `删除 ${d().id}？`)}
        confirm={{ label: t("Confirm removal", "确认删除"), tone: "danger", disabled: disabled(),
          run: () => { confirm.set(false); props.onDelete(); } }}
        cancel={{ label: t("Cancel removal", "取消删除"), run: () => confirm.set(false) }} />
    </If>
  </View>;
}
