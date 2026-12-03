import { signal, Text, View } from "nsh";
import { Button, Checkbox, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type BrowserSettings = {
  default_driver: string;
  headless: boolean;
  devtools_profile: string;
  block_private: boolean;
  blocked_domains: string[];
  allowed_domains: string[];
  nav_timeout_secs: number;
  action_timeout_secs: number;
  block_secrets_in_url?: boolean;
  block_secrets_in_input?: boolean;
  redact_secrets_in_content?: boolean;
  headless_shadowed_by?: string[];
};
type Runtime = { name: string; status: string; supported_on_current_os: boolean };
const checks = [
  { key: "headless", label: "Run managed browsers headless" },
  { key: "block_private", label: "Block private network access" },
  { key: "block_secrets_in_url", label: "Block credentials in URLs" },
  { key: "block_secrets_in_input", label: "Block credentials in page input" },
  { key: "redact_secrets_in_content", label: "Redact credentials in page content" },
] as const;
const drivers: Record<string, string> = { managed: "Managed browser", existing_session: "Existing Chrome session", cdp: "CDP browser" };
const domainList = (text: string) => text.split(",").map((part) => part.trim()).filter(Boolean);

export function GatewayBrowser({ sdk }: { sdk: PanelSdk }) {
  const config = signal<BrowserSettings | null>(null);
  const runtime = signal<Runtime[] | null>(null);
  const runtimeError = signal<string | null>(null);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const pending = signal(false);
  const unavailable = signal(false);
  const blocked = signal("");
  const allowed = signal("");
  const navigation = signal("");
  const action = signal("");
  const disabled = () => pending() || unavailable();
  const required = (): string[] | null => {
    const current = config();
    return current ? PanelModel.browserRequiredRuntimes(current.default_driver) as string[] | null : null;
  };
  const runtimeStatus = () => {
    const names = required();
    const rows = runtime();
    if (!names) return "Runtime requirements are unknown for this driver.";
    if (names.length === 0) return "Aleph installs no runtime for this driver.";
    if (runtimeError()) return `Runtime status unavailable. ${runtimeError()}`;
    if (!rows) return "Checking browser runtimes…";
    const missing = names.filter((name) => {
      const row = rows.find((entry) => entry.name === name);
      return !row || (row.supported_on_current_os && row.status !== "ready");
    });
    return missing.length ? `Browser runtimes unavailable: ${missing.join(", ")}` : "Browser runtimes are ready.";
  };

  async function read() {
    const current = await sdk.invoke("browser_config.get") as BrowserSettings;
    if (!sdk.active()) return;
    config.set(current);
    blocked.set(current.blocked_domains.join(", "));
    allowed.set(current.allowed_domains.join(", "));
    navigation.set(String(current.nav_timeout_secs));
    action.set(String(current.action_timeout_secs));
    unavailable.set(false);
  }

  async function perform(write: boolean) {
    const draft = config();
    if (!sdk.active() || pending() || (write && (!draft || unavailable()))) return;
    pending.set(true);
    error.set(null);
    notice.set(null);
    let saved = false;
    try {
      if (write && draft) {
        const nav = Number(navigation());
        const timeout = Number(action());
        if (!Number.isSafeInteger(nav) || nav <= 0 || !Number.isSafeInteger(timeout) || timeout <= 0) {
          throw new Error("Enter positive timeouts in whole seconds.");
        }
        const { headless_shadowed_by, ...fields } = draft;
        const result = await sdk.invoke("browser_config.update", {
          ...fields,
          blocked_domains: domainList(blocked()), allowed_domains: domainList(allowed()),
          nav_timeout_secs: nav, action_timeout_secs: timeout,
          idempotency_key: newIdempotencyKey(),
        }) as { success?: boolean; reload_impact?: { kind?: string; by_field?: { ssrf_policy?: string } } };
        if (!sdk.active()) return;
        if (result.success !== true) throw new Error("Core did not confirm the browser update.");
        saved = true;
        unavailable.set(true);
        const policy = result.reload_impact?.by_field?.ssrf_policy;
        const applied = result.reload_impact?.kind === "restart"
          ? "Driver and launch changes take effect after restart." : "";
        notice.set(["Browser settings saved.", applied, policy === "live" ? "Network policy is active." : ""].filter(Boolean).join(" "));
      }
      await read();
    } catch (failure) {
      if (!sdk.active()) return;
      if (write && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE && !saved) {
        unavailable.set(true);
        error.set("The update may have reached Core. Refresh browser settings before repeating it.");
      } else {
        error.set(saved ? `Settings were saved. Refresh failed. ${(failure as Error).message}` : (failure as Error).message);
      }
    } finally {
      if (sdk.active()) pending.set(false);
    }
  }

  async function readRuntime() {
    try {
      const result = await sdk.invoke("runtimes.list") as { runtimes: Runtime[] };
      if (sdk.active()) { runtime.set(result.runtimes); runtimeError.set(null); }
    } catch (failure) {
      if (sdk.active()) runtimeError.set((failure as Error).message);
    }
  }
  const update = (patch: Partial<BrowserSettings>) => {
    const current = config();
    if (current && !disabled()) config.set({ ...current, ...patch });
  };

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Browser</Text>
      <Button disabled={pending()} onPress={() => { void perform(false); void readRuntime(); }}>
        <Text>{config() ? "Refresh browser settings" : "Load browser settings"}</Text>
      </Button>
      <If when={error()}>{(message) => <Text accessibilityLiveRegion="polite">{message()}</Text>}</If>
      <If when={notice()}>{(message) => <Text accessibilityLiveRegion="polite">{message()}</Text>}</If>
      <If when={config()}>{(current) => <View class="gap-2">
        <Text class="text-foreground">Default driver: {drivers[current().default_driver] ?? current().default_driver}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Each of={PanelModel.browserDrivers()} key={(driver) => driver}>
            {(driver) => <Button disabled={disabled() || current().default_driver === driver()}
              onPress={() => update({ default_driver: driver() })}><Text>{drivers[driver()] ?? driver()}</Text></Button>}
          </Each>
        </View>
        <Text class="text-muted-foreground">{runtimeStatus()}</Text>
        <Text class="text-foreground">DevTools profile: {current().devtools_profile === "user" ? "Your Chrome" : "Managed Chrome"}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={disabled() || current().devtools_profile === "user"} onPress={() => update({ devtools_profile: "user" })}><Text>Your Chrome</Text></Button>
          <Button disabled={disabled() || current().devtools_profile === "managed"} onPress={() => update({ devtools_profile: "managed" })}><Text>Managed Chrome</Text></Button>
        </View>
        <Each of={checks} key={(item) => item.key}>{(item) =>
          <If when={typeof current()[item().key] === "boolean"}>
            <Checkbox checked={current()[item().key]} disabled={disabled()}
              onChange={({ checked }) => update({ [item().key]: checked })}><Text>{item().label}</Text></Checkbox>
          </If>
        }</Each>
        <If when={current().headless_shadowed_by?.length}>
          <Text>These profiles override the headless default: {current().headless_shadowed_by?.join(", ")}</Text>
        </If>
        <Text>Blocked domains, comma-separated</Text>
        <Input accessibilityLabel="Blocked domains" disabled={disabled()} value={blocked()} onChange={({ value }) => blocked.set(value)} />
        <Text>Allowed domains, comma-separated</Text>
        <Input accessibilityLabel="Allowed domains" disabled={disabled()} value={allowed()} onChange={({ value }) => allowed.set(value)} />
        <Text>Navigation timeout, in seconds</Text>
        <Input accessibilityLabel="Navigation timeout" disabled={disabled()} value={navigation()} onChange={({ value }) => navigation.set(value)} />
        <Text>Action timeout, in seconds</Text>
        <Input accessibilityLabel="Action timeout" disabled={disabled()} value={action()} onChange={({ value }) => action.set(value)} />
        <Button disabled={disabled()} onPress={() => void perform(true)}><Text>Save browser settings</Text></Button>
      </View>}</If>
    </View>
  );
}
