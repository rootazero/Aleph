import { resolveMessage, type Translator, type MessageRef, MessageError, messageSignal } from "../i18n";
import { cleanup, Image, openUrl, signal, Text, View, windowSize } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";
import { channelDescription, channelPlaceholder, channelOption, channelFieldLabel, channelStatus, isChannelOnline } from "./channelCopy";
import { channelFieldHelp } from "./channelFieldHelp";
import { ChannelAgentBinding } from "./ChannelAgentBinding";
import { ChannelPairingSettings } from "./ChannelPairingSettings";
import { DiscordChannelSettings } from "./DiscordChannelSettings";
import type { SettingsSection } from "./settingsSections";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";
import {
  NavigationRow, PANEL_CONTENT, PANEL_NAVIGATION, PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelMeta,
  PanelSection, PanelSelect, PanelStatus, PanelSwitch, touchLayout,
} from "../ui";
import { claimBandTitle } from "../ui/titleBandModel";

type Field = {
  key: string;
  label: string;
  kind: "text" | "secret" | "url" | "number" | "toggle" | "tags" | "select";
  placeholder: string;
  help: string;
  required: boolean;
  default_value: string;
  options: [string, string][];
  min: number | null;
  max: number | null;
};
type Platform = { id: string; name: string; description: string; brand_color: string; icon_svg: string; docs_url: string; fields: Field[] };
type Channel = { id: string; name: string; channel_type: string; status: string; error?: string };
type Config = Record<string, unknown>;
type Draft = Record<string, string>;

const splitTags = (value: string) => value.split(/[\n,]/).map(item => item.trim()).filter(Boolean);

