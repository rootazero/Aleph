import { cleanup, signal, Text, View } from "nsh";
import { Input, Radio, RadioGroup } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { controlSize, PanelAction, panelInputClass, PanelSection, PanelStatus, PanelSwitch } from "../ui";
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
type Copy = readonly [en: string, zh: string];
type Edit = { kind: "saving" } | { kind: "info" | "invalid"; message: string } |
  { kind: "refused" | "uncertain"; message: string; act: () => void };
type Receipt = {
  success?: boolean;
  reload_impact?: { kind?: string };
  provider?: { persisted: boolean; applied: boolean; error?: string | null } | null;
  headless_shadowed_by?: string[];
};
type Runtime = { name: string; status: string; supported_on_current_os: boolean };

const DRIVER_LABELS: Record<string, Copy> = {
  managed: ["Playwright CLI (Headless)", "Playwright CLI（无头）"],
  existing_session: ["Chrome DevTools (Visible)", "Chrome DevTools（可见）"],
  cdp: ["Aleph CDP (obscura)", "Aleph CDP（obscura）"],
};
const PROFILES = [
  { value: "user", label: ["Your Chrome", "你的 Chrome"] },
  { value: "managed", label: ["Isolated Instance", "独立实例"] },
] as const;
const LABELS: Record<TextField | Flag, Copy> = {
  nav_timeout_secs: ["Navigation timeout", "导航超时"],
  action_timeout_secs: ["Action timeout", "操作超时"],
  allowed_domains: ["Allowed domains", "允许的域名"],
  blocked_domains: ["Blocked domains", "阻止的域名"],
  headless: ["Run managed browsers headless", "以无头模式运行托管浏览器"],
  block_private: ["Block private network access", "阻止访问私有网络"],
  block_secrets_in_url: ["Block credentials in URLs", "阻止 URL 中的凭据"],
  block_secrets_in_input: ["Block credentials in page input", "阻止网页输入中的凭据"],
  redact_secrets_in_content: ["Redact credentials in page content", "遮盖网页内容中的凭据"],
};
const BOUNDS = { nav_timeout_secs: [5, 300], action_timeout_secs: [1, 60] } as const;
const SECURITY = ["block_private", "block_secrets_in_url", "block_secrets_in_input", "redact_secrets_in_content"] as const;
const MUTED = "text-sm text-muted-foreground";
// One radio option. The kit has no radio group whose options keep their own
// accessibility labels and disable while a write is pending.
const RADIO_OPTION = "flex-row items-center gap-2 rounded-(--radius) border border-border px-2.5 py-1 hover:bg-muted " +
  "focus-visible:border-ring disabled:opacity-40 checked:border-primary checked:bg-(--pane-raised)";

const formatDraft = (value: number | string[]) => Array.isArray(value) ? value.join("\n") : String(value);
const sameValue = (left: Writable[Field], right: WriteValue) => Array.isArray(left) && Array.isArray(right)
  ? left.length === right.length && left.every((value, index) => value === right[index]) : left === right;

