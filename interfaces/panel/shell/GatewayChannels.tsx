import { SettingsButton, SettingsInput } from "./SettingsControls";
import { cleanup, Image, openUrl, signal, Text, View, windowSize } from "nsh";
import { AlertDialog, Button, Switch } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";
import { channelDescriptionsZh, channelFieldLabel, channelStatus, isChannelOnline } from "./channelCopy";
import { channelFieldHelp } from "./channelFieldHelp";
import { ChannelAgentBinding } from "./ChannelAgentBinding";
import { ChannelPairingSettings } from "./ChannelPairingSettings";
import { DiscordChannelSettings } from "./DiscordChannelSettings";
import { PANEL_CARD, PANEL_CONTENT, PANEL_HEADING, PANEL_NAVIGATION, SidebarAction, SidebarLabel } from "./panelLook";
import { SettingsSelect } from "./SettingsSelect";
import type { SettingsSection } from "./settingsSections";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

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

const card = `gap-3 p-4 ${PANEL_CARD}`;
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
  chinese: () => boolean;
  onNavigate: (section: SettingsSection) => void;
  capabilities?: CapabilitySettingsModel;
}) {
  const platforms = PanelModel.channelSettings() as Platform[];
  const platform = platforms.find(entry => entry.id === props.initialPlatform);
  const overview = props.initialPlatform === null;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const describe = (entry: Platform) => props.chinese() ? channelDescriptionsZh[entry.id] ?? entry.description : entry.description;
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
  const status = signal("");
  const listError = signal("");
  const configError = signal("");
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
    if (!Array.isArray(result?.channels)) throw new Error(t("Core returned an invalid channel roster.", "Core 返回的频道列表无效。"));
    if (!active) return;
    rows.set(result.channels);
    listError.set("");
    const candidates = rowsFor(platform?.id ?? "");
    const chosen = preferred ?? selection();
    selection.set(candidates.find(row => row.id === chosen)?.id ?? candidates[0]?.id ?? null);
  }

  async function readConfigs() {
    const result = await props.sdk.invoke("config.get", { section: "channels", snowflake_ids: "string" });
    if (!result || typeof result !== "object" || Array.isArray(result)) throw new Error(t("Core returned invalid channel settings.", "Core 返回的频道配置无效。"));
    if (active) { configs.set(result as Config); configError.set(""); }
  }

  async function reload() {
    if (busy()) return;
    busy.set(true);
    status.set("");
    const results = await Promise.allSettled([readList(), ...(platform ? [readConfigs()] : [])]);
    if (!active) return;
    const [list, config] = results;
    if (list.status === "rejected") listError.set(String(list.reason));
    if (config?.status === "rejected") configError.set(String(config.reason));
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

  function finishStatus(response: Config | null) {
    switch (response?.status) {
      case "disabled":
      case "pending_config": return t("Channel created. Configure and enable it to start.", "频道已创建。完成配置并启用后即可启动。");
      case "created_but_start_failed": return t(`Channel saved, but startup failed: ${response.error ?? ""}`, `频道已保存，但启动失败：${response.error ?? ""}`);
      case "started": return t("Channel started.", "频道已启动。");
      case "stopped": return t("Channel stopped.", "频道已停止。");
      case "deleted": return t("Channel deleted.", "频道已删除。");
      default: return t("Channel change read back from Core.", "已从 Core 读回频道变更。");
    }
  }

  async function mutate(method: string, fields: Config, readBack: () => Promise<unknown>, after?: () => void) {
    if (!active || disabled()) return;
    busy.set(true);
    status.set("");
    let accepted = false;
    try {
      const response = await props.sdk.invoke(method, { ...fields, idempotency_key: newIdempotencyKey() }) as Config | null;
      if (response?.success === false) throw new Error(String(response.error ?? t("Core refused the change.", "Core 拒绝了变更。")));
      accepted = true;
      if (!active) return;
      after?.();
      await readBack();
      if (active) status.set(finishStatus(response));
    } catch (error) {
      if (!active) return;
      const unknown = accepted || (!(error instanceof RpcError) || error.code === HOST_UNAVAILABLE);
      uncertain.set(unknown);
      status.set(unknown ? t(`Refresh channels to confirm the outcome. ${error}`, `请刷新频道以确认操作结果。${error}`) : String(error));
    } finally {
      if (active) busy.set(false);
    }
  }

  function create() {
    if (!platform) return;
    const id = newId().trim();
    if (!/^[A-Za-z0-9_-]+$/.test(id)) {
      status.set(t("Enter a channel ID using letters, digits, hyphens or underscores.", "频道 ID 只能包含字母、数字、连字符或下划线。"));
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
            const label = channelFieldLabel(field.label, props.chinese());
            throw new Error(t(`${label} must be an integer (${field.min}–${field.max}).`, `${label}必须是整数（${field.min}–${field.max}）。`));
          }
          patch[field.key] = number;
        } else if (field.kind === "toggle") patch[field.key] = value === "true";
        else if (field.kind === "tags") patch[field.key] = splitTags(value);
        else patch[field.key] = value;
      }
      if (platform?.id === "discord" && draft.allowed_channels !== undefined) patch.allowed_channels = splitTags(draft.allowed_channels);
    } catch (error) { status.set(String(error)); return; }
    if (Object.keys(patch).length === 0) {
      status.set(t("There are no channel changes to save.", "没有待保存的频道变更。"));
      return;
    }
    void mutate("config.patch", { path: "channels", channel_id: id, patch }, readConfigs, () => clearDraft(id));
  }

  async function remove(id: string) {
    try {
      const choice = await AlertDialog.show({
        title: t("Delete channel", "删除频道"),
        description: t(`Remove ${id} and its channel configuration?`, `删除 ${id} 及其频道配置？`),
        actions: [{ id: "cancel", label: t("Cancel", "取消"), role: "cancel" }, { id: "delete", label: t("Delete", "删除"), role: "destructive" }],
        closeOnEscape: true,
      });
      if (choice.action === "delete" && selection() === id) await mutate("channel.delete", { id },
        () => Promise.all([readList(), readConfigs(), props.capabilities?.refresh()]), () => clearDraft(id));
    } catch (error) { if (active) status.set(String(error)); }
  }

  function showDocs(url: string) {
    void openUrl(url).then(result => {
      if (!result.opened && active) status.set(t("Could not open the setup guide.", "无法打开配置指南。"));
    }, error => { if (active) status.set(String(error)); });
  }

  return <View class="gap-3">
    <If when={!overview}><SettingsButton class="self-start" onPress={() => props.onNavigate("channels")} label={t("Back to channels", "返回频道管理")} /></If>
    <If when={overview}>
      <Text role="header" class={PANEL_HEADING}>{t("Channels", "频道管理")}</Text>
      <Text class="text-muted-foreground">{t("Connect Aleph to a messaging platform and manage its configured instances.", "连接消息平台并管理已配置的频道实例。")}</Text>
    </If>
    <If when={!overview && !platform}><Text role="header" class={PANEL_HEADING}>{t("Channel platform unavailable", "频道平台不可用")}</Text></If>
    <If when={platform}>{entry => <View class="gap-2">
      <View class="flex-row items-center gap-2"><PlatformIcon platform={entry()} /><Text role="header" class={PANEL_HEADING}>{entry().name}</Text></View>
      <Text class="text-muted-foreground">{describe(entry())}</Text>
      <If when={entry().docs_url}><SettingsButton class="self-start" onPress={() => showDocs(entry().docs_url)} label={t("Open setup guide", "打开配置指南")} /></If>
    </View>}</If>
    <If when={overview || platform}>
      <SettingsButton class="self-start" disabled={busy()} onPress={() => void reload()} label={t("Refresh channels", "刷新频道")} />
      <If when={rows() === null && busy()}><Text class="text-muted-foreground">{t("Loading channels…", "正在加载频道…")}</Text></If>
    </If>
    <Each of={[listError(), configError(), status()].filter(Boolean)} key={message => message}>{message =>
      <Text accessibilityLiveRegion="polite" class="text-muted-foreground">{message()}</Text>
    }</Each>
    <If when={overview}>
      <Each of={platformRows()} key={row => row[0].id}>{row => <View class="flex-row gap-3">
        <Each of={row()} key={entry => entry.id}>{entry => {
          const instances = () => rowsFor(entry().id);
          const online = () => instances().filter(channel => isChannelOnline(channel.status)).length;
          return <Button class={`min-w-0 flex-1 items-start p-4 hover:bg-accent focus-visible:border-ring ${PANEL_CARD}`} accessibilityLabel={entry().name} onPress={() => props.onNavigate(`channels/${entry().id}`)}>
            <View class="gap-2">
              <View class="flex-row items-center gap-2"><PlatformIcon platform={entry()} /><Text class="font-semibold text-foreground">{entry().name}</Text></View>
              <Text class="text-muted-foreground">{describe(entry())}</Text>
              <If when={rows() !== null}><Text class="text-muted-foreground">{t(`${instances().length} configured · ${online()} online`, `已配置 ${instances().length} 个 · ${online()} 个在线`)}</Text></If>
            </View>
          </Button>;
        }}</Each>
        <Each of={Array.from({ length: columns() - row().length }, (_, index) => index)} key={index => index}>{() => <View class="flex-1" />}</Each>
      </View>}</Each>
    </If>
    <If when={platform && rows() !== null}><View class={bodyWidth() >= 640 ? "flex-row items-start gap-4" : "gap-4"}>
      <View class={`gap-3 p-4 ${PANEL_NAVIGATION} ${bodyWidth() >= 640 ? "w-56" : ""}`}>
        <Text role="header" class="font-semibold text-sidebar-foreground">{t("Instances", "实例")}</Text>
        <If when={rowsFor(platform?.id ?? "").length === 0}><Text class="text-muted-foreground">{t("No configured instances.", "暂无已配置的实例。")}</Text></If>
        <Each of={rowsFor(platform?.id ?? "")} key={row => row.id}>{row => {
          const label = () => `${row().id} · ${channelStatus(row().status, props.chinese())}`;
          return <SidebarAction label={label()} selected={selection() === row().id}
            disabled={busy()} onPress={() => { selection.set(row().id); status.set(""); }}>
            <View class="flex-row items-center gap-2">
              <View class={isChannelOnline(row().status) ? "h-2 w-2 rounded-full bg-primary" : "h-2 w-2 rounded-full bg-muted-foreground"} />
              <SidebarLabel>{label()}</SidebarLabel>
            </View>
          </SidebarAction>;
        }}</Each>
        <If when={!creating()}><SettingsButton disabled={disabled()} onPress={() => creating.set(true)} label={t("Add instance", "添加实例")} /></If>
        <If when={creating()}>
          <SettingsInput accessibilityLabel={t("Channel ID", "频道 ID")} placeholder={t("Channel ID", "频道 ID")} value={newId()} disabled={disabled()} onChange={({ value }) => newId.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <SettingsButton disabled={disabled() || !newId().trim()} onPress={create} tone="primary" label={t("Create channel", "创建频道")} />
            <SettingsButton disabled={busy()} onPress={() => { creating.set(false); newId.set(""); }} label={t("Cancel", "取消")} />
          </View>
        </If>
      </View>
      <View class={`gap-3 ${PANEL_CONTENT}`}>
        <Each of={instance() ? [instance()!] : []} key={row => row.id}>{row => <View class="gap-3">
          <View class={card}>
            <Text role="header" class="text-lg font-semibold text-foreground">{row().name || row().id}</Text>
            <Text class="text-muted-foreground">{channelStatus(row().status, props.chinese())}</Text>
            <If when={row().error}><Text class="text-destructive">{row().error}</Text></If>
            <If when={props.capabilities}>{model => <CapabilityActivation model={model()} kinds={["channel"]}
              filter={item => item.id === `channel:${row().id}`} chinese={props.chinese}
              disabled={() => busy() || uncertain()} onApplied={() => { if (active) void reload(); }} />}</If>
            <ChannelAgentBinding sdk={props.sdk} channelId={row().id} chinese={props.chinese} />
            <View class="flex-row flex-wrap gap-2">
              <SettingsButton disabled={disabled() || !canStart(row())} onPress={() => void mutate("channel.start", { channel_id: row().id }, readList)} label={t("Start channel", "启动频道")} />
              <SettingsButton disabled={disabled() || row().status === "stopped" || row().status === "disabled" || row().status === "pending_config"} onPress={() => void mutate("channel.stop", { channel_id: row().id }, readList)} label={t("Stop channel", "停止频道")} />
              <SettingsButton disabled={disabled()} onPress={() => void remove(row().id)} tone="danger" label={t("Delete channel", "删除频道")} />
            </View>
          </View>
          <View class={card}>
            <Text role="header" class="text-lg font-semibold text-foreground">{t("Configuration", "配置")}</Text>
            <Each of={(platform?.fields ?? []).filter(field => field.key !== "enabled")} key={field => field.key}>{field => {
              const label = () => channelFieldLabel(field().label, props.chinese());
              const value = () => valueFor(row().id, field());
              const change = (next: string) => setDraft(row().id, field().key, next);
              const options = () => {
                const choices = field().options.map(([value, title]) => ({ value, title: channelFieldLabel(title, props.chinese()) }));
                return value() && !choices.some(option => option.value === value()) ? [{ value: value(), title: value() }, ...choices] : choices;
              };
              return <View class="gap-1">
                <Text class="font-medium text-foreground">{field().required ? `${label()} *` : label()}</Text>
                <If when={field().kind === "toggle"}><Switch accessibilityLabel={label()} checked={value() === "true"} disabled={editorDisabled()} onChange={({ checked }) => change(String(checked))}
                  class="self-start rounded-full focus-visible:outline focus-visible:outline-ring disabled:opacity-50"
                  trackClass="h-5 w-9 rounded-full bg-muted p-0.5 checked:bg-primary"
                  thumbClass="size-4 rounded-full bg-background transition-transform checked:translate-x-4" /></If>
                <If when={field().kind === "select"}><SettingsSelect label={label()} value={value() || null} items={options()} disabled={editorDisabled()} onChange={value => change(value ?? "")} /></If>
                <If when={field().kind !== "select" && field().kind !== "toggle"}>
                  <SettingsInput accessibilityLabel={label()} masked={field().kind === "secret"} autoComplete={field().kind === "secret" ? "off" : undefined} placeholder={props.chinese() ? label() : field().placeholder} disabled={editorDisabled()} value={value()} onChange={({ value }) => change(value)} />
                </If>
                <If when={field().kind === "secret" && observed(row().id)?.[`has_${field().key}`] === true}><Text class="text-muted-foreground">{t("Credential stored. Leave blank to keep it.", "凭据已保存。留空可保留现有凭据。")}</Text></If>
                <If when={field().kind === "tags"}><Text class="text-muted-foreground">{t("Separate values with commas.", "请用逗号分隔多个值。")}</Text></If>
                <If when={field().help}><Text class="text-muted-foreground">{channelFieldHelp(platform?.id ?? "", field().key, field().help, props.chinese())}</Text></If>
              </View>;
            }}</Each>
            <If when={platform?.id === "discord"}>
              <DiscordChannelSettings sdk={props.sdk} channelId={row().id} chinese={props.chinese}
                token={() => draftFor(row().id).bot_token ?? ""}
                allowedChannels={() => splitTags(draftFor(row().id).allowed_channels ?? String(observed(row().id)?.allowed_channels ?? ""))}
                onAllowedChannelsChange={ids => setDraft(row().id, "allowed_channels", ids.join(","))}
                disabled={editorDisabled} />
            </If>
            <SettingsButton class="self-start" disabled={editorDisabled()} onPress={() => save(row().id)} tone="primary" label={t("Save channel settings", "保存频道配置")} />
          </View>
          <ChannelPairingSettings sdk={props.sdk} channelId={row().id} chinese={props.chinese} />
        </View>}</Each>
      </View>
    </View></If>
  </View>;
}