function PlatformIcon(props: { platform: Platform }) {
  const source = () => {
    const { brand_color, icon_svg } = props.platform;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="${brand_color}">${icon_svg}</svg>`;
    return `data:image/svg+xml,${encodeURIComponent(svg)}`;
  };
  return <Image src={source()} style={{ width: 24, height: 24 }} />;
}

export function GatewayChannels(props: {
  sdk: PanelSdk;
  initialPlatform: string | null;
  t: Translator;
  onNavigate: (section: SettingsSection) => void;
  capabilities?: CapabilitySettingsModel;
}) {
  const platforms = PanelModel.channelSettings() as Platform[];
  const platform = platforms.find(entry => entry.id === props.initialPlatform);
  const overview = props.initialPlatform === null;
  const { t } = props;
  const title = () => overview ? t("channels.panel.editor_channels") : platform?.name ?? t("channels.panel.editor_channel_platform_unavailable");
  claimBandTitle(title);
  const describe = (entry: Platform) => channelDescription(entry.id, entry.description, t);
  const bodyWidth = () => windowSize().width >= 620 ? windowSize().width - 220 : windowSize().width;
  const columns = () => bodyWidth() >= 830 ? 3 : bodyWidth() >= 490 ? 2 : 1;
  const platformRows = () => {
    const size = columns();
    return Array.from({ length: Math.ceil(platforms.length / size) }, (_, index) => platforms.slice(index * size, (index + 1) * size));
  };
  const rows = signal<Channel[] | null>(null);
  const configs = signal<Config | null>(null);
  const selection = signal<string | null>(null);
  const drafts = signal(new Map<string, Draft>());
  const newId = signal("");
  const creating = signal(false);
  const busy = signal(false);
  const uncertain = signal(false);
  const status = signal<string | MessageRef | (() => MessageRef)>("");
  const statusText = () => {
    const value = status();
    return resolveMessage(t, typeof value === "function" ? value() : value);
  };
  const listError = messageSignal(t);
  const configError = messageSignal(t);
  // The channel awaiting the delete confirmation, if any.
  const deleting = signal<string | null>(null);
  let active = true;
  cleanup(() => { active = false; });
  const rowsFor = (type: string) => (rows() ?? []).filter(row => row.channel_type === type);
  const instance = () => rowsFor(platform?.id ?? "").find(row => row.id === selection());
  const draftFor = (id: string) => drafts().get(id) ?? {};
  const observed = (id: string) => Object.hasOwn(configs() ?? {}, id) ? configs()?.[id] as Config : undefined;
  const disabled = () => busy() || uncertain() || props.capabilities?.writing() === `channel:${selection()}`;
  const canStart = (row: Channel) => row.status !== "disabled" && observed(row.id)?.enabled !== false
    && !isChannelOnline(row.status) && row.status !== "starting" && row.status !== "connecting";
  const editorDisabled = () => disabled() || configs() === null || !!configError();

  async function readList(preferred?: string) {
    const result = await props.sdk.invoke("channels.list") as { channels?: Channel[] } | null;
    if (!Array.isArray(result?.channels)) throw new MessageError(t, { key: "channels.panel.editor_core_returned_an_invalid_channel_roster", args: undefined });
    if (!active) return;
    rows.set(result.channels);
    listError.set("");
    const candidates = rowsFor(platform?.id ?? "");
    const chosen = preferred ?? selection();
    selection.set(candidates.find(row => row.id === chosen)?.id ?? candidates[0]?.id ?? null);
  }

  async function readConfigs() {
    const result = await props.sdk.invoke("config.get", { section: "channels", snowflake_ids: "string" });
    if (!result || typeof result !== "object" || Array.isArray(result)) throw new MessageError(t, { key: "channels.panel.editor_core_returned_invalid_channel_settings", args: undefined });
    if (active) { configs.set(result as Config); configError.set(""); }
  }

  async function reload() {
    if (busy()) return;
    busy.set(true);
    status.set("");
    const results = await Promise.allSettled([readList(), ...(platform ? [readConfigs()] : [])]);
    if (!active) return;
    const [list, config] = results;
    if (list.status === "rejected") listError.set((list.reason instanceof MessageError ? list.reason.ref : String(list.reason)));
    if (config?.status === "rejected") configError.set((config.reason instanceof MessageError ? config.reason.ref : String(config.reason)));
    if (results.every(result => result.status === "fulfilled")) uncertain.set(false);
    busy.set(false);
  }
  if (overview || platform) void reload();

  function setDraft(id: string, key: string, value: string) {
    drafts.set(new Map(drafts()).set(id, { ...draftFor(id), [key]: value }));
  }

  function clearDraft(id: string) {
    const next = new Map(drafts());
    next.delete(id);
    drafts.set(next);
  }

  function valueFor(id: string, field: Field) {
    return draftFor(id)[field.key] ?? (field.kind === "secret" ? "" : String(observed(id)?.[field.key] ?? field.default_value));
  }

  function finishStatus(response: Config | null): MessageRef {
    switch (response?.status) {
      case "disabled":
      case "pending_config": return { key: "channels.panel.editor_channel_created_configure_and_enable_it_to_start", args: undefined };
      case "created_but_start_failed": return { key: "channels.panel.editor_channel_saved_but_startup_failed_value1", args: { value1: String(response.error ?? "") } };
      case "started": return { key: "channels.panel.editor_channel_started", args: undefined };
      case "stopped": return { key: "channels.panel.editor_channel_stopped", args: undefined };
      case "deleted": return { key: "channels.panel.editor_channel_deleted", args: undefined };
      default: return { key: "channels.panel.editor_channel_change_read_back_from_core", args: undefined };
    }
  }

  async function mutate(method: string, fields: Config, readBack: () => Promise<unknown>, after?: () => void) {
    if (!active || disabled()) return;
    busy.set(true);
    status.set("");
    let accepted = false;
    try {
      const response = await props.sdk.invoke(method, { ...fields, idempotency_key: newIdempotencyKey() }) as Config | null;
      if (response?.success === false) {
        if (response.error != null) throw new Error(String(response.error));
        throw new MessageError(t, { key: "channels.panel.editor_core_refused_the_change", args: undefined });
      }
      accepted = true;
      if (!active) return;
      after?.();
      await readBack();
      if (active) status.set(finishStatus(response));
    } catch (error) {
      if (!active) return;
      const unknown = accepted || (!(error instanceof RpcError) || error.code === HOST_UNAVAILABLE);
      uncertain.set(unknown);
      const detail = error instanceof MessageError ? error.ref : String(error);
      status.set(unknown ? () => ({
        key: "channels.panel.editor_refresh_channels_to_confirm_the_outcome_error",
        args: { error: resolveMessage(t, detail) },
      }) : detail);
    } finally {
      if (active) busy.set(false);
    }
  }

  function create() {
    if (!platform) return;
    const id = newId().trim();
    if (!/^[A-Za-z0-9_-]+$/.test(id)) {
      status.set({ key: "channels.panel.editor_enter_a_channel_id_using_letters_digits_hyphens_or_undersc", args: undefined });
      return;
    }
    void mutate("channel.create", { id, type: platform.id, config: { enabled: false } },
      () => Promise.all([readList(id), readConfigs(), props.capabilities?.refresh()]),
      () => { newId.set(""); creating.set(false); });
  }

  function save(id: string) {
    const draft = draftFor(id);
    const patch: Config = {};
    try {
      for (const field of platform?.fields ?? []) {
        const value = draft[field.key];
        if (field.key === "enabled" || value === undefined || (field.kind === "secret" && !value.trim())) continue;
        if (field.kind === "number") {
          const number = Number(value);
          if (!/^-?\d+$/.test(value.trim()) || !Number.isSafeInteger(number) || number < (field.min ?? -Infinity) || number > (field.max ?? Infinity)) {
            status.set(() => ({
              key: "channels.panel.editor_label_must_be_an_integer_min_max",
              args: { label: channelFieldLabel(platform?.id ?? "", field.key, field.label, t), min: String(field.min), max: String(field.max) },
            }));
            return;
          }
          patch[field.key] = number;
        } else if (field.kind === "toggle") patch[field.key] = value === "true";
        else if (field.kind === "tags") patch[field.key] = splitTags(value);
        else patch[field.key] = value;
      }
      if (platform?.id === "discord" && draft.allowed_channels !== undefined) patch.allowed_channels = splitTags(draft.allowed_channels);
    } catch (error) { status.set((error instanceof MessageError ? error.ref : String(error))); return; }
    if (Object.keys(patch).length === 0) {
      status.set({ key: "channels.panel.editor_there_are_no_channel_changes_to_save", args: undefined });
      return;
    }
    void mutate("config.patch", { path: "channels", channel_id: id, patch }, readConfigs, () => clearDraft(id));
  }

  // Runs from the confirm dialog, which stays open (busy) until Core answers.
  async function remove(id: string) {
    if (selection() === id) await mutate("channel.delete", { id },
      () => Promise.all([readList(), readConfigs(), props.capabilities?.refresh()]), () => clearDraft(id));
    if (active) deleting.set(null);
  }

  function showDocs(url: string) {
    void openUrl(url).then(result => {
      if (!result.opened && active) status.set({ key: "channels.panel.editor_could_not_open_the_setup_guide", args: undefined });
    }, error => { if (active) status.set((error instanceof MessageError ? error.ref : String(error))); });
  }

  return <View class="gap-3">
    <If when={!overview}><PanelAction class="self-start" onPress={() => props.onNavigate("channels")} label={t("channels.panel.editor_back_to_channels")} /></If>
    <If when={overview}>
      <If when={touchLayout()}><PanelHeading level={1}>{title()}</PanelHeading></If>
      <Text class="text-muted-foreground">{t("channels.panel.editor_connect_aleph_to_a_messaging_platform_and_manage_its_confi")}</Text>
    </If>
    <If when={touchLayout() && !overview && !platform}><PanelHeading level={1}>{title()}</PanelHeading></If>
    <If when={platform}>{entry => <View class="gap-2">
      <If when={touchLayout()}><View class="flex-row items-center gap-2"><PlatformIcon platform={entry()} /><PanelHeading level={1}>{title()}</PanelHeading></View></If>
      <Text class="text-muted-foreground">{describe(entry())}</Text>
      <If when={entry().docs_url}><PanelAction class="self-start" onPress={() => showDocs(entry().docs_url)} label={t("channels.panel.editor_open_setup_guide")} /></If>
    </View>}</If>
    <If when={overview || platform}>
      <PanelAction class="self-start" disabled={busy()} onPress={() => void reload()} label={t("channels.panel.editor_refresh_channels")} />
      <If when={rows() === null && busy()}><PanelStatus message={t("channels.panel.editor_loading_channels")} /></If>
    </If>
    <Each of={[listError(), configError(), statusText()].filter(Boolean)} key={message => message}>{message =>
      <PanelStatus message={message()} />
    }</Each>
    <If when={overview}>
      <Each of={platformRows()} key={row => row[0].id}>{row => <View class="flex-row gap-3">
        <Each of={row()} key={entry => entry.id}>{entry => {
          const instances = () => rowsFor(entry().id);
          const online = () => instances().filter(channel => isChannelOnline(channel.status)).length;
          // A platform card: the whole card is the press target.
          return <PanelAction class="min-w-0 flex-1 items-start justify-start bg-(--pane-raised) p-4" accessibilityLabel={entry().name}
            onPress={() => props.onNavigate(`channels/${entry().id}`)}>
            <View class="gap-2">
              <View class="flex-row items-center gap-2"><PlatformIcon platform={entry()} /><Text class="font-semibold text-foreground">{entry().name}</Text></View>
              <Text class="text-sm text-muted-foreground">{describe(entry())}</Text>
              <If when={rows() !== null}><PanelMeta numeric>{t("channels.panel.editor_length_configured_online_online", { length: String(instances().length), online: String(online()) })}</PanelMeta></If>
            </View>
          </PanelAction>;
        }}</Each>
        <Each of={Array.from({ length: columns() - row().length }, (_, index) => index)} key={index => index}>{() => <View class="flex-1" />}</Each>
      </View>}</Each>
    </If>
    <If when={platform && rows() !== null}><View class={bodyWidth() >= 640 ? "flex-row items-start gap-4" : "gap-4"}>
      <View class={`gap-3 p-4 ${PANEL_NAVIGATION} ${bodyWidth() >= 640 ? "w-56" : ""}`}>
        <Text role="header" class="font-semibold text-sidebar-foreground">{t("channels.panel.editor_instances")}</Text>
        <If when={rowsFor(platform?.id ?? "").length === 0}><PanelEmpty text={t("channels.panel.editor_no_configured_instances")} /></If>
        <Each of={rowsFor(platform?.id ?? "")} key={row => row.id}>{row => {
          const label = () => `${row().id} · ${channelStatus(row().status, t)}`;
          return <NavigationRow label={label()} selected={selection() === row().id}
            disabled={busy()} onPress={() => { selection.set(row().id); status.set(""); }}>
            <View class="flex-row items-center gap-2">
              <View class={isChannelOnline(row().status) ? "h-2 w-2 rounded-full bg-primary" : "h-2 w-2 rounded-full bg-muted-foreground"} />
              <Text class="text-sm text-sidebar-foreground">{label()}</Text>
            </View>
          </NavigationRow>;
        }}</Each>
        <If when={!creating()}><PanelAction disabled={disabled()} onPress={() => creating.set(true)} label={t("channels.panel.editor_add_instance")} /></If>
        <If when={creating()}>
          <PanelInput accessibilityLabel={t("channels.panel.editor_channel_id")} placeholder={t("channels.panel.editor_channel_id")} value={newId()} disabled={disabled()} onChange={({ value }) => newId.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <PanelAction disabled={disabled() || !newId().trim()} onPress={create} tone="primary" label={t("channels.panel.editor_create_channel")} />
            <PanelAction disabled={busy()} onPress={() => { creating.set(false); newId.set(""); }} label={t("common.cancel")} />
          </View>
        </If>
      </View>
      <View class={`gap-3 ${PANEL_CONTENT}`}>
        <Each of={instance() ? [instance()!] : []} key={row => row.id}>{row => <View class="gap-3">
          <PanelSection gap="gap-3">
            <Text role="header" class="text-lg font-semibold text-foreground">{row().name || row().id}</Text>
            <Text class="text-sm text-muted-foreground">{channelStatus(row().status, t)}</Text>
            <If when={row().error}>{error => <PanelStatus error message={error()} />}</If>
            <If when={props.capabilities}>{model => <CapabilityActivation model={model()} kinds={["channel"]}
              filter={item => item.id === `channel:${row().id}`} t={props.t}
              disabled={() => busy() || uncertain()} onApplied={() => { if (active) void reload(); }} />}</If>
            <ChannelAgentBinding sdk={props.sdk} channelId={row().id} t={t} />
            <View class="flex-row flex-wrap gap-2">
              <PanelAction disabled={disabled() || !canStart(row())} onPress={() => void mutate("channel.start", { channel_id: row().id }, readList)} label={t("channels.panel.editor_start_channel")} />
              <PanelAction disabled={disabled() || row().status === "stopped" || row().status === "disabled" || row().status === "pending_config"} onPress={() => void mutate("channel.stop", { channel_id: row().id }, readList)} label={t("channels.panel.editor_stop_channel")} />
              <PanelAction disabled={disabled()} onPress={() => deleting.set(row().id)} tone="danger" label={t("channels.panel.editor_delete_channel")} />
            </View>
          </PanelSection>
          <PanelSection gap="gap-3">
            <Text role="header" class="text-lg font-semibold text-foreground">{t("channels.panel.editor_configuration")}</Text>
            <Each of={(platform?.fields ?? []).filter(field => field.key !== "enabled")} key={field => field.key}>{field => {
              const label = () => channelFieldLabel(platform?.id ?? "", field().key, field().label, t);
              const value = () => valueFor(row().id, field());
              const change = (next: string) => setDraft(row().id, field().key, next);
              const options = () => {
                const choices = field().options.map(([value, title]) => ({ value, title: channelOption(platform?.id ?? "", field().key, value, title, t) }));
                return value() && !choices.some(option => option.value === value()) ? [{ value: value(), title: value() }, ...choices] : choices;
              };
              return <View class="gap-1">
                <Text class="text-sm font-medium text-foreground">{field().required ? `${label()} *` : label()}</Text>
                <If when={field().kind === "toggle"}><PanelSwitch bare class="self-start" label={label()} checked={value() === "true"} disabled={editorDisabled()}
                  change={checked => change(String(checked))} /></If>
                <If when={field().kind === "select"}><PanelSelect label={label()} value={value() || null} items={options()} disabled={editorDisabled()} onChange={value => change(value ?? "")} /></If>
                <If when={field().kind !== "select" && field().kind !== "toggle"}>
                  <PanelInput accessibilityLabel={label()} masked={field().kind === "secret"} autoComplete={field().kind === "secret" ? "off" : undefined} placeholder={channelPlaceholder(platform?.id ?? "", field().key, field().placeholder, t)} disabled={editorDisabled()} value={value()} onChange={({ value }) => change(value)} />
                </If>
                <If when={field().kind === "secret" && observed(row().id)?.[`has_${field().key}`] === true}><Text class="text-xs text-muted-foreground">{t("channels.panel.editor_credential_stored_leave_blank_to_keep_it")}</Text></If>
                <If when={field().kind === "tags"}><Text class="text-xs text-muted-foreground">{t("channels.panel.editor_separate_values_with_commas")}</Text></If>
                <If when={field().help}><Text class="text-xs text-muted-foreground">{channelFieldHelp(platform?.id ?? "", field().key, field().help, t)}</Text></If>
              </View>;
            }}</Each>
            <If when={platform?.id === "discord"}>
              <DiscordChannelSettings sdk={props.sdk} channelId={row().id} t={t}
                token={() => draftFor(row().id).bot_token ?? ""}
                allowedChannels={() => splitTags(draftFor(row().id).allowed_channels ?? String(observed(row().id)?.allowed_channels ?? ""))}
                onAllowedChannelsChange={ids => setDraft(row().id, "allowed_channels", ids.join(","))}
                disabled={editorDisabled} />
            </If>
            <PanelAction class="self-start" disabled={editorDisabled()} onPress={() => save(row().id)} tone="primary" label={t("channels.panel.editor_save_channel_settings")} />
          </PanelSection>
          <ChannelPairingSettings sdk={props.sdk} channelId={row().id} t={t} />
        </View>}</Each>
      </View>
    </View></If>
    <If when={deleting()}>{id =>
      <PanelDialog title={t("channels.panel.editor_delete_channel")}
        cancel={{ label: t("common.cancel"), run: () => deleting.set(null) }}
        confirm={{ label: t("channels.panel.editor_delete"), tone: "danger", run: () => remove(id()) }}>
        <Text class="text-sm text-muted-foreground">{t("channels.panel.editor_remove_id_and_its_channel_configuration", { id: String(id()) })}</Text>
      </PanelDialog>}</If>
  </View>;
}
