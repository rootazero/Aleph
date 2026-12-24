import { type Translator, MessageError, messageSignal } from "../i18n";
import { cleanup, Image, openUrl, signal, Text, View } from "nsh";
import { PanelAction, PanelCheck, PanelHeading, PanelRow, PanelSection, PanelSelect, PanelStatus } from "../ui";
import type { PanelSdk } from "./sdk";

type Bot = { valid: boolean; bot_name: string; bot_id_text?: string; bot_avatar?: string | null };
type Guild = { guild_id_text: string; name: string };
type Channel = { channel_id_text: string; name: string };
type Permission = { name: string; has: boolean; required: boolean; recommended: boolean };
type Audit = { permissions: Permission[]; fix_suggestions: string[] };

export function DiscordChannelSettings(props: {
  sdk: PanelSdk;
  channelId: string;
  t: Translator;
  token: () => string;
  allowedChannels: () => string[];
  onAllowedChannelsChange: (ids: string[]) => void;
  disabled: () => boolean;
}) {
  const { t } = props;
  const bot = signal<Bot | null>(null);
  const verifiedToken = signal("");
  const guilds = signal<Guild[]>([]);
  const guildId = signal<string | null>(null);
  const channels = signal<Channel[] | null>(null);
  const audit = signal<Audit | null>(null);
  const status = messageSignal(t);
  const busy = signal(false);
  const disabled = () => props.disabled() || busy();
  let alive = true;
  cleanup(() => { alive = false; });

  async function run(action: () => Promise<void>) {
    if (!alive || disabled()) return;
    busy.set(true);
    status.set("");
    try { await action(); }
    catch (error) { if (alive) status.set((error instanceof MessageError ? error.ref : String(error))); }
    finally { if (alive) busy.set(false); }
  }

  async function validateToken() {
    const candidate = props.token().trim();
    if (!candidate) return;
    bot.set(null);
    const result = await props.sdk.invoke("discord.validate_token", { token: candidate }) as Bot;
    if (!result?.valid || !result.bot_name) throw new MessageError(t, { key: "channels.panel.editor_core_did_not_verify_the_discord_bot", args: undefined });
    if (alive) {
      verifiedToken.set(candidate);
      bot.set(result);
    }
  }

  async function loadGuilds() {
    const result = await props.sdk.invoke("discord.list_guilds", { channel_id: props.channelId }) as { guilds?: Guild[] };
    if (!Array.isArray(result?.guilds)) throw new MessageError(t, { key: "channels.panel.editor_invalid_discord_server_list_from_core", args: undefined });
    if (!alive) return;
    guildId.set(null);
    channels.set(null);
    audit.set(null);
    guilds.set(result.guilds);
    if (result.guilds.length === 0) status.set({ key: "channels.panel.editor_the_bot_has_no_discord_servers", args: undefined });
  }

  async function selectGuild(id: string) {
    guildId.set(id);
    channels.set(null);
    audit.set(null);
    const result = await props.sdk.invoke("discord.list_channels", { channel_id: props.channelId, guild_id: id }) as { channels?: Channel[] };
    if (!Array.isArray(result?.channels)) throw new MessageError(t, { key: "channels.panel.editor_invalid_discord_channel_list_from_core", args: undefined });
    if (alive) channels.set(result.channels);
  }

  async function loadAudit(id: string) {
    const result = await props.sdk.invoke("discord.audit_permissions", { channel_id: props.channelId, guild_id: id }) as Audit;
    if (!Array.isArray(result?.permissions)) throw new MessageError(t, { key: "channels.panel.editor_invalid_permission_audit_from_core", args: undefined });
    if (alive) audit.set(result);
  }

  function selectChannel(id: string, checked: boolean) {
    const ids = new Set(props.allowedChannels());
    if (checked) ids.add(id);
    else ids.delete(id);
    props.onAllowedChannelsChange([...ids]);
  }

  return <PanelSection gap="gap-3">
    <PanelHeading level={2}>{t("channels.panel.editor_discord_bot")}</PanelHeading>
    <PanelRow>
      <PanelAction disabled={disabled() || !props.token().trim()} onPress={() => void run(validateToken)} label={t("channels.panel.editor_validate_discord_bot")} />
      <PanelAction disabled={disabled()} onPress={() => void run(loadGuilds)} label={t("channels.panel.editor_load_discord_servers")} />
    </PanelRow>
    <If when={bot() && verifiedToken() === props.token().trim() ? bot() : null}>{identity => <View class="flex-row items-center gap-2">
      <If when={identity().bot_avatar?.startsWith("https://cdn.discordapp.com/") ? identity().bot_avatar : null}>{avatar => <Image src={avatar()} class="size-8 rounded-full" />}</If>
      <View class="gap-1">
        <Text class="text-sm text-foreground">{t("channels.panel.editor_verified_bot_bot_name", { bot_name: String(identity().bot_name) })}</Text>
        <If when={identity().bot_id_text}><Text class="font-mono text-xs tabular-nums text-muted-foreground">{identity().bot_id_text}</Text></If>
      </View>
    </View>}</If>
    <If when={guilds().length > 0}>
      <PanelSelect label={t("channels.panel.editor_discord_server")} placeholder={t("channels.panel.editor_choose_a_discord_server")} value={guildId()} items={guilds().map(guild => ({ value: guild.guild_id_text, title: guild.name }))} disabled={disabled()} onChange={value => {
        if (value) void run(() => selectGuild(value));
      }} />
    </If>
    <If when={guildId()}>{id => <View class="gap-2">
      <Text class="text-sm font-medium text-foreground">{t("channels.panel.editor_allowed_discord_channels")}</Text>
      <Text class="text-xs text-muted-foreground">{t("channels.panel.editor_save_channel_settings_to_apply_this_list_an_empty_list_all")}</Text>
      <If when={channels() === null}>
        <PanelAction class="self-start" disabled={disabled()} onPress={() => void run(() => selectGuild(id()))} label={t("channels.panel.editor_reload_discord_channels")} />
      </If>
      <If when={channels()?.length === 0}><PanelStatus message={t("channels.panel.editor_no_discord_channels")} /></If>
      <Each of={channels() ?? []} key={item => item.channel_id_text}>{item => <PanelCheck label={item().name}
        checked={props.allowedChannels().includes(item().channel_id_text)} disabled={disabled()}
        change={(checked) => selectChannel(item().channel_id_text, checked)} />}</Each>
      <PanelAction class="self-start" disabled={disabled()} onPress={() => void run(() => loadAudit(id()))} label={t("channels.panel.editor_audit_discord_permissions")} />
    </View>}</If>
    <If when={audit()}>{result => <View class="gap-2">
      <PanelHeading level={2}>{t("channels.panel.editor_discord_permission_audit")}</PanelHeading>
      <Each of={result().permissions} key={item => item.name}>{item => <Text class="text-sm text-foreground">{`${item().name} · ${item().has ? t("channels.panel.editor_granted") : item().required ? t("channels.panel.editor_required") : item().recommended ? t("channels.panel.editor_recommended") : t("channels.panel.editor_optional")}`}</Text>}</Each>
      <Each of={result().fix_suggestions ?? []} key={suggestion => suggestion}>{suggestion => <Text class="text-sm text-foreground">{suggestion()}</Text>}</Each>
      <If when={result().permissions.some(permission => !permission.has && (permission.required || permission.recommended))}>
        <Text class="text-xs text-muted-foreground">{t("channels.panel.editor_use_the_oauth2_url_generator_to_update_the_bot_s_invite_pe")}</Text>
        <PanelAction class="self-start" disabled={disabled()} onPress={() => void run(async () => {
          if (!(await openUrl("https://discord.com/developers/applications")).opened) throw new MessageError(t, { key: "channels.panel.editor_could_not_open_discord_developer_portal", args: undefined });
        })} label={t("channels.panel.editor_open_discord_developer_portal")} />
      </If>
    </View>}</If>
    <If when={status()}><PanelStatus message={status()} /></If>
  </PanelSection>;
}
