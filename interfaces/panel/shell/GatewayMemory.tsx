import { messageSignal, MessageError, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelInput, PanelSection, PanelStatus } from "../ui";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";
import { MemoryDiagnostics } from "./MemoryDiagnostics";
import {
  MemoryValidationError, formatMemoryValue, matchesMemoryValues, memoryPatch, memorySections, readMemoryValues,
  type MemoryDraft, type MemoryField, type MemoryValues,
} from "./memorySettings";
import { RpcError, type PanelSdk } from "./sdk";

const sections = memorySections.map((section) => ({
  ...section,
  rows: section.fields.filter((_, index) => index % 2 === 0).map((_, index) => section.fields.slice(index * 2, index * 2 + 2)),
}));

export function GatewayMemory(props: {
  sdk: PanelSdk;
  t: Translator; chinese: () => boolean;
  fontFactor: () => number;
  capabilityModel: CapabilitySettingsModel | null;
}) {
  const saved = signal<MemoryValues | null>(null);
  const draft = signal<MemoryDraft>({});
  const busy = signal(false);
  const verifying = signal<MemoryValues | null>(null);
  const message = messageSignal(props.t);
  const failure = messageSignal(props.t);
  const validation = signal<MemoryValidationError | null>(null);
  const width = signal(0);
  const wide = () => width() >= 620 * Math.max(1, props.fontFactor());
  const dirty = () => Object.keys(draft()).length > 0;
  let disposed = false;
  let refreshPending = false;
  const active = () => !disposed && props.sdk.active();

  async function readSettings() {
    const result = readMemoryValues(await props.sdk.invoke("memory_config.get"));
    if (!result) throw new MessageError(props.t, { key: "memory.panel.gateway_the_gateway_returned_unreadable_memory_settings", args: undefined });
    return result;
  }

  async function run(operation: () => Promise<void>, background = false) {
    if (busy() || !active()) return;
    busy.set(true);
    failure.set("");
    validation.set(null);
    if (!background) message.set("");
    try {
      await operation();
    } catch (error) {
      if (!active()) return;
      if (error instanceof MemoryValidationError) {
        validation.set(error);
      } else if (verifying()) {
        failure.set({ key: "memory.panel.gateway_the_gateway_accepted_the_save_but_its", args: undefined });
      } else {
        failure.set(error instanceof RpcError && error.code === -32000
          ? { key: "memory.panel.gateway_memory_settings_require_administrator_permission", args: undefined }
          : error instanceof MessageError ? error.ref : error instanceof Error ? error.message : String(error));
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
      failure.set({ key: "memory.panel.gateway_saved_values_changed_on_the_gateway_review", args: undefined });
      return;
    }
    draft.set({});
    message.set({ key: "memory.panel.gateway_memory_settings_saved", args: undefined });
  }

  async function save() {
    const current = saved();
    if (!current || verifying()) return;
    const { changed, params } = memoryPatch(current, draft());
    if (!Object.keys(changed).length) {
      draft.set({});
      return;
    }
    const receipt = await props.sdk.invoke("memory_config.update", params) as { success?: boolean } | null;
    if (!active()) return;
    if (receipt?.success !== true) throw new MessageError(props.t, { key: "memory.panel.gateway_the_gateway_did_not_confirm_the_save", args: undefined });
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
    validation.set(null);
    if (refreshPending && !dirty()) void refresh(true);
  }

  function control(field: MemoryField) {
    const label = () => field.label(props.t);
    const disabled = () => busy() || verifying() !== null;
    return (
      <View class="min-w-0 flex-1 gap-1">
        {field.kind === "boolean" ? (
          <PanelCheck label={label()} checked={value(field) === true} disabled={disabled()}
            change={(checked) => edit(field, checked)} />
        ) : (
          <>
            <Text class="text-sm text-foreground">{label()}</Text>
            <PanelInput accessibilityLabel={label()} value={String(value(field))} disabled={disabled()}
              onChange={({ value }) => edit(field, value)} />
          </>
        )}
      </View>
    );
  }

  return (
    <View class="gap-4" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <PanelSection title={props.t("memory.panel.gateway_basic_settings")} gap="gap-3">
        <If when={props.capabilityModel}>
          {(model) => <>
            <CapabilityActivation model={model()} kinds={["memory"]} chinese={props.chinese} />
            <Text class="text-muted-foreground">{props.t("memory.panel.gateway_this_is_the_default_for_conversations_that")}</Text>
          </>}
        </If>
        <View class="gap-1">
          <Text class="text-muted-foreground">{props.t("memory.panel.gateway_storage_backend")}</Text>
          <Text class="text-foreground">{props.t("memory.panel.backend")}</Text>
        </View>
      </PanelSection>
      <If when={saved() !== null} else={
        <If when={busy()}><PanelStatus message={props.t("memory.panel.gateway_loading_memory_settings")} /></If>
      }>
        <Each of={sections} key={(section) => section.fields[0].path}>
          {(section) => (
            <PanelSection title={section().title(props.t)} gap="gap-3">
              <Text class="text-muted-foreground">{section().description(props.t)}</Text>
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
            </PanelSection>
          )}
        </Each>
        <View class="gap-2">
          <Text class="text-muted-foreground">{props.t("memory.panel.gateway_restart_the_gateway_to_apply_saved_settings")}</Text>
          <If when={verifying()} else={
            <PanelAction tone="primary" class="self-start" label={props.t("memory.panel.gateway_save_memory_settings")}
              disabled={busy() || !dirty()} onPress={() => void run(save)} />
          }>
            {(changed) => <PanelAction class="self-start" label={props.t("memory.panel.gateway_retry_saved_settings_readback")}
              disabled={busy()} onPress={() => void run(() => verify(changed()))} />}
          </If>
        </View>
      </If>
      <If when={validation()}>{issue => <PanelStatus error message={issue().describe(props.t)} />}</If>
      <If when={failure()}>
        <View class="gap-2">
          <PanelStatus error message={failure() ?? ""} />
          <If when={!saved()}>
            <PanelAction class="self-start" label={props.t("memory.panel.gateway_retry_memory_settings")} disabled={busy()} onPress={() => void refresh()} />
          </If>
        </View>
      </If>
      <If when={message()}>{(shown) => <PanelStatus message={shown()} />}</If>
      <MemoryDiagnostics sdk={props.sdk} t={props.t} />
    </View>
  );
}
