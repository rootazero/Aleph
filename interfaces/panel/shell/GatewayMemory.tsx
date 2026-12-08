import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";
import { MemoryDiagnostics } from "./MemoryDiagnostics";
import { modelSettingsButton, modelSettingsCheck, modelSettingsIndicator, modelSettingsInput, modelSettingsSave } from "./ModelSettingsLayout";
import {
  formatMemoryValue, matchesMemoryValues, memoryPatch, memorySections, readMemoryValues,
  type MemoryDraft, type MemoryField, type MemoryValues,
} from "./memorySettings";
import { RpcError, type PanelSdk } from "./sdk";
import { SettingsGroup } from "./SettingsControls";

const sections = memorySections.map((section) => ({
  ...section,
  rows: section.fields.filter((_, index) => index % 2 === 0).map((_, index) => section.fields.slice(index * 2, index * 2 + 2)),
}));

export function GatewayMemory(props: {
  sdk: PanelSdk;
  chinese: () => boolean;
  fontFactor: () => number;
  capabilityModel: CapabilitySettingsModel | null;
}) {
  const saved = signal<MemoryValues | null>(null);
  const draft = signal<MemoryDraft>({});
  const busy = signal(false);
  const verifying = signal<MemoryValues | null>(null);
  const message = signal("");
  const failure = signal("");
  const width = signal(0);
  const wide = () => width() >= 620 * Math.max(1, props.fontFactor());
  const language = () => props.chinese() ? 1 : 0;
  const text = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const dirty = () => Object.keys(draft()).length > 0;
  let disposed = false;
  let refreshPending = false;
  const active = () => !disposed && props.sdk.active();

  async function readSettings() {
    const result = readMemoryValues(await props.sdk.invoke("memory_config.get"));
    if (!result) throw new Error(text("The Gateway returned unreadable memory settings.", "网关返回的记忆设置无法读取。"));
    return result;
  }

  async function run(operation: () => Promise<void>, background = false) {
    if (busy() || !active()) return;
    busy.set(true);
    failure.set("");
    if (!background) message.set("");
    try {
      await operation();
    } catch (error) {
      if (!active()) return;
      if (verifying()) {
        failure.set(text("The Gateway accepted the save, but its values could not be read back.", "网关已接受保存，但无法读回设置。"));
      } else {
        failure.set(error instanceof RpcError && error.code === -32000
          ? text("Memory settings require administrator permission.", "记忆设置需要管理员权限。")
          : error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (active()) {
        busy.set(false);
        if (refreshPending && !dirty() && !verifying()) void refresh(true);
      }
    }
  }

  function refresh(background = false) {
    refreshPending = false;
    return run(async () => {
      const result = await readSettings();
      if (active()) saved.set(result);
    }, background);
  }

  async function verify(changed: MemoryValues) {
    refreshPending = false;
    const result = await readSettings();
    if (!active()) return;
    saved.set(result);
    verifying.set(null);
    if (!matchesMemoryValues(result, changed)) {
      failure.set(text("Saved values changed on the Gateway. Review your edits and save again.", "网关中的保存值已发生变化。请检查编辑内容后重新保存。"));
      return;
    }
    draft.set({});
    message.set(text("Memory settings saved.", "记忆设置已保存。"));
  }

  async function save() {
    const current = saved();
    if (!current || verifying()) return;
    const { changed, params } = memoryPatch(current, draft(), props.chinese());
    if (!Object.keys(changed).length) {
      draft.set({});
      return;
    }
    const receipt = await props.sdk.invoke("memory_config.update", params) as { success?: boolean } | null;
    if (!active()) return;
    if (receipt?.success !== true) throw new Error(text("The Gateway did not confirm the save.", "网关未确认保存。"));
    verifying.set(changed);
    await verify(changed);
  }

  function invalidateSettings() {
    refreshPending = true;
    if (active() && !busy() && !dirty() && !verifying()) void refresh(true);
  }

  const unsubscribe = props.sdk.on("config.changed", invalidateSettings);
  const unsubscribeStale = props.sdk.on("connection.stale", invalidateSettings);
  cleanup(() => {
    disposed = true;
    unsubscribe();
    unsubscribeStale();
  });
  void refresh();

  function value(field: MemoryField) {
    const current = saved();
    return draft()[field.path] ?? (current ? formatMemoryValue(field, current[field.path]) : "");
  }

  function edit(field: MemoryField, value: boolean | string) {
    const current = saved();
    if (!current || busy() || verifying() || !active()) return;
    const next = { ...draft() };
    if (value === formatMemoryValue(field, current[field.path])) delete next[field.path];
    else next[field.path] = value;
    draft.set(next);
    message.set("");
    failure.set("");
    if (refreshPending && !dirty()) void refresh(true);
  }

  function control(field: MemoryField) {
    const label = () => field.label[language()];
    const disabled = () => busy() || verifying() !== null;
    return (
      <View class="min-w-0 flex-1 gap-1">
        {field.kind === "boolean" ? (
          <Checkbox class={modelSettingsCheck} indicatorClass={modelSettingsIndicator} accessibilityLabel={label()}
            checked={value(field) === true} disabled={disabled()} onChange={({ checked }) => edit(field, checked)}>
            <Text>{label()}</Text>
          </Checkbox>
        ) : (
          <>
            <Text class="text-foreground">{label()}</Text>
            <Input class={modelSettingsInput} accessibilityLabel={label()} value={String(value(field))} disabled={disabled()}
              onChange={({ value }) => edit(field, value)} />
          </>
        )}
      </View>
    );
  }

  return (
    <View class="gap-4" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <SettingsGroup title={text("Basic Settings", "基础设置")} gap="gap-3">
        <If when={props.capabilityModel}>
          {(model) => <>
            <CapabilityActivation model={model()} kinds={["memory"]} chinese={props.chinese} />
            <Text class="text-muted-foreground">{text(
              "This is the default for conversations that follow Gateway settings. Saved conversation overrides still apply.",
              "这是跟随网关设置的会话所用的默认值。已保存的会话设置仍然生效。",
            )}</Text>
          </>}
        </If>
        <View class="gap-1">
          <Text class="text-muted-foreground">{text("Storage backend", "存储后端")}</Text>
          <Text class="text-foreground">sqlite-vec</Text>
        </View>
      </SettingsGroup>
      <If when={saved() !== null} else={
        <If when={busy()}><Text accessibilityLiveRegion="polite">{text("Loading memory settings…", "正在加载记忆设置…")}</Text></If>
      }>
        <Each of={sections} key={(section) => section.title[0]}>
          {(section) => (
            <SettingsGroup title={section().title[language()]} gap="gap-3">
              <Text class="text-muted-foreground">{section().description[language()]}</Text>
              <Each of={section().rows} key={(row) => row[0].path}>
                {(row) => (
                  <View class={wide() ? "flex-row gap-4" : "gap-3"}>
                    {control(row()[0])}
                    <If when={row()[1]} else={<If when={wide()}><View class="flex-1" /></If>}>
                      {(field) => control(field())}
                    </If>
                  </View>
                )}
              </Each>
            </SettingsGroup>
          )}
        </Each>
        <View class="gap-2">
          <Text class="text-muted-foreground">{text("Restart the Gateway to apply saved settings that are read at startup.", "部分设置在启动时读取，保存后需重启网关才能生效。")}</Text>
          <If when={verifying()} else={
            <Button class={`${modelSettingsSave} self-start`} disabled={busy() || !dirty()} onPress={() => void run(save)}>
              <Text class="text-primary-foreground">{text("Save memory settings", "保存记忆设置")}</Text>
            </Button>
          }>
            {(changed) => <Button class={`${modelSettingsButton} self-start`} disabled={busy()} onPress={() => void run(() => verify(changed()))}>
              <Text>{text("Retry saved settings readback", "重试读回已保存设置")}</Text>
            </Button>}
          </If>
        </View>
      </If>
      <If when={failure()}>
        <View class="gap-2">
          <Text class="text-destructive" accessibilityLiveRegion="polite">{failure()}</Text>
          <If when={!saved()}>
            <Button disabled={busy()} onPress={() => void refresh()}><Text>{text("Retry memory settings", "重试加载记忆设置")}</Text></Button>
          </If>
        </View>
      </If>
      <If when={message()}><Text accessibilityLiveRegion="polite">{message()}</Text></If>
      <MemoryDiagnostics sdk={props.sdk} chinese={props.chinese} />
    </View>
  );
}
