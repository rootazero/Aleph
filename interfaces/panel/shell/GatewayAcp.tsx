import { MessageError, messageSignal } from "../i18n";
import { cleanup, computed, effect, signal, Text, untracked, View } from "nsh";
import { PanelAction } from "../ui";
import { AcpHarnessEditor, AcpSwitch, encodeHarness, harnessDraft, type Harness, type HarnessDraft, type HarnessMode } from "./AcpHarnessEditor";
import { type CapabilitySettingsModel } from "./CapabilityActivation";
import {
  AddProviderRow, ModelSettingsLayout, ProviderDetailEmpty, ProviderDirectoryRow, ProviderSectionTitle,
  type ModelSettingsPresentation,
} from "./ModelSettingsLayout";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Preset = { id: string; display_name: string; executable: string; default_mode: HarnessMode };
type Probe = { success: boolean; message: string; duration_ms?: number };
type DirectoryRow = { id: string; title: string; executable: string; mode?: HarnessMode; preset: boolean; harness?: Harness };
const message = (error: unknown) => error instanceof MessageError ? error.ref : error instanceof Error ? error.message : String(error);
const hasCode = (error: unknown, code: number) => error instanceof RpcError && error.code === code;
const unknownWrite = (error: unknown) => !(error instanceof RpcError)
  || [HOST_UNAVAILABLE, -32603, -32010].includes(error.code);