export function GatewayBrowser(props: { sdk: PanelSdk; chinese: () => boolean; openRuntimes: () => void }) {
  const sdk = props.sdk;
  const settings = signal<Settings | null>(null);
  const drafts = signal<Partial<Record<TextField, string>>>({});
  const edits = signal<Partial<Record<Field, Edit>>>({});
  const runtimes = signal<Runtime[] | null | undefined>(undefined);
  const connected = signal(false);
  const readError = signal<string>();
  let connection: ConnectionState["state"] | undefined;
  let generation = 0;
  let mounted = true;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const label = (copy: Copy) => t(...copy);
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
      throw new Error(t("Invalid browser settings response.", "浏览器设置响应无效。"));
    }
    return current;
  }

  async function load() {
    if (connection !== "connected" || !sdk.active()) return;
    const request = ++generation;
    readError.set(undefined);
    runtimes.set(undefined);
    try {
      const current = await getSettings();
      if (!active(request)) return;
      settings.set(current);
    } catch (error) {
      if (active(request)) readError.set((error as Error).message);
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
    readError.set(undefined);
    if (state === "connected") void load();
    else readError.set(t("Waiting for the Gateway connection…", "正在等待 Gateway 连接…"));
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
        report(field, { kind: "info", message: t("Readback confirmed the change was saved.", "回读确认修改已保存。") });
      } else {
        report(field, { kind: "refused", act: () => void save(field, value, replayConfirmed ? undefined : retryKey),
          message: t("The Gateway still reports a different value.", "Gateway 仍报告不同的值。") });
      }
    } catch {
      if (active(request)) report(field, { kind: "uncertain", act: () => {
        report(field, { kind: "saving" });
        void readback(field, value, request, retryKey, replayConfirmed);
      }, message: t("The save outcome is unknown.", "无法确认保存结果。") });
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
      const status = receipt.provider?.error
        ? t(`Saved. Browser provider: ${receipt.provider.error}`, `已保存。浏览器 Provider：${receipt.provider.error}`)
        : receipt.reload_impact?.kind === "restart"
          ? t("Saved. Restart required.", "已保存，需要重启。")
          : t("Saved.", "已保存。");
      report(field, { kind: "info", message: status });
    } catch (error) {
      if (!active(request)) return;
      if (error instanceof RpcError && [-32603, -32602, -32601, -32000].includes(error.code)) {
        report(field, { kind: "refused", act: () => void save(field, value),
          message: t(`Save refused. ${error.message}`, `保存被拒绝。${error.message}`) });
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
        report(field, { kind: "invalid", message: t(`Enter a whole number of seconds between ${min} and ${max}.`, `请输入 ${min} 到 ${max} 之间的整数秒数。`) });
        return;
      }
    }
    if (sameValue(settings()?.[field], value)) clearDraft(field);
    else void save(field, value);
  }

  const verdict = () => {
    const names = PanelModel.browserRequiredRuntimes(settings()!.default_driver) as string[] | null;
    const inventory = runtimes();
    if (!names || inventory === null) return t("Browser runtime status unavailable.", "无法判断浏览器运行时状态。");
    if (!names.length) return t("No Aleph runtime required for this mode.", "此模式无需 Aleph 运行时。");
    if (!inventory) return t("Checking browser runtimes…", "正在检查浏览器运行时…");
    const unsupported = names.filter(name => inventory.some(row => row.name === name && row.supported_on_current_os === false));
    if (unsupported.length) return t(`Browser runtimes unsupported on this Gateway: ${unsupported.join(", ")}`,
      `当前 Gateway 系统不支持的浏览器运行时：${unsupported.join("、")}`);
    const missing = names.filter(name => !inventory.some(row => row.name === name && row.status === "ready"));
    return missing.length ? t(`Browser runtimes unavailable: ${missing.join(", ")}`, `缺少浏览器运行时：${missing.join("、")}`)
      : t("Browser runtimes are ready.", "浏览器运行时已就绪。");
  };

  const message = (edit: Edit) => edit.kind === "saving" ? t("Saving…", "正在保存…") : edit.message;
  const action = (edit: Edit) => "act" in edit ? edit.act : undefined;
  const feedback = (field: Field) => <If when={edits()[field]}>{edit => <View class="gap-1">
    <PanelStatus message={message(edit())} />
    <If when={action(edit())}>{(act) =>
      <PanelAction class="self-start" onPress={() => act()()}
        label={edit().kind === "refused" ? t("Retry save", "重试保存") : t("Check again", "再次回读")} />
    }</If>
  </View>}</If>;
  const choices = <K extends "default_driver" | "devtools_profile",>(field: K, heading: string,
    options: readonly { value: Writable[K]; label: Copy }[]) => <View class="gap-2">
    <RadioGroup accessibilityLabel={heading} class="flex-row flex-wrap gap-3">
      <Each of={options} key={option => option.value}>{option =>
        <Radio class={`${controlSize()} ${RADIO_OPTION}`}
          accessibilityLabel={label(option().label)} checked={settings()?.[field] === option().value}
          disabled={saving(field)} onChange={({ checked }) => { if (checked && settings()?.[field] !== option().value) void save(field, option().value); }}>
          <View class="size-3.5 items-center justify-center rounded-full border border-muted-foreground">
            <If when={settings()?.[field] === option().value}><View class="size-2 rounded-full bg-primary" /></If>
          </View>
          <Text class="text-sm text-foreground">{label(option().label)}</Text>
        </Radio>
      }</Each>
    </RadioGroup>
    {feedback(field)}
  </View>;
  const toggle = (field: Flag) => <View class="gap-1">
    <PanelSwitch label={label(LABELS[field])} checked={settings()?.[field] === true}
      disabled={saving(field) || typeof settings()?.[field] !== "boolean"}
      change={(checked) => settings()?.[field] !== checked ? save(field, checked) : undefined} />
    {feedback(field)}
  </View>;
  const input = (field: TextField, multiline = false) => <View class="gap-1">
    <Text class="text-sm text-foreground">{label(LABELS[field])}{multiline ? "" : t(" (seconds)", "（秒）")}</Text>
    {/* Raw Input: these fields commit on blur, and `PanelInput` does not take `onBlur`. */}
    <Input accessibilityLabel={label(LABELS[field])} class={multiline ? `${panelInputClass()} min-h-20` : panelInputClass()} multiline={multiline}
      value={drafts()[field] ?? formatDraft(settings()![field])} readonly={saving(field)}
      onChange={({ value }) => { drafts.set({ ...drafts(), [field]: value }); report(field); }}
      onSubmit={multiline ? undefined : () => commit(field)} onBlur={() => commit(field)} />
    {feedback(field)}
  </View>;

  return <View class="gap-4">
    <Text class={MUTED}>{t("Choose how Aleph opens browsers and which network destinations it can access.", "选择 Aleph 打开浏览器的方式，以及可以访问的网络目标。")}</Text>
    <If when={!settings()}>
      <PanelStatus message={readError() ?? t("Loading browser settings…", "正在读取浏览器设置…")} />
      <If when={readError() && connected()}>
        <PanelAction class="self-start" onPress={() => void load()} label={t("Retry loading", "重试读取")} />
      </If>
    </If>
    <If when={settings()}>
      <PanelSection title={t("Default browser mode", "默认浏览器模式")} gap="gap-3">
        {choices("default_driver", t("Default browser mode", "默认浏览器模式"), PanelModel.browserDrivers().map(value => ({
          value, label: DRIVER_LABELS[value] ?? [value, value],
        })))}
        <PanelStatus message={verdict()} />
        <PanelAction class="self-start" onPress={props.openRuntimes} label={t("Open Runtimes", "打开运行时")} />
      </PanelSection>
      <PanelSection title={t("Playwright CLI engine", "Playwright CLI 引擎")} gap="gap-3">
        {toggle("headless")}
        <If when={settings()?.headless_shadowed_by?.length}>
          <Text class={MUTED}>{t(`These profiles override headless mode: ${settings()?.headless_shadowed_by?.join(", ")}`,
            `以下配置覆盖无头模式：${settings()?.headless_shadowed_by?.join("、")}`)}</Text>
        </If>
        {input("nav_timeout_secs")}
        {input("action_timeout_secs")}
      </PanelSection>
      <PanelSection title={t("DevTools profile", "DevTools 配置")} gap="gap-3">
        {choices("devtools_profile", t("DevTools profile", "DevTools 配置"), PROFILES)}
      </PanelSection>
      <PanelSection title={t("Security", "安全")} gap="gap-3">
        <Each of={SECURITY}>{field => toggle(field())}</Each>
        <Text class={MUTED}>{t("Enter one domain per line.", "每行输入一个域名。")}</Text>
        {input("blocked_domains", true)}
        {input("allowed_domains", true)}
      </PanelSection>
    </If>
  </View>;
}
