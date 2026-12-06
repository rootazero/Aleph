import { cleanup, signal, Text, View } from "nsh";
import { Button, Input, Radio, RadioGroup, Switch } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { PANEL_CONTROL, PANEL_FIELD } from "./panelLook";
import { RpcError, type ConnectionState, type PanelSdk } from "./sdk";

type Writable = {
  default_driver: "managed" | "existing_session" | "cdp";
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

const DRIVERS = [
  { value: "managed", label: ["Playwright CLI (Headless)", "Playwright CLI（无头）"] },
  { value: "existing_session", label: ["Chrome DevTools (Visible)", "Chrome DevTools（可见）"] },
  { value: "cdp", label: ["Aleph CDP (obscura)", "Aleph CDP（obscura）"] },
] as const;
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
const GROUP = "gap-3 rounded-(--radius) border border-border bg-card p-4";
const HEADING = "font-semibold text-foreground";
const MUTED = "text-sm text-muted-foreground";

const formatDraft = (value: number | string[]) => Array.isArray(value) ? value.join("\n") : String(value);
const sameValue = (left: Writable[Field], right: WriteValue) => Array.isArray(left) && Array.isArray(right)
  ? left.length === right.length && left.every((value, index) => value === right[index]) : left === right;

export function GatewayBrowser(props: { sdk: PanelSdk; chinese: () => boolean }) {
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
    if (current) settings.set({ ...current, [field]: value, headless_shadowed_by: overrides ?? current.headless_shadowed_by });
  }

  function clearDraft(field: Field) {
    if (field in drafts()) drafts.set({ ...drafts(), [field]: undefined });
  }

  async function readback<K extends Field>(field: K, value: Writable[K] & WriteValue, request: number) {
    try {
      const current = await getSettings();
      if (!active(request)) return;
      confirm(field, current[field], current.headless_shadowed_by);
      if (sameValue(current[field], value)) {
        clearDraft(field);
        report(field, { kind: "info", message: t("Readback confirmed the change was saved.", "回读确认修改已保存。") });
      } else {
        report(field, { kind: "refused", act: () => void save(field, value),
          message: t("The Gateway still reports the earlier value.", "Gateway 仍报告修改前的值。") });
      }
    } catch {
      if (active(request)) report(field, { kind: "uncertain", act: () => {
        report(field, { kind: "saving" });
        void readback(field, value, request);
      }, message: t("The save outcome is unknown.", "无法确认保存结果。") });
    }
  }

  async function save<K extends Field>(field: K, value: Writable[K] & WriteValue) {
    if (!settings() || !sdk.active() || saving(field)) return;
    const request = generation;
    report(field, { kind: "saving" });
    try {
      const receipt = await sdk.invoke("browser_config.update", { patch: { [field]: value } }) as Receipt | null;
      if (!active(request)) return;
      if (receipt?.success !== true || receipt.provider?.persisted === false) {
        await readback(field, value, request);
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
        await readback(field, value, request);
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
    if (!names || inventory === null) return { link: true, message: t("Browser runtime status unavailable.", "无法判断浏览器运行时状态。") };
    if (!names.length) return { message: t("No Aleph runtime required for this mode.", "此模式无需 Aleph 运行时。") };
    if (!inventory) return { message: t("Checking browser runtimes…", "正在检查浏览器运行时…") };
    const unsupported = names.filter(name => inventory.some(row => row.name === name && row.supported_on_current_os === false));
    if (unsupported.length) return { link: true, message: t(`Browser runtimes unsupported on this Gateway: ${unsupported.join(", ")}`,
      `当前 Gateway 系统不支持的浏览器运行时：${unsupported.join("、")}`) };
    const missing = names.filter(name => !inventory.some(row => row.name === name && row.status === "ready"));
    return missing.length ? { link: true, message: t(`Browser runtimes unavailable: ${missing.join(", ")}`, `缺少浏览器运行时：${missing.join("、")}`) }
      : { message: t("Browser runtimes are ready.", "浏览器运行时已就绪。") };
  };

  const message = (edit: Edit) => edit.kind === "saving" ? t("Saving…", "正在保存…") : edit.message;
  const action = (edit: Edit) => "act" in edit ? edit.act : undefined;
  const feedback = (field: Field) => <If when={edits()[field]}>{edit => <View class="gap-1">
    <Text class={MUTED} accessibilityLiveRegion="polite">{message(edit())}</Text>
    <If when={action(edit())}>{(act) =>
      <Button class={PANEL_CONTROL} onPress={() => act()()}><Text>{edit().kind === "refused" ? t("Retry save", "重试保存") : t("Check again", "再次回读")}</Text></Button>
    }</If>
  </View>}</If>;
  const choices = <K extends "default_driver" | "devtools_profile",>(field: K, heading: string,
    options: readonly { value: Writable[K]; label: Copy }[]) => <View class="gap-2">
    <RadioGroup accessibilityLabel={heading} class="flex-row flex-wrap gap-3">
      <Each of={options} key={option => option.value}>{option =>
        <Radio class={`${PANEL_CONTROL} flex-row items-center gap-2 checked:border-primary checked:bg-accent`}
          accessibilityLabel={label(option().label)} checked={settings()?.[field] === option().value}
          disabled={saving(field)} onChange={({ checked }) => { if (checked && settings()?.[field] !== option().value) void save(field, option().value); }}>
          <View class="size-3.5 items-center justify-center rounded-full border border-muted-foreground">
            <If when={settings()?.[field] === option().value}><View class="size-2 rounded-full bg-primary" /></If>
          </View>
          <Text>{label(option().label)}</Text>
        </Radio>
      }</Each>
    </RadioGroup>
    {feedback(field)}
  </View>;
  const toggle = (field: Flag) => <View class="gap-1">
    <Switch class="flex-row items-center gap-2 rounded-(--radius) focus-visible:border-ring"
      trackClass="h-5 w-9 justify-center rounded-full bg-muted checked:bg-primary disabled:opacity-40"
      thumbClass="size-4 translate-x-0.5 rounded-full bg-foreground checked:translate-x-4 checked:bg-primary-foreground"
      accessibilityLabel={label(LABELS[field])} checked={settings()?.[field] === true}
      disabled={saving(field) || typeof settings()?.[field] !== "boolean"}
      onChange={({ checked }) => { if (settings()?.[field] !== checked) void save(field, checked); }}>
      <Text>{label(LABELS[field])}</Text>
    </Switch>
    {feedback(field)}
  </View>;
  const input = (field: TextField, multiline = false) => <View class="gap-1">
    <Text>{label(LABELS[field])}{multiline ? "" : t(" (seconds)", "（秒）")}</Text>
    <Input accessibilityLabel={label(LABELS[field])} class={multiline ? `${PANEL_FIELD} min-h-20` : PANEL_FIELD} multiline={multiline}
      value={drafts()[field] ?? formatDraft(settings()![field])} readonly={saving(field)}
      onChange={({ value }) => { drafts.set({ ...drafts(), [field]: value }); report(field); }}
      onSubmit={multiline ? undefined : () => commit(field)} onBlur={() => commit(field)} />
    {feedback(field)}
  </View>;

  return <View class="gap-4">
    <Text class={MUTED}>{t("Choose how Aleph opens browsers and which network destinations it can access.", "选择 Aleph 打开浏览器的方式，以及可以访问的网络目标。")}</Text>
    <If when={!settings()}>
      <Text class={MUTED} accessibilityLiveRegion="polite">{readError() ?? t("Loading browser settings…", "正在读取浏览器设置…")}</Text>
      <If when={readError() && connected()}><Button class={PANEL_CONTROL} onPress={() => void load()}><Text>{t("Retry loading", "重试读取")}</Text></Button></If>
    </If>
    <If when={settings()}>
      <View class={GROUP}>
        <Text class={HEADING}>{t("Default browser mode", "默认浏览器模式")}</Text>
        {choices("default_driver", t("Default browser mode", "默认浏览器模式"), DRIVERS)}
        <Text class={MUTED} accessibilityLiveRegion="polite">{verdict().message}</Text>
        <If when={verdict().link}><Button class={PANEL_CONTROL} onPress={() => sdk.navigateSection("runtimes")}><Text>{t("Open Runtimes", "打开运行时")}</Text></Button></If>
      </View>
      <View class={GROUP}>
        <Text class={HEADING}>{t("Playwright CLI engine", "Playwright CLI 引擎")}</Text>
        {toggle("headless")}
        <If when={settings()?.headless_shadowed_by?.length}>
          <Text class={MUTED}>{t(`These profiles override headless mode: ${settings()?.headless_shadowed_by?.join(", ")}`,
            `以下配置覆盖无头模式：${settings()?.headless_shadowed_by?.join("、")}`)}</Text>
        </If>
        {input("nav_timeout_secs")}
        {input("action_timeout_secs")}
      </View>
      <View class={GROUP}>
        <Text class={HEADING}>{t("DevTools profile", "DevTools 配置")}</Text>
        {choices("devtools_profile", t("DevTools profile", "DevTools 配置"), PROFILES)}
      </View>
      <View class={GROUP}>
        <Text class={HEADING}>{t("Security", "安全")}</Text>
        <Each of={SECURITY}>{field => toggle(field())}</Each>
        <Text class={MUTED}>{t("Enter one domain per line.", "每行输入一个域名。")}</Text>
        {input("blocked_domains", true)}
        {input("allowed_domains", true)}
      </View>
    </If>
  </View>;
}
