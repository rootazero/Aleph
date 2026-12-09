import { cleanup, computed, Scroll, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { CapabilityStatus, CapabilityToggle, type CapabilitySettingsModel } from "./CapabilityActivation";
import { PanelAction, PanelCheck, PanelEmpty, PanelField, PanelInput, PanelRow, PanelSection, PanelStatus } from "../ui";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type McpServer = {
  id: string;
  name: string;
  command: string;
  args?: string[];
  env?: Record<string, string>;
  enabled: boolean;
  requires_runtime?: string;
  usage?: { calls?: number; idle_days?: number };
};
type EnvironmentField = { id: number; key: string; value: string };
type Draft = {
  server: McpServer | null;
  name: string;
  command: string;
  args: string;
  enabled: boolean;
  env: EnvironmentField[];
};

function newDraft(server: McpServer | null = null): Draft {
  return {
    server,
    name: server?.name ?? "",
    command: server?.command ?? "",
    args: server?.args?.join("\n") ?? "",
    enabled: server?.enabled ?? true,
    env: Object.entries(server?.env ?? {}).map(([key, value], id) => ({ id, key, value })),
  };
}

function secretField(name: string) {
  // Match the Core readback redaction policy for the input type.
  return /KEY|SECRET|TOKEN|PASSWORD|PASS|CREDENTIAL/i.test(name);
}

function unknownOutcome(error: unknown) {
  return !(error instanceof RpcError) || error.code === HOST_UNAVAILABLE ||
    (error.data as { reason?: string } | null)?.reason === "mcp_config_outcome_unknown";
}

function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

export function GatewayMcp(props: {
  sdk: PanelSdk;
  capabilities: CapabilitySettingsModel | null;
  chinese: () => boolean;
}) {
  const l = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const servers = signal<McpServer[] | null>(null);
  const draft = signal(newDraft());
  // The editor must stay mounted as field values change.
  const editing = signal(false);
  const removing = signal<McpServer | null>(null);
  const busy = signal(false);
  const needsRefresh = signal(false);
  const readError = signal("");
  const actionError = signal("");
  let fieldId = 0;
  let revision = 0;
  let pendingRefresh = false;
  let disposed = false;

  function close() {
    editing.set(false);
    removing.set(null);
    draft.set(newDraft());
    actionError.set("");
  }

  async function run(operation: () => Promise<void>) {
    if (busy() || disposed) return;
    busy.set(true);
    try {
      await operation();
    } catch (failure) {
      if (!disposed) actionError.set(errorMessage(failure));
    } finally {
      if (!disposed) {
        busy.set(false);
        if (pendingRefresh) refresh();
      }
    }
  }

  function refresh() {
    if (disposed) return;
    const request = ++revision;
    pendingRefresh = busy();
    if (pendingRefresh) return;
    readError.set("");
    void run(async () => {
      try {
        const result = await props.sdk.invoke("mcp_config.list") as { servers?: McpServer[] };
        if (!Array.isArray(result?.servers)) throw new Error(l("Gateway returned an unreadable MCP server list.", "Gateway 返回了无法读取的 MCP 服务列表。"));
        if (disposed || request !== revision) return;
        servers.set(result.servers);
        if (needsRefresh()) close();
        needsRefresh.set(false);
      } catch (failure) {
        if (!disposed && request === revision) readError.set(errorMessage(failure));
      }
    });
  }

  function edit(server: McpServer | null) {
    actionError.set("");
    const current = newDraft(server);
    fieldId = current.env.length;
    draft.set(current);
    editing.set(true);
  }

  function open(id: string) {
    actionError.set("");
    void run(async () => {
      const result = await props.sdk.invoke("mcp_config.get", { id }) as { server?: McpServer };
      if (result?.server?.id !== id) throw new Error(l("Gateway returned an unreadable MCP server.", "Gateway 返回了无法读取的 MCP 服务。"));
      if (!disposed) edit(result.server);
    });
  }

  function patch(fields: Partial<Draft>) {
    draft.set({ ...draft(), ...fields });
  }

  function changeEnv(id: number, fields: Partial<EnvironmentField>) {
    patch({ env: draft().env.map(field => field.id === id ? { ...field, ...fields } : field) });
  }

  function mutate(method: string, params: Record<string, unknown>) {
    actionError.set("");
    void run(async () => {
      try {
        await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
      } catch (failure) {
        if (!disposed && unknownOutcome(failure)) {
          needsRefresh.set(true);
          throw new Error(l("The MCP change may have reached the Gateway. Refresh to check the saved state.", "Gateway 可能已收到 MCP 变更。请刷新以确认保存状态。"));
        }
        throw failure;
      }
      if (disposed) return;
      close();
      needsRefresh.set(true);
      refresh();
      void props.capabilities?.refresh();
    });
  }

  function save(current: Draft) {
    const entries = current.env.map(({ key, value }) => [key.trim(), value] as const);
    if (entries.some(([key]) => !key) || new Set(entries.map(([key]) => key)).size !== entries.length) {
      actionError.set(l("Enter a distinct name for each environment variable.", "请为每个环境变量填写不同的名称。"));
      return;
    }
    const args = current.server?.args?.join("\n") === current.args
      ? current.server.args
      : current.args.split(/\r?\n/).filter(value => value.length > 0);
    const config = {
      command: current.command.trim(),
      args,
      env: Object.fromEntries(entries),
      enabled: current.enabled,
      ...(current.server?.requires_runtime === undefined ? {} : { requires_runtime: current.server.requires_runtime }),
    };
    if (current.server) mutate("mcp_config.update", { id: current.server.id, config });
    else mutate("mcp_config.create", { name: current.name.trim(), config });
  }

  function cancelRemoval() {
    actionError.set("");
    removing.set(null);
  }

  const openDialog = () => editing() || removing() !== null;
  const dialogTitle = () => {
    const target = removing();
    if (target) return l(`Remove ${target.name}?`, `移除 ${target.name}？`);
    const current = draft();
    return current.server ? l(`Edit ${current.name}`, `编辑 ${current.name}`) : l("Create MCP server", "新增 MCP 服务");
  };
  const disabled = () => busy() || needsRefresh();
  const availability = computed(() => new Map(props.capabilities?.items().filter(item => item.kind === "mcp").map(item => [item.id, item])));
  const extra = computed(() => {
    const ids = new Set(servers()?.map(server => `mcp:${server.id}`));
    return [...availability().values()].filter(item => !ids.has(item.id));
  });
  const availableLabel = (label: string) => l(`Available to agents: ${label}`, `允许智能体使用：${label}`);
  const unsubscribeConfig = props.sdk.on("config.changed", refresh);
  const unsubscribeStale = props.sdk.on("connection.stale", refresh);
  cleanup(() => {
    disposed = true;
    unsubscribeConfig();
    unsubscribeStale();
  });
  refresh();

  return (
    <View class="gap-3">
      <Text class="text-muted-foreground">{l("Manage Model Context Protocol servers and choose which servers agents can use.", "管理 Model Context Protocol 服务，并选择智能体可以使用的服务。")}</Text>
      <PanelRow>
        <PanelAction label={l("Refresh MCP servers", "刷新 MCP 服务")} disabled={busy()} onPress={refresh} />
        <PanelAction tone="primary" label={l("New MCP server", "新增 MCP 服务")}
          disabled={disabled() || servers() === null || !!readError()} onPress={() => edit(null)} />
      </PanelRow>
      <If when={readError()}>{message => <PanelStatus error message={message()} />}</If>
      <If when={actionError() && !openDialog()}><PanelStatus error message={actionError()} /></If>
      <If when={servers() === null && busy() && !readError()}><PanelStatus message={l("Loading MCP servers…", "正在加载 MCP 服务…")} /></If>
      <If when={servers()?.length === 0 && !readError()}>
        <PanelEmpty text={l("No MCP servers.", "暂无 MCP 服务。")} />
      </If>
      <If when={props.capabilities}>{model => <CapabilityStatus model={model()} chinese={props.chinese()} />}</If>
      <Each of={servers() ?? []} key={server => server.id}>
        {server => (
          <PanelSection title={server().name}>
            <Text class="text-sm text-muted-foreground">{server().command ? [server().command, ...(server().args ?? [])].join(" ") : l("Remote connection", "远程连接")}</Text>
            <PanelRow>
              <Text class="text-sm text-muted-foreground">{server().enabled ? l("Automatic discovery", "自动发现") : l("On-demand discovery", "按需发现")}</Text>
              <Text class="rounded-(--radius) bg-muted px-2 py-1 text-xs text-muted-foreground">{usageLabel(server().usage, props.chinese())}</Text>
            </PanelRow>
            <If when={props.capabilities}>{model => (
              <If when={availability().get(`mcp:${server().id}`)}>{item => (
                <CapabilityToggle model={model()} item={item()} label={availableLabel(item().label)} chinese={props.chinese()} />
              )}</If>
            )}</If>
            <PanelRow>
              <PanelAction accessibilityLabel={l(`Open MCP server ${server().id}`, `打开 MCP 服务 ${server().id}`)} label={l("Edit", "编辑")}
                disabled={disabled()} onPress={() => open(server().id)} />
              <PanelAction tone="danger" accessibilityLabel={l(`Remove MCP server ${server().id}`, `移除 MCP 服务 ${server().id}`)} label={l("Remove", "移除")}
                disabled={disabled()} onPress={() => { actionError.set(""); removing.set(server()); }} />
            </PanelRow>
          </PanelSection>
        )}
      </Each>
      <If when={props.capabilities}>{model => (
        <If when={extra().length > 0}>
          <PanelSection title={l("Other MCP servers", "其他 MCP 服务")}>
            <Each of={extra()} key={item => item.id}>
              {item => <CapabilityToggle model={model()} item={item()} chinese={props.chinese()} />}
            </Each>
          </PanelSection>
        </If>
      )}</If>
      <If when={openDialog()}>{() => (
        <Dialog open animation="none" accessibilityLabel={dialogTitle()} role={removing() ? "alertdialog" : "dialog"}
          closeOnEscape={!busy()} closeOnSwipe={!busy()} closeOnBackdropPress={!busy()} onOpenChange={({ open }) => { if (!open) close(); }}
          backdropClass="bg-background/75" class="h-full w-full">
          <View class="flex-1 items-center justify-center px-4 py-4">
            <Scroll class="max-h-full w-full max-w-2xl" scrollbar>
              <PanelSection gap="gap-3">
                <Text class="text-lg font-medium text-foreground">{dialogTitle()}</Text>
                <If when={actionError()}>{message => <PanelStatus error message={message()} />}</If>
                <If when={needsRefresh()}>
                  <PanelAction class="self-start" label={l("Refresh MCP servers", "刷新 MCP 服务")} disabled={busy()} onPress={refresh} />
                  <If when={readError()}>{message => <PanelStatus error message={message()} />}</If>
                </If>
                <If when={removing()}>{server => (
                  <>
                    <Text class="text-sm text-muted-foreground">{l("This removes the saved MCP server definition and its usage history.", "此操作会移除已保存的 MCP 服务定义及其用量记录。")}</Text>
                    <PanelRow>
                      <PanelAction tone="danger" label={l("Confirm removal", "确认移除")} disabled={disabled()}
                        onPress={() => mutate("mcp_config.delete", { id: server().id })} />
                      <PanelAction tone="quiet" label={l("Cancel removal", "取消移除")} disabled={busy()} onPress={cancelRemoval} />
                    </PanelRow>
                  </>
                )}</If>
                <If when={editing() && !removing()}>{() => (
                  <>
                    <If when={!draft().server}>
                      <PanelField label={l("Server name", "服务名称")}>
                        <PanelInput accessibilityLabel={l("Server name", "服务名称")} value={draft().name} disabled={disabled()} onChange={({ value }) => patch({ name: value })} />
                      </PanelField>
                      <PanelCheck label={l("Discover automatically", "自动发现")} checked={draft().enabled} disabled={disabled()}
                        change={(checked) => patch({ enabled: checked })} />
                    </If>
                    <If when={draft().server?.command !== ""}>
                      <PanelField label={l("Command", "命令")}>
                        <PanelInput accessibilityLabel={l("Command", "命令")} value={draft().command} autoCorrect={false} disabled={disabled()} onChange={({ value }) => patch({ command: value })} />
                      </PanelField>
                      <PanelField label={l("Arguments", "参数")}>
                        <PanelInput accessibilityLabel={l("Arguments", "参数")} placeholder={l("One argument per line", "每行一个参数")} value={draft().args} multiline disabled={disabled()} onChange={({ value }) => patch({ args: value })} />
                      </PanelField>
                    </If>
                    <Text class="text-sm font-medium text-foreground">{l("Environment variables", "环境变量")}</Text>
                    <Each of={draft().env} key={field => field.id}>
                      {(field, index) => (
                        <View class="gap-1">
                          <PanelInput accessibilityLabel={l(`Environment key ${index() + 1}`, `环境变量名称 ${index() + 1}`)} placeholder={l("Variable name", "变量名称")} value={field().key} autoCorrect={false} disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { key: value })} />
                          <PanelInput accessibilityLabel={l(`Environment value ${index() + 1}`, `环境变量值 ${index() + 1}`)} placeholder={draft().server && secretField(field().key) ? l("Leave blank to keep the saved value", "留空以保留已保存的值") : l("Value", "值")} value={field().value} masked={secretField(field().key)} autoComplete="off" disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { value })} />
                          <PanelAction tone="quiet" class="self-start" label={l("Remove variable", "移除变量")} disabled={disabled()}
                            onPress={() => patch({ env: draft().env.filter(entry => entry.id !== field().id) })} />
                        </View>
                      )}
                    </Each>
                    <PanelAction class="self-start" label={l("Add environment variable", "添加环境变量")} disabled={disabled()}
                      onPress={() => patch({ env: [...draft().env, { id: ++fieldId, key: "", value: "" }] })} />
                    <PanelRow>
                      <PanelAction tone="primary" label={l("Save MCP server", "保存 MCP 服务")}
                        disabled={disabled() || !draft().name.trim() || (!draft().command.trim() && draft().server?.command !== "")} onPress={() => save(draft())} />
                      <If when={draft().server}>{server => (
                        <PanelAction tone="danger" label={l("Remove MCP server", "移除 MCP 服务")} disabled={disabled()}
                          onPress={() => { actionError.set(""); removing.set(server()); }} />
                      )}</If>
                      <PanelAction tone="quiet" label={l("Close editor", "关闭编辑器")} disabled={busy()} onPress={close} />
                    </PanelRow>
                  </>
                )}</If>
              </PanelSection>
            </Scroll>
          </View>
        </Dialog>
      )}</If>
    </View>
  );
}

function usageLabel(usage: McpServer["usage"], chinese: boolean) {
  const calls = usage?.calls;
  if (calls === undefined) return chinese ? "用量未知" : "Usage unavailable";
  const count = chinese ? `${calls} 次调用` : `${calls} ${calls === 1 ? "call" : "calls"}`;
  const days = usage?.idle_days;
  if (days == null) return count;
  return `${count} · ${chinese ? `闲置 ${days} 天` : `${days} idle ${days === 1 ? "day" : "days"}`}`;
}
