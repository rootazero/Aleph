import { cleanup, signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type HarnessConfig = {
  display_name?: string;
  executable?: string;
  args?: string[];
  default_mode?: "oneshot" | "native_acp";
  output_format?: { type: "plain_text" } | { type: "json"; field: string };
  env?: Record<string, string>;
  cwd?: string;
  timeout_seconds?: number;
  enabled?: boolean;
};

type Harness = {
  id: string;
  display_name: string;
  available: boolean;
  enabled: boolean;
  preset?: string | null;
  config: HarnessConfig;
};

type Draft = {
  harness: Harness | null;
  id: string;
  config: HarnessConfig;
  args: string;
  timeout: string;
  env: string;
};

export function GatewayAcp(props: { sdk: PanelSdk; capabilitySettings?: CapabilitySettingsModel | null }) {
  const configured = signal<boolean | null>(null);
  const harnesses = signal<Harness[] | null>(null);
  const draft = signal<Draft | null>(null);
  const busy = signal(false);
  const uncertain = signal(false);
  const remove = signal(false);
  const error = signal<string | null>(null);
  const probe = signal<string | null>(null);
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function run(operation: () => Promise<void>) {
    if (busy() || disposed) return;
    busy.set(true);
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!disposed) error.set(failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  async function read() {
    const result = await props.sdk.invoke("config.get", { section: "acp" }) as { enabled?: boolean };
    if (typeof result?.enabled !== "boolean") throw new Error("Gateway returned an unreadable ACP configuration.");
    if (disposed) return;
    configured.set(result.enabled);
    harnesses.set(null);
    uncertain.set(false);
    if (result.enabled) {
      const rows = await props.sdk.invoke("acp.list") as Harness[];
      if (!Array.isArray(rows)) throw new Error("Gateway returned an unreadable ACP harness list.");
      if (!disposed) harnesses.set(rows);
    }
  }

  function close() {
    draft.set(null);
    remove.set(false);
    probe.set(null);
  }

  function edit(harness: Harness | null) {
    const config: HarnessConfig = harness?.config ?? { enabled: true, default_mode: "oneshot", output_format: { type: "plain_text" } };
    remove.set(false);
    probe.set(null);
    draft.set({
      harness,
      id: harness?.id ?? "",
      config,
      args: config.args?.join("\n") ?? "",
      timeout: String(config.timeout_seconds ?? 300),
      env: JSON.stringify(config.env ?? {}, null, 2),
    });
  }

  function patchConfig(patch: Partial<HarnessConfig>) {
    const current = draft();
    if (current) draft.set({ ...current, config: { ...current.config, ...patch } });
  }

  async function mutate(method: string, params: Record<string, unknown>) {
    try {
      await props.sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    } catch (failure) {
      if (!disposed && (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE)) {
        close();
        uncertain.set(true);
      }
      throw failure;
    }
    if (disposed) return;
    close();
    uncertain.set(true);
    await read();
  }

  function save(current: Draft) {
    void run(async () => {
      const timeout = Number(current.timeout);
      if (!Number.isSafeInteger(timeout) || timeout < 1) throw new Error("Enter a positive timeout in seconds.");
      let env: unknown;
      try {
        env = JSON.parse(current.env);
      } catch {
        throw new Error("Enter valid JSON for environment variables.");
      }
      if (!env || typeof env !== "object" || Array.isArray(env) || Object.values(env).some(value => typeof value !== "string")) {
        throw new Error("Enter environment variables as a JSON object with string values.");
      }
      await mutate(current.harness ? "acp.update" : "acp.create", {
        id: current.id.trim(),
        config: {
          ...current.config,
          executable: current.config.executable?.trim() || undefined,
          cwd: current.config.cwd?.trim() || undefined,
          args: current.args ? current.args.split("\n") : [],
          env,
          timeout_seconds: timeout,
        },
      });
    });
  }

  const blocked = () => busy() || uncertain();
  void run(read);
  return (
    <View class="gap-3">
      <Text class="text-lg text-foreground">ACP harnesses</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={busy()} onPress={() => { close(); void run(read); }}><Text>Refresh ACP settings</Text></Button>
        <If when={props.capabilitySettings}>
          {() => props.capabilitySettings && <CapabilityActivation model={props.capabilitySettings} kinds={["acp"]} />}
        </If>
        <If when={configured() !== null && (!props.capabilitySettings || props.capabilitySettings.unsupported())}>
          <Checkbox checked={configured() === true} disabled={blocked()} onChange={({ checked }) => {
            void run(() => mutate("config.patch", { path: "acp", patch: { enabled: checked } }));
          }}><Text>Enable ACP</Text></Checkbox>
        </If>
        <If when={harnesses() !== null}>
          <Button disabled={blocked()} onPress={() => edit(null)}><Text>New ACP harness</Text></Button>
        </If>
      </View>
      <If when={uncertain()}><Text>Refresh ACP settings to check the saved configuration.</Text></If>
      <If when={error()}>{message => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={harnesses()?.length === 0}><Text>No ACP harnesses.</Text></If>
      <Each of={harnesses() ?? []} key={harness => harness.id}>
        {harness => (
          <Button accessibilityLabel={`Open ACP harness ${harness().id}`} disabled={blocked()} onPress={() => void run(async () => {
            const result = await props.sdk.invoke("acp.get", { id: harness().id }) as Harness;
            if (result?.id !== harness().id || !result.config) throw new Error("Gateway returned an unreadable ACP harness.");
            if (!disposed) edit(result);
          })}>
            <Text>{harness().display_name || harness().id} · {harness().available ? "Available" : "Unavailable"}</Text>
          </Button>
        )}
      </Each>
      <If when={draft()}>{current => (
        <View class="gap-2">
          <Text>{current().harness ? `Edit ${current().id}` : "Create ACP harness"}</Text>
          <If when={!current().harness}>
            <Input accessibilityLabel="Harness ID" value={current().id} disabled={blocked()} onChange={({ value }) => draft.set({ ...current(), id: value })} />
          </If>
          <Input accessibilityLabel="Display name" value={current().config.display_name ?? ""} disabled={blocked()} onChange={({ value }) => patchConfig({ display_name: value })} />
          <Input accessibilityLabel="Executable" value={current().config.executable ?? ""} disabled={blocked()} autoCorrect={false} onChange={({ value }) => patchConfig({ executable: value })} />
          <Input accessibilityLabel="Arguments" placeholder="One argument per line" value={current().args} disabled={blocked()} multiline onChange={({ value }) => draft.set({ ...current(), args: value })} />
          <Input accessibilityLabel="Working directory" value={current().config.cwd ?? ""} disabled={blocked()} autoCorrect={false} onChange={({ value }) => patchConfig({ cwd: value })} />
          <Input accessibilityLabel="Timeout in seconds" value={current().timeout} disabled={blocked()} onChange={({ value }) => draft.set({ ...current(), timeout: value })} />
          <Input accessibilityLabel="Environment variables JSON" value={current().env} disabled={blocked()} multiline autoCorrect={false} autoComplete="off" onChange={({ value }) => draft.set({ ...current(), env: value })} />
          <View class="flex-row flex-wrap gap-2">
            <Checkbox checked={current().config.default_mode === "native_acp"} disabled={blocked()} onChange={({ checked }) => patchConfig({ default_mode: checked ? "native_acp" : "oneshot" })}><Text>Use native ACP protocol</Text></Checkbox>
            <Checkbox checked={current().config.enabled === true} disabled={blocked()} onChange={({ checked }) => patchConfig({ enabled: checked })}><Text>Enable harness</Text></Checkbox>
          </View>
          <If when={current().config.default_mode !== "native_acp"}>
            <Checkbox checked={current().config.output_format?.type === "json"} disabled={blocked()} onChange={({ checked }) => patchConfig({ output_format: checked ? { type: "json", field: "" } : { type: "plain_text" } })}><Text>Read result from JSON output</Text></Checkbox>
            <If when={current().config.output_format?.type === "json"}>
              <Input accessibilityLabel="JSON result field" value={(current().config.output_format as { field?: string }).field ?? ""} disabled={blocked()} onChange={({ value }) => patchConfig({ output_format: { type: "json", field: value } })} />
            </If>
          </If>
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={blocked() || !current().id.trim()} onPress={() => save(current())}><Text>Save ACP harness</Text></Button>
            <If when={current().harness}>
              <Button disabled={blocked()} onPress={() => void run(async () => {
                probe.set(null);
                const result = await props.sdk.invoke("acp.test", { id: current().id, idempotency_key: newIdempotencyKey() }) as { message?: string; success?: boolean };
                if (!disposed) probe.set(`${result?.success ? "Available" : "Unavailable"} · ${result?.message ?? "No probe result"}`);
              })}><Text>Test saved harness</Text></Button>
            </If>
            <If when={current().harness && !current().harness?.preset}>
              <Button disabled={blocked()} onPress={() => remove.set(true)}><Text>Remove ACP harness</Text></Button>
            </If>
            <Button disabled={busy()} onPress={close}><Text>Close editor</Text></Button>
          </View>
          <If when={probe()}>{message => <Text>{message()}</Text>}</If>
          <If when={remove()}>
            <Text>Remove {current().id}?</Text>
            <Button disabled={blocked()} onPress={() => void run(() => mutate("acp.delete", { id: current().id }))}><Text>Confirm removal</Text></Button>
            <Button disabled={busy()} onPress={() => remove.set(false)}><Text>Cancel removal</Text></Button>
          </If>
        </View>
      )}</If>
    </View>
  );
}
