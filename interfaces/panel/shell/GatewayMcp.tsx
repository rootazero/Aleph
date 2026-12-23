import { type Translator, MessageError, messageSignal } from "../i18n";
import { cleanup, computed, signal, Text, View } from "nsh";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { CapabilityStatus, CapabilityToggle, type CapabilitySettingsModel } from "./CapabilityActivation";
import { PanelAction, PanelCheck, PanelEmpty, PanelField, PanelInput, PanelDialog, PanelRow, PanelSection, PanelSheet, PanelStatus } from "../ui";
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
  return error instanceof MessageError ? error.ref : error instanceof Error ? error.message : String(error);
}

export function GatewayMcp(props: {
  sdk: PanelSdk;
  capabilities: CapabilitySettingsModel | null;
  t: Translator;
}) {
  const servers = signal<McpServer[] | null>(null);
  const draft = signal(newDraft());
  // The editor must stay mounted as field values change.
  const editing = signal(false);
  const removing = signal<McpServer | null>(null);
  const busy = signal(false);
  const needsRefresh = signal(false);
  const readError = messageSignal(props.t);
  const actionError = messageSignal(props.t);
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
        if (!Array.isArray(result?.servers)) throw new MessageError(props.t, { key: "extensions.panel.gateway_returned_an_unreadable_mcp_server_list", args: undefined });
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
      if (result?.server?.id !== id) throw new MessageError(props.t, { key: "extensions.panel.gateway_returned_an_unreadable_mcp_server", args: undefined });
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
    return run(async () => {
      try {
        await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
      } catch (failure) {
        if (!disposed && unknownOutcome(failure)) {
          needsRefresh.set(true);
          throw new MessageError(props.t, { key: "extensions.panel.the_mcp_change_may_have_reached_the_gateway_refresh", args: undefined });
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
      actionError.set(({ key: "extensions.panel.enter_a_distinct_name_for_each_environment_variable", args: undefined } as const));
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
    if (target) return props.t("extensions.panel.confirm_remove_name", { name: String(target.name) });
    const current = draft();
    return current.server ? props.t("extensions.panel.edit_name", { name: String(current.name) }) : props.t("extensions.panel.create_mcp_server");
  };
  const disabled = () => busy() || needsRefresh();
  const availability = computed(() => new Map(props.capabilities?.items().filter(item => item.kind === "mcp").map(item => [item.id, item])));
  const extra = computed(() => {
    const ids = new Set(servers()?.map(server => `mcp:${server.id}`));
    return [...availability().values()].filter(item => !ids.has(item.id));
  });
  const availableLabel = (label: string) => props.t("extensions.panel.available_to_agents_label", { label: String(label) });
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
      <Text class="text-muted-foreground">{props.t("extensions.panel.manage_model_context_protocol_servers_and_choose_which_servers")}</Text>
      <PanelRow>
        <PanelAction label={props.t("extensions.panel.refresh_mcp_servers")} disabled={busy()} onPress={refresh} />
        <PanelAction tone="primary" label={props.t("extensions.panel.new_mcp_server")}
          disabled={disabled() || servers() === null || !!readError()} onPress={() => edit(null)} />
      </PanelRow>
      <If when={readError()}>{message => <PanelStatus error message={message()} />}</If>
      <If when={actionError() && !openDialog()}><PanelStatus error message={actionError()} /></If>
      <If when={servers() === null && busy() && !readError()}><PanelStatus message={props.t("extensions.panel.loading_mcp_servers")} /></If>
      <If when={servers()?.length === 0 && !readError()}>
        <PanelEmpty text={props.t("extensions.panel.no_mcp_servers")} />
      </If>
      <If when={props.capabilities}>{model => <CapabilityStatus model={model()} t={props.t} />}</If>
      <Each of={servers() ?? []} key={server => server.id}>
        {server => (
          <PanelSection title={server().name}>
            <Text class="text-sm text-muted-foreground">{server().command ? [server().command, ...(server().args ?? [])].join(" ") : props.t("extensions.panel.remote_connection")}</Text>
            <PanelRow>
              <Text class="text-sm text-muted-foreground">{server().enabled ? props.t("extensions.panel.automatic_discovery") : props.t("extensions.panel.on_demand_discovery")}</Text>
              <Text class="rounded-(--radius) bg-muted px-2 py-1 text-xs text-muted-foreground">{usageLabel(server().usage, props.t)}</Text>
            </PanelRow>
            <If when={props.capabilities}>{model => (
              <If when={availability().get(`mcp:${server().id}`)}>{item => (
                <CapabilityToggle model={model()} item={item()} label={availableLabel(item().label)} t={props.t} />
              )}</If>
            )}</If>
            <PanelRow>
              <PanelAction accessibilityLabel={props.t("extensions.panel.open_mcp_server_id", { id: String(server().id) })} label={props.t("extensions.panel.edit")}
                disabled={disabled()} onPress={() => open(server().id)} />
              <PanelAction tone="danger" accessibilityLabel={props.t("extensions.panel.remove_mcp_server_id", { id: String(server().id) })} label={props.t("extensions.panel.remove")}
                disabled={disabled()} onPress={() => { actionError.set(""); removing.set(server()); }} />
            </PanelRow>
          </PanelSection>
        )}
      </Each>
      <If when={props.capabilities}>{model => (
        <If when={extra().length > 0}>
          <PanelSection title={props.t("extensions.panel.other_mcp_servers")}>
            <Each of={extra()} key={item => item.id}>
              {item => <CapabilityToggle model={model()} item={item()} t={props.t} />}
            </Each>
          </PanelSection>
        </If>
      )}</If>
      <If when={removing()} else={
        <If when={editing()}>{() => (
          <PanelSheet title={dialogTitle()} busy={busy()} close={close} footer={
            <PanelRow>
              <PanelAction tone="primary" label={props.t("extensions.panel.save_mcp_server")}
                disabled={disabled() || !draft().name.trim() || (!draft().command.trim() && draft().server?.command !== "")} onPress={() => save(draft())} />
              <If when={draft().server}>{server => (
                <PanelAction tone="danger" label={props.t("extensions.panel.remove_mcp_server")} disabled={disabled()}
                  onPress={() => { actionError.set(""); removing.set(server()); }} />
              )}</If>
              <PanelAction tone="quiet" label={props.t("extensions.panel.close_editor")} disabled={busy()} onPress={close} />
            </PanelRow>
          }>
            <If when={actionError()}>{message => <PanelStatus error message={message()} />}</If>
            <If when={needsRefresh()}>
              <PanelAction class="self-start" label={props.t("extensions.panel.refresh_mcp_servers")} disabled={busy()} onPress={refresh} />
              <If when={readError()}>{message => <PanelStatus error message={message()} />}</If>
            </If>
            <If when={!draft().server}>
              <PanelField label={props.t("extensions.panel.server_name")}>
                <PanelInput accessibilityLabel={props.t("extensions.panel.server_name")} value={draft().name} disabled={disabled()} onChange={({ value }) => patch({ name: value })} />
              </PanelField>
              <PanelCheck label={props.t("extensions.panel.discover_automatically")} checked={draft().enabled} disabled={disabled()}
                change={(checked) => patch({ enabled: checked })} />
            </If>
            <If when={draft().server?.command !== ""}>
              <PanelField label={props.t("extensions.panel.command")}>
                <PanelInput accessibilityLabel={props.t("extensions.panel.command")} value={draft().command} autoCorrect={false} disabled={disabled()} onChange={({ value }) => patch({ command: value })} />
              </PanelField>
              <PanelField label={props.t("extensions.panel.arguments")}>
                <PanelInput accessibilityLabel={props.t("extensions.panel.arguments")} placeholder={props.t("extensions.panel.one_argument_per_line")} value={draft().args} multiline disabled={disabled()} onChange={({ value }) => patch({ args: value })} />
              </PanelField>
            </If>
            <Text class="text-sm font-medium text-foreground">{props.t("extensions.panel.environment_variables")}</Text>
            <Each of={draft().env} key={field => field.id}>
              {(field, index) => (
                <View class="gap-1">
                  <PanelInput accessibilityLabel={props.t("extensions.panel.environment_key_index", { index: String(index() + 1) })} placeholder={props.t("extensions.panel.variable_name")} value={field().key} autoCorrect={false} disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { key: value })} />
                  <PanelInput accessibilityLabel={props.t("extensions.panel.environment_value_index", { index: String(index() + 1) })} placeholder={draft().server && secretField(field().key) ? props.t("extensions.panel.leave_blank_to_keep_the_saved_value") : props.t("extensions.panel.value")} value={field().value} masked={secretField(field().key)} autoComplete="off" disabled={disabled()} onChange={({ value }) => changeEnv(field().id, { value })} />
                  <PanelAction tone="quiet" class="self-start" label={props.t("extensions.panel.remove_variable")} disabled={disabled()}
                    onPress={() => patch({ env: draft().env.filter(entry => entry.id !== field().id) })} />
                </View>
              )}
            </Each>
            <PanelAction class="self-start" label={props.t("extensions.panel.add_environment_variable")} disabled={disabled()}
              onPress={() => patch({ env: [...draft().env, { id: ++fieldId, key: "", value: "" }] })} />
          </PanelSheet>
        )}</If>
      }>{server => (
        <PanelDialog title={dialogTitle()}
          confirm={{ label: props.t("extensions.panel.confirm_removal"), tone: "danger", disabled: disabled(),
            run: () => mutate("mcp_config.delete", { id: server().id }) }}
          cancel={{ label: props.t("extensions.panel.cancel_removal"), run: cancelRemoval }}>
          <Text class="text-sm text-muted-foreground">{props.t("extensions.panel.this_removes_the_saved_mcp_server_definition_and_its")}</Text>
          <If when={actionError()}>{message => <PanelStatus error message={message()} />}</If>
          <If when={needsRefresh()}>
            <PanelAction class="self-start" label={props.t("extensions.panel.refresh_mcp_servers")} disabled={busy()} onPress={refresh} />
            <If when={readError()}>{message => <PanelStatus error message={message()} />}</If>
          </If>
        </PanelDialog>
      )}</If>
    </View>
  );
}

function usageLabel(usage: McpServer["usage"], t: Translator) {
  const calls = usage?.calls;
  if (calls === undefined) return t("extensions.panel.usage_unavailable");
  const count = t("extensions.panel.calls", { count: calls });
  const days = usage?.idle_days;
  return days == null ? count : count + " · " + t("extensions.panel.idle_days", { days });
}
