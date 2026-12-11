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
  { value: "posix", label: "POSIX shell", chinese: "POSIX Shell" },
  { value: "powershell", label: "PowerShell", chinese: "PowerShell" },
];

function quoteArgument(value: string, format: string) {
  const escaped = format === "powershell"
    ? value.replace(/['‘’‚‛]/g, mark => mark + mark)
    : value.replace(/'/g, "'\\''");
  return `'${escaped}'`;
}

export function GatewayServiceConnection(props: {
  connection: () => ConnectionState; onReconnect: () => void; chinese: () => boolean;
}) {
  const { connection } = props;
  const tr = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const endpoint = () => {
    try { return new URL(connection().endpoint); } catch { return null; }
  };
  const connectionType = () => {
    if (connection().endpoint === "desktop-ipc") return tr("Local · Desktop IPC", "本地 · 桌面 IPC");
    const hostname = endpoint()?.hostname;
    if (!hostname) return tr("Connection type unavailable", "无法识别连接类型");
    return loopback(hostname) ? tr("Local network", "本地网络") : tr("Remote network", "远程网络");
  };
  const stateLabels = { connected: "已连接", connecting: "正在连接", disconnected: "已断开", unavailable: "不可用" };
  return <PanelSection title={tr("Service Connection", "服务连接")}>
    <Text class="text-sm text-foreground">{tr(`Gateway connection: ${connection().state}`, `网关连接：${stateLabels[connection().state]}`)}</Text>
    <Text class="text-sm text-foreground">{connectionType()}</Text>
    <If when={connection().endpoint !== "desktop-ipc"}><Text class="text-sm text-muted-foreground">{endpoint()?.host || tr("Unavailable", "不可用")}</Text></If>
    <PanelAction class="self-start" label={tr("Reconnect to Aleph", "重新连接 Aleph")} onPress={props.onReconnect} />
  </PanelSection>;
}

export function GatewayNetwork(props: { sdk: PanelSdk; chinese: () => boolean; networkAvailable?: () => boolean }) {
  const canEnroll = () => props.networkAvailable?.() ?? true;
  const { sdk } = props;
  const nodes = signal<Environment[] | null>(null);
  const connection = signal(sdk.connection());
  const name = signal("");
  const pending = signal(false);
  const refreshRequired = signal(false);
  const removal = signal<Environment | null>(null);
  const error = signal<string | null>(null);
  const enrolled = signal<Enrollment | null>(null);
  const center = signal("");
  const format = signal("posix");
  const clipboard = signal("");
  let mounted = true;
  let refreshPending = false;
  let recoveryPending = false;
  const active = () => mounted && sdk.active();
  const tr = (english: string, chinese: string) => props.chinese() ? chinese : english;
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
      if (!Array.isArray(reply?.environments)) throw new Error(tr("Gateway returned an unreadable node list.", "网关返回了无法读取的节点列表。"));
      if (!active()) return;
      const roster = reply.environments;
      batch(() => {
        nodes.set(roster);
        if (recovery) refreshRequired.set(false);
        if (!refreshRequired()) error.set(null);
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
    if (!refreshRequired()) error.set(null);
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
            throw new Error(tr("The outcome is unknown. Refresh nodes before making another change.", "操作结果未知，请刷新节点后再进行修改。"));
          }
          throw failure;
        }
        if (!active()) return;
        refreshRequired.set(true);
      }
      await readNodes(recovery || Boolean(action));
    } catch (failure) {
      if (active()) error.set(failure instanceof Error ? failure.message : String(failure));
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
      if (!result?.node_id) throw new Error(tr("Gateway returned an unreadable enrollment result.", "网关返回了无法读取的登记结果。"));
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
      if (active() && command === joinCommand()) clipboard.set(result === "written" ? tr("Copied.", "已复制。") : tr("Check the system clipboard prompt.", "请查看系统剪贴板提示。"));
    } catch {
      if (active() && command === joinCommand()) clipboard.set(tr("Unable to copy.", "无法复制。"));
    }
  }

  function lastSeen(value: number | null | undefined) {
    if (value == null || !Number.isFinite(value)) return tr("Never connected", "从未连接");
    if (value * 1000 >= Date.now()) return tr("Last seen just now", "最近在线：刚刚");
    return `${tr("Last seen", "最近在线")} ${new Date(value * 1000).toLocaleString(tr("en-US", "zh-CN"))}`;
  }

  refresh();
  return <PanelSection title={tr("Cluster nodes", "集群节点")}>
      <PanelAction class="self-start" label={tr("Refresh nodes", "刷新节点")} disabled={pending() || connection().state !== "connected"} onPress={() => refresh(true)} />
      <If when={pending() && nodes() === null}><PanelStatus message={tr("Loading cluster nodes…", "正在加载集群节点…")} /></If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <If when={nodes()}>{(rows) => <>
        <If when={rows().length === 0}><PanelEmpty text={tr("No cluster nodes", "暂无集群节点")} /></If>
        <Each of={rows()} key={(node) => node.id}>{(node) => <View class="gap-1 border-t border-border pt-2">
          <Text class="text-sm font-medium text-foreground">{node().name} · {tr(node().status, node().status === "online" ? "在线" : "离线")}</Text>
          <Text class="font-mono text-xs text-muted-foreground">{node().id}</Text>
          <If when={node().version}>{(version) => <Text class="text-sm text-foreground">{tr("Version", "版本")} {version()}</Text>}</If>
          <If when={node().status === "offline"}><Text class="text-sm text-muted-foreground">{lastSeen(node().last_seen_at)}</Text></If>
          <If when={node().tags?.length}><Text class="text-sm text-foreground">{tr("Tags:", "标签：")} {node().tags?.join(", ")}</Text></If>
          <If when={node().status === "online" && node().commands?.length}><Text class="text-sm text-foreground">{tr("Commands:", "命令：")} {node().commands?.map(({ name }) => name).join(", ")}</Text></If>
          <PanelAction class="self-start" label={tr(`Deregister ${node().name}`, `注销 ${node().name}`)} tone="danger"
            disabled={pending() || refreshRequired() || removal() !== null} onPress={() => removal.set(node())} />
        </View>}</Each>
        <PanelInput placeholder={tr("Node name", "节点名称")} accessibilityLabel={tr("Node name", "节点名称")} value={name()}
          disabled={pending() || refreshRequired() || removal() !== null} onChange={({ value }) => name.set(value)} onSubmit={enroll} />
        <PanelAction class="self-start" label={tr("Enroll node", "登记节点")} tone="primary"
          disabled={!canEnroll() || pending() || refreshRequired() || removal() !== null || !name().trim()} onPress={enroll} />
      </>}</If>
      <If when={enrolled()}>{(enrollment) => <View class="gap-2 border-t border-border pt-3">
        <PanelHeading level={2}>{tr("Join command", "接入命令")}</PanelHeading>
        <Text class="text-sm text-foreground" accessibilityLiveRegion="polite">{enrollment().reused ? tr("Existing registration reused", "已复用现有登记") : tr("Node enrolled", "节点已登记")} · {enrollment().node_id}</Text>
        <Text class="text-sm text-muted-foreground">{tr("Use --tags on the worker to advertise node tags.", "在工作节点使用 --tags 声明节点标签。")}</Text>
        <Text class="text-sm text-muted-foreground">{tr("Enter the ws or wss center address reachable from the worker.", "输入工作节点可访问的 ws 或 wss 中心地址。")}</Text>
        <PanelInput accessibilityLabel={tr("Cluster center address", "集群中心地址")} placeholder="wss://gateway.example/cluster"
          value={center()} onChange={({ value }) => { center.set(value); clipboard.set(""); }} />
        <If when={center().trim() && !centerUrl()}><PanelStatus error message={tr("Enter a ws or wss address without credentials, a query, or a fragment.", "请输入不带凭据、查询参数或片段的 ws 或 wss 地址。")} /></If>
        <PanelSegmented label="Command format" chineseLabel="命令格式" chinese={props.chinese()} choices={formats} selected={format()}
          gap="gap-2" change={value => { format.set(value); clipboard.set(""); }} />
        <If when={joinCommand()}>{(command) => <Text class="font-mono text-sm text-foreground">{command()}</Text>}</If>
        <PanelAction class="self-start" label={tr("Copy join command", "复制接入命令")} disabled={pending() || !joinCommand()} onPress={() => void copy()} />
        <If when={clipboard()}><PanelStatus message={clipboard()} /></If>
      </View>}</If>
      <If when={removal()}>{(node) => <PanelDialog title={tr(`Deregister ${node().name}?`, `注销 ${node().name}？`)}
        confirm={{ label: tr("Confirm deregistration", "确认注销"), tone: "danger", disabled: pending() || refreshRequired(), run: deregister }}
        cancel={{ label: tr("Cancel", "取消"), run: () => { if (!pending()) removal.set(null); } }}>
        <Text class="text-sm text-foreground">{tr("This disconnects the node and revokes its registration.", "节点将断开连接，登记也会撤销。")}</Text>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      </PanelDialog>}</If>
  </PanelSection>;
}
