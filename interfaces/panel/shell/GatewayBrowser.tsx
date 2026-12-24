import { messageSignal, MessageError, type MessageRef, type Translator } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PanelAction, PanelInput, PanelRadio, PanelRadioGroup, PanelSection, PanelStatus, PanelSwitch } from "../ui";
import { RpcError, type ConnectionState, type PanelSdk } from "./sdk";

type Writable = {
  default_driver: string;
  devtools_profile: "user" | "managed";
  headless: boolean;
  nav_timeout_secs: number;
  action_timeout_secs: number;
  block_private: boolean;
  block_secrets_in_url?: boolean | null;
  block_secrets_in_input?: boolean | null;
  redact_secrets_in_content?: boolean | null;
  allowed_domains: string[];
  blocked_domains: string[];
};
type Settings = Writable & { headless_shadowed_by?: string[] };
type Field = keyof Writable;
type TextField = "nav_timeout_secs" | "action_timeout_secs" | "allowed_domains" | "blocked_domains";
type Flag = "headless" | "block_private" | "block_secrets_in_url" | "block_secrets_in_input" | "redact_secrets_in_content";
type WriteValue = boolean | string | number | string[];
type Copy = (t: Translator) => string;
type Edit = { kind: "saving" } | { kind: "info" | "invalid"; message: MessageRef } |
  { kind: "refused" | "uncertain"; message: MessageRef; act: () => void };
type Receipt = {
  success?: boolean;
  reload_impact?: { kind?: string };
  provider?: { persisted: boolean; applied: boolean; error?: string | null } | null;
  headless_shadowed_by?: string[];
};
type Runtime = { name: string; status: string; supported_on_current_os: boolean };

const DRIVER_LABELS: Record<string, Copy> = {
  managed: (t: Translator) => t("browser.panel.playwright_cli_headless"),
  existing_session: (t: Translator) => t("browser.panel.chrome_devtools_visible"),
  cdp: (t: Translator) => t("browser.panel.aleph_cdp_obscura"),
};
const PROFILES = [
  { value: "user", label: (t: Translator) => t("browser.panel.your_chrome") },
  { value: "managed", label: (t: Translator) => t("browser.panel.isolated_instance") },
] as const;
const LABELS: Record<TextField | Flag, Copy> = {
  nav_timeout_secs: (t: Translator) => t("browser.panel.navigation_timeout"),
  action_timeout_secs: (t: Translator) => t("browser.panel.action_timeout"),
  allowed_domains: (t: Translator) => t("browser.panel.allowed_domains"),
  blocked_domains: (t: Translator) => t("browser.panel.blocked_domains"),
  headless: (t: Translator) => t("browser.panel.run_managed_browsers_headless"),
  block_private: (t: Translator) => t("browser.panel.block_private_network_access"),
  block_secrets_in_url: (t: Translator) => t("browser.panel.block_credentials_in_urls"),
  block_secrets_in_input: (t: Translator) => t("browser.panel.block_credentials_in_page_input"),
  redact_secrets_in_content: (t: Translator) => t("browser.panel.redact_credentials_in_page_content"),
};
const BOUNDS = { nav_timeout_secs: [5, 300], action_timeout_secs: [1, 60] } as const;
const SECURITY = ["block_private", "block_secrets_in_url", "block_secrets_in_input", "redact_secrets_in_content"] as const;
const MUTED = "text-sm text-muted-foreground";

const formatDraft = (value: number | string[]) => Array.isArray(value) ? value.join("\n") : String(value);
const sameValue = (left: Writable[Field], right: WriteValue) => Array.isArray(left) && Array.isArray(right)
  ? left.length === right.length && left.every((value, index) => value === right[index]) : left === right;

