import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "./sdk";

type Guild = { guild_id_text: string; name: string };
type Channel = { channel_id_text: string; name: string };
type Permission = { name: string; has: boolean; required: boolean; recommended: boolean };
type Audit = { summary: string; permissions: Permission[]; fix_suggestions: string[] };

export function DiscordChannelSettings(props: { sdk: PanelSdk; channelId: string }) {
  const token = signal("");
  const bot = signal("");
  const guilds = signal<Guild[]>([]);
  const guild = signal<Guild | null>(null);
  const channels = signal<Channel[] | null>(null);
  const audit = signal<Audit | null>(null);
  const status = signal("");
  const busy = signal(false);
  let alive = true;
  cleanup(() => { alive = false; });

  async function run(action: () => Promise<void>) {
    if (busy()) return;
    busy.set(true);
    status.set("");
    try { await action(); }
    catch (error) { if (alive) status.set(String(error)); }
    finally { if (alive) busy.set(false); }
  }

  async function validateToken() {
    const candidate = token().trim();
    if (!candidate) return;
    token.set("");
    bot.set("");
    const result = await props.sdk.invoke("discord.validate_token", { token: candidate }) as { valid?: boolean; bot_name?: string };
    if (!result?.valid || !result.bot_name) throw new Error("Core did not verify the Discord bot.");
    if (alive) bot.set(result.bot_name);
  }

  async function loadGuilds() {
    guild.set(null);
    guilds.set([]);
    channels.set(null);
    audit.set(null);
    const result = await props.sdk.invoke("discord.list_guilds", { channel_id: props.channelId }) as { guilds?: Guild[] };
    if (!Array.isArray(result?.guilds)) throw new Error("Core returned an invalid Discord server list.");
    if (alive) {
      guilds.set(result.guilds);
      if (result.guilds.length === 0) status.set("The bot has no Discord servers.");
    }
  }

  async function selectGuild(next: Guild) {
    guild.set(next);
    channels.set(null);
    audit.set(null);
    const result = await props.sdk.invoke("discord.list_channels", {
      channel_id: props.channelId, guild_id: next.guild_id_text,
    }) as { channels?: Channel[] };
    if (!Array.isArray(result?.channels)) throw new Error("Core returned an invalid Discord channel list.");
    if (alive) channels.set(result.channels);
  }

  async function loadAudit(guildId: string) {
    audit.set(null);
    const result = await props.sdk.invoke("discord.audit_permissions", {
      channel_id: props.channelId, guild_id: guildId,
    }) as Audit;
    if (!Array.isArray(result?.permissions)) throw new Error("Core returned an invalid permissions audit.");
    if (alive) audit.set(result);
  }

  return (
    <View class="gap-2">
      <Text role="header">Discord bot</Text>
      <Input accessibilityLabel="Discord bot token" masked autoComplete="off" value={token()} disabled={busy()} onChange={({ value }) => token.set(value)} />
      <Button disabled={busy() || !token().trim()} onPress={() => void run(validateToken)}><Text>Validate Discord bot</Text></Button>
      <If when={bot()}><Text>{`Verified bot: ${bot()}`}</Text></If>
      <Button disabled={busy()} onPress={() => void run(loadGuilds)}><Text>Load Discord servers</Text></Button>
      <Each of={guilds()} key={item => item.guild_id_text}>
        {item => <Button disabled={busy()} onPress={() => void run(() => selectGuild(item()))}><Text>{item().name}</Text></Button>}
      </Each>
      <If when={guild()}>{selected => (
        <View class="gap-2">
          <Text role="header">{selected().name}</Text>
          <If when={channels()?.length === 0}><Text>No Discord channels.</Text></If>
          <Each of={channels() ?? []} key={item => item.channel_id_text}>{item => <Text>{item().name}</Text>}</Each>
          <Button disabled={busy()} onPress={() => void run(() => loadAudit(selected().guild_id_text))}><Text>Audit Discord permissions</Text></Button>
        </View>
      )}</If>
      <If when={audit()}>{result => (
        <View class="gap-2">
          <Text role="header">Discord permission audit</Text>
          <Text>{result().summary}</Text>
          <Each of={result().permissions} key={item => item.name}>{item => (
            <Text>{`${item().name}: ${item().has ? "Granted" : item().required ? "Required" : item().recommended ? "Recommended" : "Optional"}`}</Text>
          )}</Each>
          <Each of={result().fix_suggestions} key={suggestion => suggestion}>{suggestion => <Text>{suggestion()}</Text>}</Each>
        </View>
      )}</If>
      <If when={status()}><Text accessibilityLiveRegion="polite">{status()}</Text></If>
    </View>
  );
}
