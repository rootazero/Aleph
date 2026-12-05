import { cleanup, Image, signal, Text, View, windowSize } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { channelDescriptionsZh, channelStatus, isChannelOnline } from "./channelCopy";
import { DiscordChannelSettings } from "./DiscordChannelSettings";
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
type Platform = {
  id: string;
  name: string;
  description: string;
  brand_color: string;
  icon_svg: string;
  docs_url: string;
  fields: Field[];
};
type Channel = { id: string; name: string; channel_type: string; status: string };
type Pending = { code: string; sender_id: string };
type Approved = { sender_id: string; display_name?: string };
type Config = Record<string, unknown>;

function encode(field: Field, value: string): unknown {
  if (field.kind === "toggle") return value === "true";
  if (field.kind === "tags") return value.split(",").map(item => item.trim()).filter(Boolean);
  if (field.kind === "number") {
    const number = Number(value);
    if (!value.trim() || !Number.isInteger(number) || number < field.min! || number > field.max!) {
      throw new Error(`${field.label} must be between ${field.min} and ${field.max}.`);
    }
    return number;
  }
  return value;
}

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
}) {
  const platforms = PanelModel.channelSettings() as Platform[];
  const platformId = props.initialPlatform;
  const selectedPlatform = platforms.find(platform => platform.id === platformId);
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const describe = (platform: Platform) => props.chinese() ? channelDescriptionsZh[platform.id] ?? platform.description : platform.description;
  const columns = () => windowSize().width >= 1050 ? 3 : windowSize().width >= 720 ? 2 : 1;
  const platformRows = () => {
    const size = columns();
    return Array.from({ length: Math.ceil(platforms.length / size) }, (_, index) => platforms.slice(index * size, (index + 1) * size));
  };
  const rows = signal<Channel[] | null>(null);
  const byId = signal<Record<string, Config>>({});
  const current = signal<Channel | null>(null);
  const discordChannel = () => {
    const channel = current();
    if (channel?.channel_type === "discord") return [channel.id];
    return [];
  };
  const values = signal<Record<string, string>>({});
  const pending = signal<Pending[] | null>(null);
  const approved = signal<Approved[] | null>(null);
  const id = signal("");
  const code = signal("");
  const userId = signal("");
  const confirmation = signal<{ method: string; params: Config; label: string } | null>(null);
  const busy = signal(false);
  const uncertain = signal(false);
  const status = signal("");
  let alive = true;
  cleanup(() => { alive = false; });
  const disabled = () => busy() || uncertain();

  async function readSelection(channel: Channel) {
    current.set(channel);
    values.set({});
    confirmation.set(null);
    pending.set(null);
    approved.set(null);
    const params = { channel: channel.id };
    const [pendingResult, approvedResult] = await Promise.all([
      props.sdk.invoke("channel.pairing.list", params),
      props.sdk.invoke("channel.pairing.approved", params),
    ]);
    const requests = (pendingResult as { requests?: Pending[] } | null)?.requests;
    const senders = (approvedResult as { senders?: Approved[] } | null)?.senders;
    if (!Array.isArray(requests) || !Array.isArray(senders)) {
      throw new Error("Core returned an invalid pairing roster.");
    }
    if (!alive) return;
    pending.set(requests);
    approved.set(senders);
  }

  async function refresh(selection = current()?.id) {
    const [listResult, config] = await Promise.all([
      props.sdk.invoke("channels.list"),
      selectedPlatform ? props.sdk.invoke("config.get", { section: "channels" }) : Promise.resolve({}),
    ]);
    const list = (listResult as { channels?: Channel[] } | null)?.channels;
    if (!Array.isArray(list) || !config || typeof config !== "object" || Array.isArray(config)) {
      throw new Error("Core returned an invalid channel roster.");
    }
    if (!alive) return;
    rows.set(list);
    byId.set(config as Record<string, Config>);
    const match = list.find(row => row.id === selection);
    if (match) await readSelection(match);
    else current.set(null);
  }

  async function reload() {
    if (busy()) return;
    busy.set(true);
    try {
      await refresh();
      if (alive) { uncertain.set(false); status.set("Channels loaded."); }
    } catch (error) {
      if (alive) { rows.set(null); status.set(String(error)); }
    } finally {
      if (alive) busy.set(false);
    }
  }
  if (platformId === null || selectedPlatform) void reload();

  async function select(row: Channel) {
    if (disabled()) return;
    busy.set(true);
    try { await readSelection(row); if (alive) status.set(""); }
    catch (error) { if (alive) status.set(String(error)); }
    finally { if (alive) busy.set(false); }
  }

  async function mutate(method: string, params: Config, next?: string) {
    if (disabled()) return;
    busy.set(true);
    confirmation.set(null);
    try {
      try {
        await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
      } catch (error) {
        if (alive && (!(error instanceof RpcError) || error.code === HOST_UNAVAILABLE)) uncertain.set(true);
        throw error;
      }
      try { await refresh(next); }
      catch (error) { if (alive) uncertain.set(true); throw error; }
      if (alive) { id.set(""); code.set(""); status.set("Channel change read back from Core."); }
    } catch (error) {
      if (alive) status.set(uncertain() ? `Outcome unknown. Refresh channels before editing. ${String(error)}` : String(error));
    } finally {
      if (alive) busy.set(false);
    }
  }

  function create() {
    const platform = selectedPlatform;
    const name = id().trim();
    if (!platform || !/^[A-Za-z0-9_-]+$/.test(name)) { status.set("Enter a channel ID using letters, digits, hyphens or underscores."); return; }
    void mutate("channel.create", { id: name, type: platform.id, config: { enabled: false } }, name);
  }

  function save(channel: Channel, platform: Platform) {
    const patch: Config = {};
    try {
      for (const field of platform.fields) {
        const value = values()[field.key];
        if (value === undefined || (field.kind === "secret" && !value.trim())) continue;
        patch[field.key] = encode(field, value);
      }
    } catch (error) { status.set(String(error)); return; }
    if (Object.keys(patch).length === 0) { status.set("There are no channel changes to save."); return; }
    void mutate("config.patch", { path: `channels.${channel.id}`, patch });
  }

  function valueFor(channel: Channel, field: Field) {
    if (values()[field.key] !== undefined) return values()[field.key];
    if (field.kind === "secret") return "";
    const saved = byId()[channel.id]?.[field.key];
    return Array.isArray(saved) ? saved.join(", ") : String(saved ?? field.default_value);
  }

  function change(field: Field, value: string) {
    values.set({ ...values(), [field.key]: value });
  }

  function ask(method: string, params: Config, label: string) {
    confirmation.set({ method, params, label });
  }

  return (
    <View class="gap-3">
      <If when={platformId !== null}>
        <Button class="self-start" onPress={() => props.onNavigate("channels")}><Text>{t("Back to channels", "返回频道管理")}</Text></Button>
      </If>
      <If when={platformId === null}>
        <Text role="header" class="text-2xl font-bold text-foreground">{t("Channels", "频道管理")}</Text>
        <Text class="text-muted-foreground">{t("Connect Aleph to a messaging platform and manage its configured instances.", "连接消息平台并管理已配置的频道实例。")}</Text>
      </If>
      <If when={platformId !== null && !selectedPlatform}>
        <Text role="header" class="text-2xl font-bold text-foreground">{t("Channel platform unavailable", "频道平台不可用")}</Text>
      </If>
      <If when={platformId === null || selectedPlatform}>
        <Button class="self-start" disabled={busy()} onPress={() => void reload()}><Text>{t("Refresh channels", "刷新频道")}</Text></Button>
      </If>
      <If when={status()}><Text accessibilityLiveRegion="polite" class="text-muted-foreground">{status()}</Text></If>
      <If when={platformId === null && rows() !== null}>
        <Each of={platformRows()} key={(row) => row[0].id}>
          {row => <View class="flex-row gap-3">
            <Each of={row()} key={(platform) => platform.id}>
              {platform => {
                const instances = () => (rows() ?? []).filter(row => row.channel_type === platform().id);
                const online = () => instances().filter(row => isChannelOnline(row.status)).length;
                return <Button class="min-w-0 flex-1 items-start rounded-(--radius) border border-border bg-card p-4" accessibilityLabel={platform().name}
                  onPress={() => props.onNavigate(`channels/${platform().id}`)}>
                  <View class="gap-2">
                    <View class="flex-row items-center gap-2"><PlatformIcon platform={platform()} /><Text class="font-semibold text-foreground">{platform().name}</Text></View>
                    <Text class="text-muted-foreground">{describe(platform())}</Text>
                    <Text class="text-muted-foreground">{t(`${instances().length} configured · ${online()} online`, `已配置 ${instances().length} 个 · ${online()} 个在线`)}</Text>
                  </View>
                </Button>;
              }}
            </Each>
            <Each of={Array.from({ length: columns() - row().length }, (_, index) => index)} key={index => index}>
              {() => <View class="flex-1" />}
            </Each>
          </View>}
        </Each>
      </If>
      <If when={selectedPlatform}>{platform => (
        <View class="gap-2">
          <View class="flex-row items-center gap-2"><PlatformIcon platform={platform()} /><Text role="header" class="text-2xl font-bold text-foreground">{platform().name}</Text></View>
          <Text class="text-muted-foreground">{describe(platform())}</Text>
          <Input accessibilityLabel={t("Channel ID", "频道 ID")} value={id()} disabled={disabled()} onChange={({ value }) => id.set(value)} />
          <Button class="self-start" disabled={disabled()} onPress={create}><Text>{t("Create channel", "创建频道")}</Text></Button>
          <Each of={(rows() ?? []).filter(row => row.channel_type === platformId)} key={row => row.id}>
            {row => <Button disabled={disabled()} onPress={() => void select(row())}><Text>{`${row().id} · ${channelStatus(row().status, props.chinese())}`}</Text></Button>}
          </Each>
        </View>
      )}</If>
      <Each of={discordChannel()} key={channelId => channelId}>
        {channelId => <DiscordChannelSettings sdk={props.sdk} channelId={channelId()} />}
      </Each>
      <If when={current()}>{channel => (
        <View class="gap-2">
          <Text role="header">{channel().id}</Text>
          <Text>{channel().status}</Text>
          <If when={platforms.find(item => item.id === channel().channel_type)}>{platform => (
            <View class="gap-2">
              <Each of={platform().fields} key={field => field.key}>
                {field => <View class="gap-1">
                  <Text>{field().label}</Text>
                  <If when={field().kind === "toggle"}>
                    <Button disabled={disabled()} onPress={() => change(field(), valueFor(channel(), field()) === "true" ? "false" : "true")}><Text>{`${field().label}: ${valueFor(channel(), field()) === "true" ? "On" : "Off"}`}</Text></Button>
                  </If>
                  <If when={field().kind === "select"}>
                    <Text>{valueFor(channel(), field())}</Text>
                    <Each of={field().options} key={option => option[0]}>{option => (
                      <Button disabled={disabled()} onPress={() => change(field(), option()[0])}><Text>{option()[1]}</Text></Button>
                    )}</Each>
                  </If>
                  <If when={field().kind !== "toggle" && field().kind !== "select"}>
                    <Input accessibilityLabel={field().label} placeholder={field().placeholder} value={valueFor(channel(), field())} masked={field().kind === "secret"} autoComplete="off" disabled={disabled()} onChange={({ value }) => change(field(), value)} />
                  </If>
                  <If when={field().help}><Text>{field().help}</Text></If>
                </View>}
              </Each>
              <Button disabled={disabled()} onPress={() => save(channel(), platform())}><Text>Save channel settings</Text></Button>
            </View>
          )}</If>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={disabled()} onPress={() => void mutate("channel.start", { channel_id: channel().id })}><Text>Start channel</Text></Button>
            <Button disabled={disabled()} onPress={() => void mutate("channel.stop", { channel_id: channel().id })}><Text>Stop channel</Text></Button>
            <Button disabled={disabled()} onPress={() => ask("channel.delete", { id: channel().id }, "Delete channel")}><Text>Delete channel</Text></Button>
          </View>
          <If when={pending() !== null && approved() !== null}>
            <Text role="header">Sender pairing</Text>
            <Input accessibilityLabel="Pairing code" value={code()} disabled={disabled()} onChange={({ value }) => code.set(value)} />
            <Input accessibilityLabel="User ID to bind" placeholder="Owner if blank" value={userId()} disabled={disabled()} onChange={({ value }) => userId.set(value)} />
            <Button disabled={disabled() || !code().trim()} onPress={() => void mutate("channel.pairing.approve", {
              channel: channel().id, code: code().trim(), ...(userId().trim() ? { user_id: userId().trim() } : {}),
            })}><Text>Approve sender</Text></Button>
            <Each of={pending() ?? []} key={row => row.code}>{row => (
              <View class="flex-row gap-2"><Text>{row().sender_id}</Text><Button disabled={disabled()} onPress={() => code.set(row().code)}><Text>Use pairing code</Text></Button>
                <Button disabled={disabled()} onPress={() => void mutate("channel.pairing.reject", { channel: channel().id, code: row().code })}><Text>Reject</Text></Button></View>
            )}</Each>
            <Each of={approved() ?? []} key={row => row.sender_id}>{row => (
              <View class="flex-row gap-2"><Text>{row().display_name ?? row().sender_id}</Text>
                <Button disabled={disabled()} onPress={() => ask("channel.pairing.revoke", { channel: channel().id, sender_id: row().sender_id }, "Revoke sender")}><Text>Revoke</Text></Button></View>
            )}</Each>
          </If>
        </View>
      )}</If>
      <If when={confirmation()}>{action => (
        <View class="flex-row gap-2">
          <Button onPress={() => confirmation.set(null)}><Text>Cancel</Text></Button>
          <Button disabled={disabled()} onPress={() => void mutate(action().method, action().params)}><Text>{`Confirm ${action().label.toLowerCase()}`}</Text></Button>
        </View>
      )}</If>
    </View>
  );
}
