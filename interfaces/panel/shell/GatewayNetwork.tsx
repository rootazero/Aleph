import { type Translator, MessageError, messageSignal } from "../i18n";
import { batch, cleanup, Clipboard, platform, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type ConnectionState, type PanelSdk } from "./sdk";
import { PanelAction, PanelDialog, PanelEmpty, PanelHeading, PanelInput, PanelSection, PanelSegmented, PanelStatus } from "../ui";

type Environment = {
  id: string;
  name: string;
  status: "online" | "offline";
  version?: string | null;
  last_seen_at?: number | null;
  tags?: string[];
  commands?: { name: string }[];
};
type Enrollment = { node_id: string; reused: boolean };

function socketUrl(value: string): URL | null {
  const input = value.trim();
  if (!/^wss?:\/\/[^/]/i.test(input) || /[\s?#\\]/.test(input)) return null;
  try {
    const url = new URL(input);
    return url.hostname && !url.username && !url.password && !input.slice(input.indexOf("://") + 3).split("/")[0].includes("@") ? url : null;
  } catch {
    return null;
  }
}

function loopback(hostname: string) {
  return /^(?:localhost\.?|127\.(?:\d+\.){2}\d+|\[::1\]|\[::ffff:7f[0-9a-f]{2}:[0-9a-f]+\])$/i.test(hostname);
}

function inferredCenter(endpoint: string) {
  if (platform.os === "web") return "";
  const url = socketUrl(endpoint);
  if (!url || loopback(url.hostname) || !url.pathname.endsWith("/ws") || url.pathname.endsWith("/v1/ws")) return "";
  return `${url.protocol}//${url.host}${url.pathname.slice(0, -3)}`;
}

const formats = [
  { value: "posix", label: (t: Translator) => t("gateway.panel.posix_shell") },
  { value: "powershell", label: (t: Translator) => t("gateway.panel.powershell") },
];

function quoteArgument(value: string, format: string) {
  const escaped = format === "powershell"
    ? value.replace(/['‘’‚‛]/g, mark => mark + mark)
    : value.replace(/'/g, "'\\''");
  return `'${escaped}'`;
}

export function GatewayServiceConnection(props: {
  connection: () => ConnectionState; onReconnect: () => void; t: Translator;
}) {
  const { connection } = props;
  const { t } = props;
  const endpoint = () => {
    try { return new URL(connection().endpoint); } catch { return null; }
  };
  const connectionType = () => {
    if (connection().endpoint === "desktop-ipc") return t("gateway.panel.local_desktop_ipc");
    const hostname = endpoint()?.hostname;
    if (!hostname) return t("gateway.panel.connection_type_unavailable");
    return loopback(hostname) ? t("gateway.panel.local_network") : t("gateway.panel.remote_network");
  };
  const stateLabels = { connected: t("gateway.panel.connection_connected"), connecting: t("gateway.panel.connection_connecting"), disconnected: t("gateway.panel.connection_disconnected"), unavailable: t("gateway.panel.connection_unavailable") };
  return <PanelSection title={t("gateway.panel.service_connection")}>
    <Text class="text-sm text-foreground">{t("gateway.panel.gateway_connection_value1", { value1: String(stateLabels[connection().state]) })}</Text>
    <Text class="text-sm text-foreground">{connectionType()}</Text>
    <If when={connection().endpoint !== "desktop-ipc"}><Text class="text-sm text-muted-foreground">{endpoint()?.host || t("gateway.panel.unavailable")}</Text></If>
    <PanelAction class="self-start" label={t("gateway.panel.reconnect_to_aleph")} onPress={props.onReconnect} />
  </PanelSection>;
}

export function GatewayNetwork(props: { sdk: PanelSdk; t: Translator; networkAvailable?: () => boolean }) {
  const canEnroll = () => props.networkAvailable?.() ?? true;
  const { sdk } = props;
  const nodes = signal<Environment[] | null>(null);
  const connection = signal(sdk.connection());
  const name = signal("");
  const pending = signal(false);
  const refreshRequired = signal(false);
  const removal = signal<Environment | null>(null);
  const error = messageSignal(props.t);
  const enrolled = signal<Enrollment | null>(null);
  const center = signal("");
  const format = signal("posix");
  const clipboard = messageSignal(props.t);
  let mounted = true;
  let refreshPending = false;
  let recoveryPending = false;
  const active = () => mounted && sdk.active();
  const { t } = props;
  const confirmedNode = () => nodes()?.find(node => node.id === enrolled()?.node_id);
  const centerUrl = () => socketUrl(center());
  const joinCommand = () => {
    const node = confirmedNode();
    const url = centerUrl();
    if (!canEnroll() || !url || !node || refreshRequired()) return "";
    const base = `${url.protocol}//${url.host}${url.pathname.replace(/\/+$/, "")}`;
    return `aleph-server node --center=${quoteArgument(base, format())} --name=${quoteArgument(node.name, format())}`;
  };

  async function readNodes(recovery: boolean) {
    try {
      const reply = await sdk.invoke("environments.list") as { environments?: Environment[] } | null;
      if (!Array.isArray(reply?.environments)) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_node_list", args: undefined });
      if (!active()) return;
      const roster = reply.environments;
      batch(() => {
        nodes.set(roster);
        if (recovery) refreshRequired.set(false);
        if (!refreshRequired()) error.set("");
        const target = removal();
        if (target && !roster.some(node => node.id === target.id)) removal.set(null);
      });
    } catch (failure) {
      if (active()) batch(() => {
        nodes.set(null);
        removal.set(null);
        enrolled.set(null);
        clipboard.set("");
      });
      throw failure;
    }
  }

  async function perform(recovery: boolean, action?: () => Promise<void>) {
    if (!active() || pending() || (action && (refreshRequired() || nodes() === null))) return;
    pending.set(true);
    if (!refreshRequired()) error.set("");
    try {
      if (action) {
        try {
          await action();
        } catch (failure) {
          if (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE) {
            if (active()) {
              refreshRequired.set(true);
              removal.set(null);
            }
            throw new MessageError(t, { key: "gateway.panel.the_outcome_is_unknown_refresh_nodes_before_making_another_change", args: undefined });
          }
          throw failure;
        }
        if (!active()) return;
        refreshRequired.set(true);
      }
      await readNodes(recovery || Boolean(action));
    } catch (failure) {
      if (active()) error.set(failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (active()) {
        pending.set(false);
        flushRefresh();
      }
    }
  }

  function flushRefresh() {
    if (!refreshPending || pending() || !active() || connection().state !== "connected") return;
    const recovery = recoveryPending;
    refreshPending = recoveryPending = false;
    void perform(recovery);
  }

  function refresh(recovery = false) {
    refreshPending = true;
    recoveryPending ||= recovery;
    flushRefresh();
  }

  const offConnection = sdk.subscribe(state => {
    const wasConnected = connection().state === "connected";
    connection.set(state);
    if (state.state === "connected" && !wasConnected) refresh();
    else if (state.state !== "connected") batch(() => {
      nodes.set(null);
      removal.set(null);
      enrolled.set(null);
    });
  });
  const offNode = sdk.on("node.", ({ topic }) => {
    if (topic === "node.connected" || topic === "node.disconnected") refresh();
  });
  const offStale = sdk.on("connection.stale", () => refresh());
  cleanup(() => { mounted = false; offConnection(); offNode(); offStale(); });

  function enroll() {
    const nodeName = name().trim();
    if (!canEnroll() || !nodeName || removal() !== null) return;
    void perform(false, async () => {
      const result = await sdk.invoke("cluster.enroll", { node_name: nodeName, idempotency_key: newIdempotencyKey() }) as Enrollment | null;
      if (!result?.node_id) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_enrollment_result", args: undefined });
      if (!active()) return;
      batch(() => {
        enrolled.set(result);
        center.set(inferredCenter(connection().endpoint));
        clipboard.set("");
        name.set("");
      });
    });
  }

  function deregister() {
    const node = removal();
    if (!node) return;
    return perform(false, async () => {
      await sdk.invoke("cluster.deregister", { node: node.id, idempotency_key: newIdempotencyKey() });
      if (!active()) return;
      if (enrolled()?.node_id === node.id) enrolled.set(null);
      removal.set(null);
    });
  }

  async function copy() {
    const command = joinCommand();
    if (!command || pending()) return;
    try {
      const result = await Clipboard.writeText(command);
      if (active() && command === joinCommand()) clipboard.set(result === "written" ? { key: "gateway.panel.copied", args: undefined } : { key: "gateway.panel.check_the_system_clipboard_prompt", args: undefined });
    } catch {
      if (active() && command === joinCommand()) clipboard.set({ key: "gateway.panel.unable_to_copy", args: undefined });
    }
  }

  function lastSeen(value: number | null | undefined) {
    if (value == null || !Number.isFinite(value)) return t("gateway.panel.never_connected");
    if (value * 1000 >= Date.now()) return t("gateway.panel.last_seen_just_now");
    return `${t("gateway.panel.last_seen")} ${new Date(value * 1000).toLocaleString(t.locale())}`;
  }

  refresh();
  return <PanelSection title={t("gateway.panel.cluster_nodes")}>
      <PanelAction class="self-start" label={t("gateway.panel.refresh_nodes")} disabled={pending() || connection().state !== "connected"} onPress={() => refresh(true)} />
      <If when={pending() && nodes() === null}><PanelStatus message={t("gateway.panel.loading_cluster_nodes")} /></If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={nodes()}>{(rows) => <>
        <If when={rows().length === 0}><PanelEmpty text={t("gateway.panel.no_cluster_nodes")} /></If>
        <Each of={rows()} key={(node) => node.id}>{(node) => <View class="gap-1 border-t border-border pt-2">
          <Text class="text-sm font-medium text-foreground">{node().name} · {node().status === "online" ? t("gateway.panel.online") : t("gateway.panel.offline")}</Text>
          <Text class="font-mono text-xs text-muted-foreground">{node().id}</Text>
          <If when={node().version}>{(version) => <Text class="text-sm text-foreground">{t("gateway.panel.version")} {version()}</Text>}</If>
          <If when={node().status === "offline"}><Text class="text-sm text-muted-foreground">{lastSeen(node().last_seen_at)}</Text></If>
          <If when={node().tags?.length}><Text class="text-sm text-foreground">{t("gateway.panel.tags")} {node().tags?.join(", ")}</Text></If>
          <If when={node().status === "online" && node().commands?.length}><Text class="text-sm text-foreground">{t("gateway.panel.commands")} {node().commands?.map(({ name }) => name).join(", ")}</Text></If>
          <PanelAction class="self-start" label={t("gateway.panel.deregister_name", { name: String(node().name) })} tone="danger"
            disabled={pending() || refreshRequired() || removal() !== null} onPress={() => removal.set(node())} />
        </View>}</Each>
        <PanelInput placeholder={t("gateway.panel.node_name")} accessibilityLabel={t("gateway.panel.node_name")} value={name()}
          disabled={pending() || refreshRequired() || removal() !== null} onChange={({ value }) => name.set(value)} onSubmit={enroll} />
        <PanelAction class="self-start" label={t("gateway.panel.enroll_node")} tone="primary"
          disabled={!canEnroll() || pending() || refreshRequired() || removal() !== null || !name().trim()} onPress={enroll} />
      </>}</If>
      <If when={enrolled()}>{(enrollment) => <View class="gap-2 border-t border-border pt-3">
        <PanelHeading level={2}>{t("gateway.panel.join_command")}</PanelHeading>
        <Text class="text-sm text-foreground" accessibilityLiveRegion="polite">{enrollment().reused ? t("gateway.panel.existing_registration_reused") : t("gateway.panel.node_enrolled")} · {enrollment().node_id}</Text>
        <Text class="text-sm text-muted-foreground">{t("gateway.panel.use_tags_on_the_worker_to_advertise_node_tags")}</Text>
        <Text class="text-sm text-muted-foreground">{t("gateway.panel.enter_the_ws_or_wss_center_address_reachable_from_the")}</Text>
        <PanelInput accessibilityLabel={t("gateway.panel.cluster_center_address")} placeholder="wss://gateway.example/cluster"
          value={center()} onChange={({ value }) => { center.set(value); clipboard.set(""); }} />
        <If when={center().trim() && !centerUrl()}><PanelStatus error message={t("gateway.panel.enter_a_ws_or_wss_address_without_credentials_a_query")} /></If>
        <PanelSegmented label={t("gateway.panel.command_format")} testIDPrefix="Command format" choices={formats.map(({ value, label }) => ({ value, label: label(t) }))} selected={format()}
          gap="gap-2" change={value => { format.set(value); clipboard.set(""); }} />
        <If when={joinCommand()}>{(command) => <Text class="font-mono text-sm text-foreground">{command()}</Text>}</If>
        <PanelAction class="self-start" label={t("gateway.panel.copy_join_command")} disabled={pending() || !joinCommand()} onPress={() => void copy()} />
        <If when={clipboard()}><PanelStatus message={clipboard()} /></If>
      </View>}</If>
      <If when={removal()}>{(node) => <PanelDialog title={t("gateway.panel.confirm_deregister_name", { name: String(node().name) })}
        confirm={{ label: t("gateway.panel.confirm_deregistration"), tone: "danger", disabled: pending() || refreshRequired(), run: deregister }}
        cancel={{ label: t("common.cancel"), run: () => { if (!pending()) removal.set(null); } }}>
        <Text class="text-sm text-foreground">{t("gateway.panel.this_disconnects_the_node_and_revokes_its_registration")}</Text>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      </PanelDialog>}</If>
  </PanelSection>;
}
