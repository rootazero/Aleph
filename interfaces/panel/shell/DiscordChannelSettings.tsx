import { SettingsButton } from "./SettingsControls";
import { PANEL_CARD } from "./panelLook";
import { cleanup, Image, openUrl, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";
import { SettingsSelect } from "./SettingsSelect";
import type { PanelSdk } from "./sdk";

type Bot = { valid: boolean; bot_name: string; bot_id_text?: string; bot_avatar?: string | null };
type Guild = { guild_id_text: string; name: string };
type Channel = { channel_id_text: string; name: string };
type Permission = { name: string; has: boolean; required: boolean; recommended: boolean };
type Audit = { permissions: Permission[]; fix_suggestions: string[] };

export function DiscordChannelSettings(props: {
  sdk: PanelSdk;
  channelId: string;
  chinese: () => boolean;
  token: () => string;
  allowedChannels: () => string[];
  onAllowedChannelsChange: (ids: string[]) => void;
  disabled: () => boolean;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const bot = signal<Bot | null>(null);
  const verifiedToken = signal("");
  const guilds = signal<Guild[]>([]);
  const guildId = signal<string | null>(null);
  const channels = signal<Channel[] | null>(null);
  const audit = signal<Audit | null>(null);
  const status = signal("");
  const busy = signal(false);
  const disabled = () => props.disabled() || busy();
  let alive = true;
  cleanup(() => { alive = false; });

  async function run(action: () => Promise<void>) {
    if (!alive || disabled()) return;
    busy.set(true);
    status.set("");
    try { await action(); }
    catch (error) { if (alive) status.set(String(error)); }
    finally { if (alive) busy.set(false); }
  }

  async function validateToken() {
    const candidate = props.token().trim();
    if (!candidate) return;
    bot.set(null);
    const result = await props.sdk.invoke("discord.validate_token", { token: candidate }) as Bot;
    if (!result?.valid || !result.bot_name) throw new Error(t("Core did not verify the Discord bot.", "Core 未能验证 Discord 机器人。"));
    if (alive) {
      verifiedToken.set(candidate);
      bot.set(result);
    }
  }

  async function loadGuilds() {
    const result = await props.sdk.invoke("discord.list_guilds", { channel_id: props.channelId }) as { guilds?: Guild[] };
    if (!Array.isArray(result?.guilds)) throw new Error(t("Invalid Discord server list from Core.", "Core 返回的 Discord 服务器列表无效。"));
    if (!alive) return;
    guildId.set(null);
    channels.set(null);
    audit.set(null);
    guilds.set(result.guilds);
    if (result.guilds.length === 0) status.set(t("The bot has no Discord servers.", "机器人尚未加入 Discord 服务器。"));
  }

  async function selectGuild(id: string) {
    guildId.set(id);
    channels.set(null);
    audit.set(null);
    const result = await props.sdk.invoke("discord.list_channels", { channel_id: props.channelId, guild_id: id }) as { channels?: Channel[] };
    if (!Array.isArray(result?.channels)) throw new Error(t("Invalid Discord channel list from Core.", "Core 返回的 Discord 频道列表无效。"));
    if (alive) channels.set(result.channels);
  }

  async function loadAudit(id: string) {
    const result = await props.sdk.invoke("discord.audit_permissions", { channel_id: props.channelId, guild_id: id }) as Audit;
    if (!Array.isArray(result?.permissions)) throw new Error(t("Invalid permission audit from Core.", "Core 返回的权限检查结果无效。"));
    if (alive) audit.set(result);
  }

  function selectChannel(id: string, checked: boolean) {
    const ids = new Set(props.allowedChannels());
    if (checked) ids.add(id);
    else ids.delete(id);
    props.onAllowedChannelsChange([...ids]);
  }

  return <View class={`gap-3 p-3 ${PANEL_CARD}`}>
    <Text role="header" class="font-semibold text-foreground">{t("Discord bot", "Discord 机器人")}</Text>
    <View class="flex-row flex-wrap gap-2">
      <SettingsButton disabled={disabled() || !props.token().trim()} onPress={() => void run(validateToken)} label={t("Validate Discord bot", "验证 Discord 机器人")} />
      <SettingsButton disabled={disabled()} onPress={() => void run(loadGuilds)} label={t("Load Discord servers", "加载 Discord 服务器")} />
    </View>
    <If when={bot() && verifiedToken() === props.token().trim() ? bot() : null}>{identity => <View class="flex-row items-center gap-2">
      <If when={identity().bot_avatar?.startsWith("https://cdn.discordapp.com/") ? identity().bot_avatar : null}>{avatar => <Image src={avatar()} class="size-8 rounded-full" />}</If>
      <View class="gap-1">
        <Text>{t(`Verified bot: ${identity().bot_name}`, `已验证机器人：${identity().bot_name}`)}</Text>
        <If when={identity().bot_id_text}><Text class="font-mono text-muted-foreground">{identity().bot_id_text}</Text></If>
      </View>
    </View>}</If>
    <If when={guilds().length > 0}>
      <SettingsSelect label={t("Discord server", "Discord 服务器")} placeholder={t("Choose a Discord server", "选择 Discord 服务器")} value={guildId()} items={guilds().map(guild => ({ value: guild.guild_id_text, title: guild.name }))} disabled={disabled()} onChange={value => {
        if (value) void run(() => selectGuild(value));
      }} />
    </If>
    <If when={guildId()}>{id => <View class="gap-2">
      <Text class="font-medium">{t("Allowed Discord channels", "允许的 Discord 频道")}</Text>
      <Text class="text-muted-foreground">{t("Save channel settings to apply this list. An empty list allows every channel.", "保存频道设置后应用此列表。列表为空时允许所有频道。")}</Text>
      <If when={channels() === null}>
        <SettingsButton class="self-start" disabled={disabled()} onPress={() => void run(() => selectGuild(id()))} label={t("Reload Discord channels", "重新加载 Discord 频道")} />
      </If>
      <If when={channels()?.length === 0}><Text>{t("No Discord channels.", "没有 Discord 频道。")}</Text></If>
      <Each of={channels() ?? []} key={item => item.channel_id_text}>{item => {
        const checked = () => props.allowedChannels().includes(item().channel_id_text);
        return <Checkbox accessibilityLabel={item().name} checked={checked()} disabled={disabled()} onChange={({ checked }) => selectChannel(item().channel_id_text, checked)}
          class="min-h-7 flex-row items-center gap-2 rounded-(--radius) focus-visible:outline focus-visible:outline-ring disabled:opacity-40"
          indicatorClass="size-4 items-center justify-center rounded-sm border border-border checked:border-primary checked:bg-primary"
          indicator={<View accessibilityElementsHidden={true}><Text class="text-xs text-primary-foreground">{checked() ? "✓" : ""}</Text></View>}>
          <Text>{item().name}</Text>
        </Checkbox>;
      }}</Each>
      <SettingsButton class="self-start" disabled={disabled()} onPress={() => void run(() => loadAudit(id()))} label={t("Audit Discord permissions", "检查 Discord 权限")} />
    </View>}</If>
    <If when={audit()}>{result => <View class="gap-2">
      <Text role="header" class="font-semibold">{t("Discord permission audit", "Discord 权限检查")}</Text>
      <Each of={result().permissions} key={item => item.name}>{item => <Text>{`${item().name} · ${item().has ? t("Granted", "已授权") : item().required ? t("Required", "必须") : item().recommended ? t("Recommended", "建议") : t("Optional", "可选")}`}</Text>}</Each>
      <Each of={result().fix_suggestions ?? []} key={suggestion => suggestion}>{suggestion => <Text>{suggestion()}</Text>}</Each>
      <If when={result().permissions.some(permission => !permission.has && (permission.required || permission.recommended))}>
        <Text class="text-muted-foreground">{t("Use the OAuth2 URL Generator to update the bot’s invite permissions.", "可使用 OAuth2 URL Generator 更新机器人邀请权限。")}</Text>
        <SettingsButton class="self-start" disabled={disabled()} onPress={() => void run(async () => {
          if (!(await openUrl("https://discord.com/developers/applications")).opened) throw new Error(t("Could not open Discord Developer Portal.", "无法打开 Discord 开发者门户。"));
        })} label={t("Open Discord Developer Portal", "打开 Discord 开发者门户")} />
      </If>
    </View>}</If>
    <If when={status()}><Text accessibilityLiveRegion="polite" class="text-muted-foreground">{status()}</Text></If>
  </View>;
}