export function GatewayBrowser(props: { sdk: PanelSdk; t: Translator; openRuntimes: () => void }) {
  const sdk = props.sdk;
  const settings = signal<Settings | null>(null);
  const drafts = signal<Partial<Record<TextField, string>>>({});
  const edits = signal<Partial<Record<Field, Edit>>>({});
  const runtimes = signal<Runtime[] | null | undefined>(undefined);
  const connected = signal(false);
  const readError = messageSignal(props.t);
  let connection: ConnectionState["state"] | undefined;
  let generation = 0;
  let mounted = true;
  const { t } = props;
  const label = (copy: Copy) => copy(t);
  const active = (request: number) => mounted && sdk.active() && generation === request;
  const saving = (field: Field) => edits()[field]?.kind === "saving";

  function report(field: Field, edit?: Edit) {
    edits.set({ ...edits(), [field]: edit });
  }

  async function getSettings() {
    const current = await sdk.invoke("browser_config.get") as Settings | null;
    if (!current || !Array.isArray(current.allowed_domains) || !Array.isArray(current.blocked_domains)
      || !Number.isSafeInteger(current.nav_timeout_secs) || !Number.isSafeInteger(current.action_timeout_secs)
      || typeof current.headless !== "boolean" || typeof current.block_private !== "boolean"
      || typeof current.default_driver !== "string" || typeof current.devtools_profile !== "string") {
      throw new MessageError(t, { key: "browser.panel.invalid_browser_settings_response", args: undefined });
    }
    return current;
  }

  async function load() {
    if (connection !== "connected" || !sdk.active()) return;
    const request = ++generation;
    readError.set("");
    runtimes.set(undefined);
    try {
      const current = await getSettings();
      if (!active(request)) return;
      settings.set(current);
    } catch (error) {
      if (active(request)) readError.set(error instanceof MessageError ? error.ref : (error as Error).message);
      return;
    }
    try {
      const inventory = await sdk.invoke("runtimes.list") as { runtimes?: Runtime[] } | null;
      if (active(request)) runtimes.set(Array.isArray(inventory?.runtimes) ? inventory.runtimes : null);
    } catch {
      if (active(request)) runtimes.set(null);
    }
  }

  function sync(state: ConnectionState["state"]) {
    if (connection === state) return;
    connection = state;
    generation++;
    connected.set(state === "connected");
    settings.set(null);
    drafts.set({});
    edits.set({});
    readError.set("");
    if (state === "connected") void load();
    else readError.set({ key: "browser.panel.waiting_for_the_gateway_connection", args: undefined });
  }
  const unsubscribe = sdk.subscribe(({ state }) => sync(state));
  cleanup(() => { mounted = false; unsubscribe(); });
  sync(sdk.connection().state);

  function confirm(field: Field, value: Writable[Field], overrides?: string[]) {
    const current = settings();
    if (!current) return;
    const profile = field === "default_driver" ? "default" : field === "devtools_profile" ? "user" : null;
    const known = current.headless_shadowed_by ?? [];
    const shadowed = profile && overrides
      ? [...known.filter(name => name !== profile), ...overrides.filter(name => name === profile)].sort()
      : current.headless_shadowed_by;
    settings.set({ ...current, [field]: value, headless_shadowed_by: shadowed });
  }

  function clearDraft(field: Field) {
    if (field in drafts()) drafts.set({ ...drafts(), [field]: undefined });
  }

  async function readback<K extends Field>(field: K, value: Writable[K] & WriteValue, request: number,
    retryKey: string, replayConfirmed = false) {
    try {
      const current = await getSettings();
      if (!active(request)) return;
      confirm(field, current[field], current.headless_shadowed_by);
      if (sameValue(current[field], value)) {
        clearDraft(field);
        report(field, { kind: "info", message: { key: "browser.panel.readback_confirmed_the_change_was_saved", args: undefined } });
      } else {
        report(field, { kind: "refused", act: () => void save(field, value, replayConfirmed ? undefined : retryKey),
          message: { key: "browser.panel.the_gateway_still_reports_a_different_value", args: undefined } });
      }
    } catch {
      if (active(request)) report(field, { kind: "uncertain", act: () => {
        report(field, { kind: "saving" });
        void readback(field, value, request, retryKey, replayConfirmed);
      }, message: { key: "browser.panel.the_save_outcome_is_unknown", args: undefined } });
    }
  }

  async function save<K extends Field>(field: K, value: Writable[K] & WriteValue, retryKey?: string) {
    if (!settings() || !sdk.active() || saving(field)) return;
    const request = generation;
    const idempotencyKey = retryKey ?? newIdempotencyKey();
    report(field, { kind: "saving" });
    try {
      const receipt = await sdk.invoke("browser_config.update", {
        patch: { [field]: value }, idempotency_key: idempotencyKey,
      }) as Receipt | null;
      if (!active(request)) return;
      const persisted = receipt?.success === true && receipt.provider?.persisted !== false;
      if (retryKey || !persisted) {
        await readback(field, value, request, idempotencyKey, Boolean(retryKey && persisted));
        return;
      }
      confirm(field, value, receipt.headless_shadowed_by);
      clearDraft(field);
      const status: MessageRef = receipt.provider?.error
        ? { key: "browser.panel.saved_browser_provider_error", args: { error: String(receipt.provider.error) } }
        : receipt.reload_impact?.kind === "restart"
          ? { key: "browser.panel.saved_restart_required", args: undefined }
          : { key: "browser.panel.saved", args: undefined };
      report(field, { kind: "info", message: status });
    } catch (error) {
      if (!active(request)) return;
      if (error instanceof RpcError && [-32603, -32602, -32601, -32000].includes(error.code)) {
        report(field, { kind: "refused", act: () => void save(field, value),
          message: { key: "browser.panel.save_refused_message", args: { message: String(error.message) } } });
      } else {
        await readback(field, value, request, idempotencyKey);
      }
    }
  }

  function commit(field: TextField) {
    const raw = drafts()[field];
    if (!settings() || raw === undefined || edits()[field] || !sdk.active()) return;
    let value: number | string[];
    if (field === "allowed_domains" || field === "blocked_domains") {
      value = raw.split("\n").map(line => line.trim()).filter(Boolean);
    } else {
      const [min, max] = BOUNDS[field];
      value = Number(raw);
      if (!/^\d+$/.test(raw.trim()) || !Number.isSafeInteger(value) || value < min || value > max) {
        report(field, { kind: "invalid", message: { key: "browser.panel.enter_a_whole_number_of_seconds_between_min_and_max", args: { min: String(min), max: String(max) } } });
        return;
      }
    }
    if (sameValue(settings()?.[field], value)) clearDraft(field);
    else void save(field, value);
  }

  const verdict = () => {
    const names = PanelModel.browserRequiredRuntimes(settings()!.default_driver) as string[] | null;
    const inventory = runtimes();
    if (!names || inventory === null) return t("browser.panel.browser_runtime_status_unavailable");
    if (!names.length) return t("browser.panel.no_aleph_runtime_required_for_this_mode");
    if (!inventory) return t("browser.panel.checking_browser_runtimes");
    const unsupported = names.filter(name => inventory.some(row => row.name === name && row.supported_on_current_os === false));
    if (unsupported.length) return t("browser.panel.browser_runtimes_unsupported_on_this_gateway_value1", { value1: String(unsupported.join(", ")) });
    const missing = names.filter(name => !inventory.some(row => row.name === name && row.status === "ready"));
    return missing.length ? t("browser.panel.browser_runtimes_unavailable_value1", { value1: String(missing.join(", ")) })
      : t("browser.panel.browser_runtimes_are_ready");
  };

  const message = (edit: Edit) => edit.kind === "saving" ? t("browser.panel.saving") : t(edit.message);
  const action = (edit: Edit) => "act" in edit ? edit.act : undefined;
  const feedback = (field: Field) => <If when={edits()[field]}>{edit => <View class="gap-1">
    <PanelStatus message={message(edit())} />
    <If when={action(edit())}>{(act) =>
      <PanelAction class="self-start" onPress={() => act()()}
        label={edit().kind === "refused" ? t("browser.panel.retry_save") : t("browser.panel.check_again")} />
    }</If>
  </View>}</If>;
  const choices = <K extends "default_driver" | "devtools_profile",>(field: K, heading: string,
    options: readonly { value: Writable[K]; label: Copy }[]) => <View class="gap-2">
    <PanelRadioGroup label={heading} axis={null} class="flex-row flex-wrap gap-3">
      <Each of={options} key={option => option.value}>{option =>
        <PanelRadio label={label(option().label)} checked={settings()?.[field] === option().value} disabled={saving(field)}
          choose={() => { if (settings()?.[field] !== option().value) void save(field, option().value); }} />
      }</Each>
    </PanelRadioGroup>
    {feedback(field)}
  </View>;
  const toggle = (field: Flag) => <View class="gap-1">
    <PanelSwitch label={label(LABELS[field])} checked={settings()?.[field] === true}
      disabled={saving(field) || typeof settings()?.[field] !== "boolean"}
      change={(checked) => settings()?.[field] !== checked ? save(field, checked) : undefined} />
    {feedback(field)}
  </View>;
  const input = (field: TextField, multiline = false) => <View class="gap-1">
    <Text class="text-sm text-foreground">{multiline ? label(LABELS[field]) : t("browser.panel.value1_seconds", { value1: String(label(LABELS[field])) })}</Text>
    <PanelInput accessibilityLabel={label(LABELS[field])} class={multiline ? "min-h-20" : undefined} multiline={multiline}
      value={drafts()[field] ?? formatDraft(settings()![field])} readonly={saving(field)}
      onChange={({ value }) => { drafts.set({ ...drafts(), [field]: value }); report(field); }}
      onSubmit={multiline ? undefined : () => commit(field)} onBlur={() => commit(field)} />
    {feedback(field)}
  </View>;

  return <View class="gap-4">
    <Text class={MUTED}>{t("browser.panel.choose_how_aleph_opens_browsers_and_which_network_destinations_it")}</Text>
    <If when={!settings()}>
      <PanelStatus message={readError() || t("browser.panel.loading_browser_settings")} />
      <If when={readError() && connected()}>
        <PanelAction class="self-start" onPress={() => void load()} label={t("browser.panel.retry_loading")} />
      </If>
    </If>
    <If when={settings()}>
      <PanelSection title={t("browser.panel.default_browser_mode")} gap="gap-3">
        {choices("default_driver", t("browser.panel.default_browser_mode"), PanelModel.browserDrivers().map(value => ({
          value, label: DRIVER_LABELS[value] ?? (() => value),
        })))}
        <PanelStatus message={verdict()} />
        <PanelAction class="self-start" onPress={props.openRuntimes} label={t("browser.panel.open_runtimes")} />
      </PanelSection>
      <PanelSection title={t("browser.panel.playwright_cli_engine")} gap="gap-3">
        {toggle("headless")}
        <If when={settings()?.headless_shadowed_by?.length}>
          <Text class={MUTED}>{t("browser.panel.these_profiles_override_headless_mode_value1", { value1: String(settings()?.headless_shadowed_by?.join(", ")) })}</Text>
        </If>
        {input("nav_timeout_secs")}
        {input("action_timeout_secs")}
      </PanelSection>
      <PanelSection title={t("browser.panel.devtools_profile")} gap="gap-3">
        {choices("devtools_profile", t("browser.panel.devtools_profile"), PROFILES)}
      </PanelSection>
      <PanelSection title={t("browser.panel.security")} gap="gap-3">
        <Each of={SECURITY}>{field => toggle(field())}</Each>
        <Text class={MUTED}>{t("browser.panel.enter_one_domain_per_line")}</Text>
        {input("blocked_domains", true)}
        {input("allowed_domains", true)}
      </PanelSection>
    </If>
  </View>;
}