export function GatewayAcp(props: ModelSettingsPresentation & {
  sdk: PanelSdk;
  capabilitySettings: CapabilitySettingsModel | null;
}) {
  const { t } = props;
  const capabilityModel = props.capabilitySettings;
  const activation = computed(() => capabilityModel?.items().find(item => item.id === "acp:native"));
  const runtime = computed(() => {
    const item = activation();
    if (item) return item.effective_enabled ? "running" : "stopped";
    if (capabilityModel?.loading()) return "loading";
    return !capabilityModel?.loadError() || capabilityModel.unsupported() ? "legacy" : "loading";
  });
  const legacyConfigured = signal<boolean | null>(null);
  const presets = signal<Preset[]>([]);
  const presetsReady = signal(false);
  const harnesses = signal<Harness[] | null>(null);
  const selected = signal<string | null>(null);
  const draft = signal<HarnessDraft | null>(null);
  const conflict = signal(false);
  let dirty = false;
  const loading = signal(false);
  const busy = signal(false);
  const uncertain = signal(false);
  const error = messageSignal(props.t);
  const readError = messageSignal(props.t);
  const metadataError = messageSignal(props.t);
  const notice = messageSignal(props.t);
  const probing = signal(false);
  const probe = signal<Probe | null>(null);
  let disposed = false;
  let refreshPending = false;
  let choseRow = false;

  const locked = () => busy() || loading() || uncertain() || conflict() || !!capabilityModel?.writing()
    || !!readError() || harnesses() === null;
  const directory = computed(() => {
    const live = new Map((harnesses() ?? []).map(harness => [harness.id, harness]));
    const rows: DirectoryRow[] = presets().map(preset => {
      const harness = live.get(preset.id);
      live.delete(preset.id);
      return { id: preset.id, title: harness?.display_name || preset.display_name,
        executable: harness?.executable || preset.executable, mode: harness?.config.default_mode ?? preset.default_mode,
        preset: true, harness };
    });
    for (const harness of live.values()) {
      rows.push({ id: harness.id, title: harness.display_name || harness.id,
        executable: harness.executable ?? harness.config.executable ?? "", mode: harness.config.default_mode,
        preset: !!harness.preset, harness });
    }
    return rows;
  });
  const selectedRow = computed(() => directory().find(row => row.id === selected()));
  const pendingRestart = computed(() => {
    const item = activation();
    if (item) return item.configured_enabled !== item.effective_enabled;
    const configured = legacyConfigured();
    return runtime() === "legacy" && configured !== null && !readError() && configured !== (harnesses() !== null);
  });

  function openRow(row?: DirectoryRow) {
    choseRow = true;
    selected.set(row?.id ?? null);
    draft.set(null);
    dirty = false;
    conflict.set(false);
    probe.set(null);
    error.set("");
    notice.set("");
    if (row?.harness) void reload(true);
  }

  function configSnapshot(config: Harness["config"]) {
    return JSON.stringify(config, (_key, value) => value && typeof value === "object" && !Array.isArray(value)
      ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]])) : value);
  }

  async function readHarness(id: string) {
    const canonical = await props.sdk.invoke("acp.get", { id }) as Harness;
    if (canonical?.id !== id || !canonical.config) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_acp_harness", args: undefined });
    return canonical;
  }

  async function readPresets() {
    try {
      const result = await props.sdk.invoke("acp.presets_meta") as Preset[];
      if (!Array.isArray(result)) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_preset_directory", args: undefined });
      if (!disposed) {
        presets.set(result);
        metadataError.set("");
      }
    } catch (failure) {
      if (!disposed) metadataError.set(hasCode(failure, -32601) ? "" : message(failure));
    } finally {
      if (!disposed) presetsReady.set(true);
    }
  }

  function flushRefresh() {
    if (refreshPending && !busy() && !loading()) {
      refreshPending = false;
      void reload();
    }
  }

  async function reload(detailOnly = false) {
    const state = runtime();
    if (disposed || state === "loading") return;
    if (busy() || loading()) {
      refreshPending = true;
      return;
    }
    loading.set(true);
    try {
      let configured = legacyConfigured();
      let rows = harnesses();
      if (!detailOnly) {
        if (state === "legacy") {
          const result = await props.sdk.invoke("config.get", { section: "acp" }) as { enabled?: boolean };
          if (typeof result?.enabled !== "boolean") throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_acp_configuration", args: undefined });
          configured = result.enabled;
        }
        rows = null;
        if (state !== "stopped") {
          try {
            rows = await props.sdk.invoke("acp.list") as Harness[];
            if (!Array.isArray(rows)) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_acp_harness_list", args: undefined });
          } catch (failure) {
            if (!hasCode(failure, -32099) && !(configured === false && hasCode(failure, -32601))) throw failure;
          }
        }
      }
      if (disposed || state !== runtime()) return;
      const current = draft();
      const selection = selected();
      const id = selection ?? (uncertain() && current ? current.id.trim() : null);
      if (id && rows?.some(row => row.id === id)) {
        const canonical = await readHarness(id);
        if (disposed || state !== runtime() || selection !== selected()) return;
        if (dirty && current?.harness && !uncertain()) {
          conflict.set(configSnapshot(current.harness.config) !== configSnapshot(canonical.config));
        } else {
          selected.set(id);
          draft.set(harnessDraft(canonical));
          dirty = false;
          conflict.set(false);
        }
      } else if (current?.harness) {
        if (dirty && !uncertain()) conflict.set(true);
        else draft.set(null);
      }
      harnesses.set(rows);
      legacyConfigured.set(configured);
      readError.set("");
      uncertain.set(false);
    } catch (failure) {
      if (!disposed) readError.set(message(failure));
    } finally {
      if (!disposed) {
        loading.set(false);
        flushRefresh();
      }
    }
  }

  function refresh() {
    error.set("");
    void readPresets();
    void capabilityModel?.refresh();
    void reload();
  }

  effect(() => {
    const state = runtime();
    if (state !== "loading") untracked(() => void reload());
  });
  effect(() => {
    if (!props.wide() || choseRow || loading() || !presetsReady()) return;
    const row = directory().find(row => row.harness);
    if (row) untracked(() => openRow(row));
  });
  const offStale = props.sdk.on("connection.stale", refresh);
  const offConfig = props.sdk.on("config.changed", event => {
    if ((event.data as { section?: string } | null)?.section === "acp") void reload();
  });
  cleanup(() => {
    disposed = true;
    offStale();
    offConfig();
  });
  void readPresets();

  async function run(action: () => Promise<void>) {
    if (busy() || disposed) return;
    busy.set(true);
    error.set("");
    notice.set("");
    try {
      await action();
    } catch (failure) {
      if (!disposed) error.set(message(failure));
    } finally {
      if (!disposed) {
        busy.set(false);
        flushRefresh();
      }
    }
  }

  async function write(method: string, params: Record<string, unknown>) {
    try {
      return await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    } catch (failure) {
      if (!disposed && unknownWrite(failure)) uncertain.set(true);
      throw failure;
    }
  }

  function save() {
    const current = draft();
    if (!current || locked()) return;
    void run(async () => {
      const config = encodeHarness(current, t);
      const id = current.harness?.id ?? current.id.trim();
      if (current.harness) {
        const canonical = await readHarness(id);
        if (disposed) return;
        if (configSnapshot(current.harness.config) !== configSnapshot(canonical.config)) {
          conflict.set(true);
          return;
        }
      }
      const result = await write(current.harness ? "acp.update" : "acp.create", { id, config }) as Harness;
      if (disposed) return;
      if (result?.id !== id || !result.config) {
        uncertain.set(true);
        throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_save_result", args: undefined });
      }
      selected.set(id);
      draft.set(harnessDraft(result));
      dirty = false;
      probe.set(null);
      notice.set({ key: "gateway.panel.harness_saved", args: undefined });
      refreshPending = true;
    });
  }

  function toggle(enabled: boolean) {
    const current = draft();
    const harness = current?.harness;
    if (!current || !harness || locked()) return;
    void run(async () => {
      await write("acp.set_enabled", { id: harness.id, enabled });
      if (disposed) return;
      draft.set({ ...current, harness: { ...harness, enabled, config: { ...harness.config, enabled } },
        config: { ...current.config, enabled } });
      probe.set(null);
      refreshPending = true;
    });
  }

  function testSaved() {
    const current = draft();
    if (!current?.harness?.enabled || locked()) return;
    void run(async () => {
      probing.set(true);
      probe.set(null);
      try {
        const result = await props.sdk.invoke("acp.test", { id: current.id, idempotency_key: newIdempotencyKey() }) as Probe;
        if (!disposed) probe.set(result);
      } finally {
        if (!disposed) probing.set(false);
      }
    });
  }

  function remove() {
    const current = draft();
    if (!current?.harness || current.harness.preset || selectedRow()?.preset || locked()) return;
    void run(async () => {
      await write("acp.delete", { id: current.id });
      if (disposed) return;
      openRow();
      notice.set({ key: "gateway.panel.harness_removed", args: undefined });
      refreshPending = true;
    });
  }

  function setActivation(enabled: boolean) {
    if (loading() || busy() || uncertain() || capabilityModel?.loading()) return;
    const item = activation();
    if (item && capabilityModel) {
      void capabilityModel.set(item, enabled);
    } else if (runtime() === "legacy") {
      void run(async () => {
        await write("config.patch", { path: "acp", patch: { enabled } });
        if (!disposed) refreshPending = true;
      });
    }
  }

  const activationControls = () => <View class="gap-2">
    <If when={activation() || legacyConfigured() !== null}>
      <AcpSwitch label={t("gateway.panel.enable_acp")} checked={activation()?.configured_enabled ?? legacyConfigured() ?? false}
        disabled={busy() || loading() || uncertain() || !!capabilityModel?.writing() || !!capabilityModel?.loading()
          || (activation() ? !activation()?.editable || !!capabilityModel?.loadError() : !!readError())}
        onChange={setActivation} />
    </If>
    <If when={pendingRestart()}>
      <Text class="text-sm text-muted-foreground">{(activation()?.effective_enabled ?? harnesses() !== null)
        ? t("gateway.panel.acp_is_still_running_restart_the_gateway_to_disable_it")
        : t("gateway.panel.acp_is_currently_stopped_restart_the_gateway_to_enable_it")}</Text>
    </If>
    <If when={capabilityModel?.notice()?.id === "acp:native" && (!pendingRestart() || capabilityModel?.notice()?.failed)}>
      <Text class="text-sm text-muted-foreground" accessibilityLiveRegion="polite">{capabilityModel?.notice()?.text(props.t)}</Text>
    </If>
    <If when={capabilityModel?.loadError() && !capabilityModel.unsupported()}>
      <Text class="text-sm text-destructive">{capabilityModel?.loadError()}</Text>
    </If>
  </View>;

  const modeLabel = (mode: HarnessMode | undefined) => mode === "native_acp"
    ? t("gateway.panel.native_acp") : t("gateway.panel.oneshot");
  const renderRows = (preset: boolean) => <Each of={directory().filter(row => row.preset === preset)} key={row => row.id}>
    {row => <ProviderDirectoryRow title={row().title} selected={selected() === row().id} disabled={busy() || loading() || uncertain()}
      subtitle={[row().executable, row().mode && modeLabel(row().mode), row().harness?.enabled
        ? row().harness?.available ? t("gateway.panel.available") : t("gateway.panel.unavailable")
        : t("gateway.panel.availability_not_checked")].filter(Boolean).join(" · ")}
      badge={!row().harness ? undefined : row().harness?.enabled ? t("gateway.panel.enabled") : t("gateway.panel.disabled")}
      onPress={() => openRow(row())} />}
  </Each>;

  const actions = () => <View class="gap-2">
    <If when={conflict()}><View class="gap-2">
      <Text class="text-sm text-destructive" accessibilityLiveRegion="polite">{t("gateway.panel.this_harness_changed_in_gateway_review_the_current_configuration_before")}</Text>
      <PanelAction class="self-start" disabled={busy() || loading()} onPress={() => openRow(selectedRow())}
        label={t("gateway.panel.discard_draft_and_load_current_configuration")} />
    </View></If>
    <If when={uncertain()}><Text class="text-sm text-destructive" accessibilityLiveRegion="polite">
      {t("gateway.panel.the_write_outcome_is_unknown_refresh_acp_settings_before_writing")}
    </Text></If>
    <If when={readError()}><Text class="text-sm text-destructive" accessibilityLiveRegion="polite">{readError()}</Text></If>
    <If when={error()}><Text class="text-sm text-destructive" accessibilityLiveRegion="polite">{error()}</Text></If>
    <If when={notice()}><Text class="text-sm text-muted-foreground" accessibilityLiveRegion="polite">{notice()}</Text></If>
  </View>;
  const refreshButton = () => <PanelAction class="self-start" disabled={busy() || loading()} onPress={refresh}
    label={t("gateway.panel.refresh_acp_settings")} />;

  return <ModelSettingsLayout t={props.t} wide={props.wide} page="acp"
    detailOpen={() => !!draft() || !!selectedRow()} onBack={() => openRow()} backDisabled={() => busy() || loading()} list={() => <>
      {activationControls()}
      {refreshButton()}
      <If when={!props.wide() || (!selectedRow() && !draft())}>{actions}</If>
      <If when={metadataError()}><Text class="text-sm text-destructive">{metadataError()}</Text></If>
      <If when={loading() || capabilityModel?.loading()}><Text class="text-sm text-muted-foreground">{t("gateway.panel.loading_acp_settings")}</Text></If>
      <If when={directory().some(row => row.preset)}>
        <View class="gap-2">
          <ProviderSectionTitle>{t("gateway.panel.preset_cli")}</ProviderSectionTitle>
          {renderRows(true)}
        </View>
      </If>
      <If when={harnesses() !== null}>
        <View class="gap-2">
          <ProviderSectionTitle>{t("gateway.panel.custom_cli")}</ProviderSectionTitle>
          {renderRows(false)}
          <AddProviderRow label={t("gateway.panel.add_custom_cli")} disabled={locked()} onPress={() => {
            openRow();
            draft.set(harnessDraft(null));
          }} />
        </View>
      </If>
    </>} detail={() => <>
      <If when={selectedRow() || draft()}>{actions}</If>
      <If when={!props.wide() && (uncertain() || readError())}>{refreshButton}</If>
      <Each of={draft() ? [draft()!] : []} key={item => item.harness ? `harness:${item.id}` : "new"}>
        {current => <AcpHarnessEditor t={t} draft={current} disabled={locked} probing={probing} probe={probe}
          preset={() => !!current().harness?.preset || !!selectedRow()?.preset} onChange={value => { dirty = true; draft.set(value); }}
          onSave={save} onToggle={toggle} onTest={testSaved} onDelete={remove} onCancel={() => openRow()} />}
      </Each>
      <If when={!draft()}>
        <If when={selectedRow()}>{row => <View class="gap-2">
          <Text class="text-xl font-semibold text-foreground">{row().title}</Text>
          <Text class="text-sm text-muted-foreground">{[row().executable, row().mode && modeLabel(row().mode)].filter(Boolean).join(" · ")}</Text>
          <Text class="text-sm text-muted-foreground">{loading() ? t("gateway.panel.loading_harness") : row().harness
            ? t("gateway.panel.the_saved_configuration_is_unavailable")
            : t("gateway.panel.start_acp_to_manage_this_harness")}</Text>
        </View>}</If>
        <If when={!selectedRow()}>
          <ProviderDetailEmpty title={t("gateway.panel.select_an_acp_harness")}
            description={t("gateway.panel.choose_an_adapter_from_the_directory")} />
        </If>
      </If>
    </>} />;
}
