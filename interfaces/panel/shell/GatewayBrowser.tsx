import { cleanup, signal, Text, View } from "nsh";
import { Input, Radio, RadioGroup, Switch } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { PANEL_CARD, PANEL_CONTROL, PANEL_FIELD } from "./panelLook";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";
import { SettingsButton } from "./SettingsControls";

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
};
type BrowserSnapshot = BrowserSettings & { headless_shadowed_by?: string[] };
type Runtime = { name: string; status: string; supported_on_current_os: boolean };
type UpdateReceipt = {
  success?: boolean;
  reload_impact?: { kind?: string };
  headless_shadowed_by?: string[];
  provider?: { error?: string | null } | null;
};
type Field = keyof BrowserSettings;
type TextField = "nav_timeout_secs" | "action_timeout_secs" | "blocked_domains" | "allowed_domains";
type SwitchField = "headless" | "block_private" | "block_secrets_in_url" | "block_secrets_in_input" | "redact_secrets_in_content";
type Label = readonly [en: string, zh: string];
type Attempt = { value: BrowserSettings[Field]; id: string };
type Feedback = { state: "saving" | "saved" | "restart" | "error" | "unknown"; message?: string; attempt?: Attempt; canRetry?: boolean };
const driverLabels: Record<string, Label> = {
  managed: ["Managed browser", "托管浏览器"],
  existing_session: ["Existing Chrome session", "现有 Chrome 会话"],
  cdp: ["CDP browser", "CDP 浏览器"],
};
const devtoolsLabels: Record<string, Label> = {
  user: ["Your Chrome", "你的 Chrome"], managed: ["Managed Chrome", "托管 Chrome"],
};
const card = `${PANEL_CARD} min-w-0 gap-3 p-4`;
const cardTitle = "text-base font-semibold text-foreground";

export function GatewayBrowser(props: { sdk: PanelSdk; chinese: () => boolean; openRuntimes: () => void }) {
  const sdk = props.sdk;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const label = (pair: Label) => t(...pair);
  const config = signal<BrowserSnapshot | null>(null);
  const runtime = signal<Runtime[] | null>(null);
  const readError = signal<string | null>(null);
  const runtimeError = signal<string | null>(null);
  const reading = signal(false);
  const feedback = signal<Partial<Record<Field, Feedback>>>({});
  const pending = () => Object.values(feedback()).some((entry) => entry?.state === "saving");
  const uncertain = () => Object.values(feedback()).some((entry) => entry?.state === "unknown");
  const disabled = (key: Field) => reading() || ["saving", "unknown"].includes(feedback()[key]?.state ?? "");
  const setFeedback = (key: Field, entry?: Feedback) => feedback.update((current) => ({ ...current, [key]: entry }));
  const required = () => {
    const current = config();
    return current ? PanelModel.browserRequiredRuntimes(current.default_driver) as string[] | null : null;
  };
  const runtimeStatus = () => {
    const names = required();
    const rows = runtime();
    if (!names) return t("Runtime requirements are unknown for this driver.", "此驱动的运行时要求未知。");
    if (names.length === 0) return t("Aleph installs no runtime for this driver.", "Aleph 无需为此驱动安装运行时。");
    if (runtimeError()) return t(`Runtime status unavailable. ${runtimeError()}`, `无法读取运行时状态。${runtimeError()}`);
    if (!rows) return t("Checking browser runtimes…", "正在检查浏览器运行时…");
    const unsupported = names.filter((name) => rows.some((row) => row.name === name && !row.supported_on_current_os));
    const missing = names.filter((name) => {
      const row = rows.find((entry) => entry.name === name);
      return !row || (row.supported_on_current_os && row.status !== "ready");
    });
    const notices = [];
    if (unsupported.length) notices.push(t(`Browser runtimes unsupported on this OS: ${unsupported.join(", ")}`,
      `当前系统不支持以下浏览器运行时：${unsupported.join("、")}`));
    if (missing.length) notices.push(t(`Browser runtimes unavailable: ${missing.join(", ")}`,
      `浏览器运行时不可用：${missing.join("、")}`));
    return notices.join("\n") || t("Browser runtimes are ready.", "浏览器运行时已就绪。");
  };

  async function read() {
    if (!active() || reading() || pending()) return;
    reading.set(true);
    readError.set(null);
    try {
      const current = await sdk.invoke("browser_config.get") as BrowserSnapshot;
      if (!active()) return;
      config.set(current);
      feedback.update((entries) => Object.fromEntries(Object.entries(entries).map(([key, entry]) => [
        key, entry?.state === "unknown" ? { ...entry, canRetry: true } : entry,
      ])));
    } catch (failure) {
      if (active()) readError.set((failure as Error).message);
    } finally {
      if (active()) reading.set(false);
    }
  }

  async function readRuntime() {
    try {
      const result = await sdk.invoke("runtimes.list") as { runtimes: Runtime[] };
      if (active()) { runtime.set(result.runtimes); runtimeError.set(null); }
    } catch (failure) {
      if (active()) runtimeError.set((failure as Error).message);
    }
  }

  async function commit(key: Field, value: BrowserSettings[Field], retry?: Attempt): Promise<boolean> {
    if (!active() || !config() || (retry ? reading() || !feedback()[key]?.canRetry : disabled(key))) return false;
    if (!retry && JSON.stringify(config()?.[key]) === JSON.stringify(value)) {
      if (feedback()[key]?.state === "error") setFeedback(key);
      return true;
    }
    const attempt = retry ?? { value, id: newIdempotencyKey() };
    setFeedback(key, { state: "saving", attempt });
    try {
      const receipt = await sdk.invoke("browser_config.update", { [key]: value, idempotency_key: attempt.id }) as UpdateReceipt;
      if (!active()) return false;
      if (receipt?.success !== true) throw new Error("Missing browser update receipt");
      // A cached retry receipt may predate edits from a different window.
      let confirmed = value;
      let overrides = receipt.headless_shadowed_by;
      if (retry) {
        try {
          const snapshot = await sdk.invoke("browser_config.get") as BrowserSnapshot;
          confirmed = snapshot[key];
          overrides = snapshot.headless_shadowed_by;
        } catch (failure) {
          if (active()) {
            readError.set((failure as Error).message);
            setFeedback(key, { state: "unknown", attempt });
          }
          return false;
        }
      }
      if (!active()) return false;
      const profile = key === "default_driver" ? "default" : key === "devtools_profile" ? "user" : null;
      config.update((current) => {
        if (!current) return current;
        const shadowed = current.headless_shadowed_by;
        if (!profile || !overrides) return { ...current, [key]: confirmed };
        const names = (shadowed ?? []).filter((name) => name !== profile);
        if (overrides.includes(profile)) names.push(profile);
        return { ...current, [key]: confirmed, headless_shadowed_by: names.sort() };
      });
      setFeedback(key, { state: receipt.reload_impact?.kind === "restart" ? "restart" : "saved", message: receipt.provider?.error ?? undefined });
      return true;
    } catch (failure) {
      if (active()) {
        const definite = failure instanceof RpcError && failure.code !== HOST_UNAVAILABLE
          && failure.message !== "Request timed out waiting for in-flight duplicate";
        setFeedback(key, definite ? { state: "error", message: failure.message, attempt } : { state: "unknown", attempt });
      }
      return false;
    }
  }

  function Status({ field, retryRejected, onSaved }: { field: Field; retryRejected?: boolean; onSaved?: () => void }) {
    const entry = () => feedback()[field];
    const message = () => {
      const state = entry();
      switch (state?.state) {
        case "saving": return t("Saving…", "正在保存…");
        case "saved": return t("Saved.", "已保存。");
        case "restart": return state.message
          ? t(`Saved. Runtime application is unconfirmed. ${state.message}`, `已保存，运行时应用尚未确认。${state.message}`)
          : t("Saved. Restart to apply.", "已保存，重启后生效。");
        case "unknown": return state.canRetry
          ? t("Save result unknown. Retry the same change.", "保存结果未知，请重试原有变更。")
          : t("Save result unknown. Refresh before trying again.", "保存结果未知，请先刷新再重试。");
        case "error": return state.message;
      }
    };
    const canRetry = () => entry()?.canRetry || (retryRejected && entry()?.state === "error" && entry()?.attempt);
    return <>
      <If when={message()}>{() => <Text accessibilityLiveRegion="polite" class={
        entry()?.state === "error" || entry()?.state === "unknown" || entry()?.message && entry()?.state === "restart"
          ? "text-sm text-destructive" : "text-sm text-muted-foreground"
      }>{message()}</Text>}</If>
      <If when={canRetry()}><SettingsButton label={t("Retry save", "重试保存")} class="self-start" disabled={reading()}
        onPress={() => {
          const previous = entry();
          if (previous?.attempt) void commit(field, previous.attempt.value,
            previous.state === "unknown" ? previous.attempt : undefined).then((saved) => { if (saved) onSaved?.(); });
        }} /></If>
    </>;
  }

  function Choices({ field, title, options }: { field: "default_driver" | "devtools_profile"; title: Label; options: string[] }) {
    const labels = field === "default_driver" ? driverLabels : devtoolsLabels;
    return <View class="gap-2">
      <Text class="font-medium text-foreground">{label(title)}</Text>
      <RadioGroup accessibilityLabel={label(title)} class="flex-row flex-wrap gap-2">
        <Each of={options} key={(option) => option}>{(option) => {
          const name = () => labels[option()] ? label(labels[option()]) : option();
          return <Radio class={`${PANEL_CONTROL} checked:border-primary checked:bg-accent`} accessibilityLabel={name()}
            checked={(feedback()[field]?.attempt?.value ?? config()?.[field]) === option()} disabled={disabled(field)}
            onChange={({ checked }) => { if (checked) void commit(field, option()); }}>
            <Text>{name()}</Text>
          </Radio>;
        }}</Each>
      </RadioGroup>
      <Status field={field} retryRejected />
    </View>;
  }

  function Toggle({ field, title }: { field: SwitchField; title: Label }) {
    return <If when={typeof config()?.[field] === "boolean"}>
      <View class="gap-1">
        <View class="flex-row items-center gap-2">
          <Switch accessibilityLabel={label(title)} checked={(feedback()[field]?.attempt?.value ?? config()?.[field]) === true} disabled={disabled(field)}
            onChange={({ checked }) => { void commit(field, checked); }}
            class="shrink-0 rounded-full focus-visible:outline focus-visible:outline-ring disabled:opacity-50"
            trackClass="h-5 w-9 rounded-full bg-muted p-0.5 checked:bg-primary"
            thumbClass="size-4 rounded-full bg-background transition-transform checked:translate-x-4" />
          <Text class="flex-1 text-foreground">{label(title)}</Text>
        </View>
        <Status field={field} retryRejected />
      </View>
    </If>;
  }

  function SettingText({ field, title }: { field: TextField; title: Label }) {
    const draft = signal<string | null>(null);
    const domains = field === "blocked_domains" || field === "allowed_domains";
    const value = () => {
      const saved = config()?.[field];
      return draft() ?? (Array.isArray(saved) ? saved.join("\n") : String(saved ?? ""));
    };
    async function save() {
      const text = draft();
      if (text === null || disabled(field)) return;
      if (field === "blocked_domains" || field === "allowed_domains") {
        if (await commit(field, text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean))) draft.set(null);
        return;
      }
      const seconds = Number(text.trim());
      if (!/^\d+$/.test(text.trim()) || !Number.isSafeInteger(seconds) || seconds < 1) {
        setFeedback(field, { state: "error", message: t("Enter a positive whole number of seconds.", "请输入大于零的整数秒数。") });
        return;
      }
      if (await commit(field, seconds)) draft.set(null);
    }
    return <View class="gap-1">
      <Text class="text-foreground">{label(title)}</Text>
      <Input class={PANEL_FIELD} accessibilityLabel={label(title)} disabled={disabled(field)}
        multiline={domains} value={value()} onChange={({ value }) => {
          if (disabled(field)) return;
          draft.set(value);
          setFeedback(field);
        }} onBlur={() => void save()} onSubmit={domains ? undefined : () => void save()} />
      <Status field={field} onSaved={() => draft.set(null)} />
    </View>;
  }

  void read();
  void readRuntime();

  return <View class="gap-3">
    <If when={!config() && reading()}><Text class="text-muted-foreground" accessibilityLiveRegion="polite">{t("Reading browser settings…", "正在读取浏览器设置…")}</Text></If>
    <If when={readError()}><Text class="text-destructive" accessibilityLiveRegion="polite">{readError()}</Text></If>
    <If when={readError() || runtimeError() || uncertain()}>
      <SettingsButton label={t("Refresh browser settings", "刷新浏览器设置")} class="self-start"
        disabled={reading() || pending()} onPress={() => { void read(); void readRuntime(); }} />
    </If>
    <If when={config() !== null}>
      <View class={card} accessibilityLabel={t("Browser driver", "浏览器驱动")} role="group">
        <Text role="header" class={cardTitle}>{t("Browser driver", "浏览器驱动")}</Text>
        <Choices field="default_driver" title={["Default driver", "默认驱动"]} options={PanelModel.browserDrivers()} />
        <Text class="text-sm text-muted-foreground" accessibilityLiveRegion="polite">{runtimeStatus()}</Text>
        <SettingsButton class="self-start" label={t("Manage runtimes", "管理运行时")} onPress={props.openRuntimes} />
        <Toggle field="headless" title={["Run managed browsers headless", "以无头模式运行托管浏览器"]} />
        <If when={config()?.headless_shadowed_by?.length}>
          <Text class="text-sm text-muted-foreground">{t(`These profiles override the headless default: ${config()?.headless_shadowed_by?.join(", ")}`,
            `以下配置覆盖默认的无头模式：${config()?.headless_shadowed_by?.join("、")}`)}</Text>
        </If>
      </View>
      <View class={card} accessibilityLabel={t("DevTools profile", "DevTools 配置")} role="group">
        <Text role="header" class={cardTitle}>{t("DevTools profile", "DevTools 配置")}</Text>
        <Choices field="devtools_profile" title={["Chrome profile", "Chrome 配置"]} options={["user", "managed"]} />
      </View>
      <View class={card} accessibilityLabel={t("Network and credentials", "网络与凭据")} role="group">
        <Text role="header" class={cardTitle}>{t("Network and credentials", "网络与凭据")}</Text>
        <Toggle field="block_private" title={["Block private network access", "阻止访问私有网络"]} />
        <Toggle field="block_secrets_in_url" title={["Block credentials in URLs", "阻止在 URL 中传入凭据"]} />
        <Toggle field="block_secrets_in_input" title={["Block credentials in page input", "阻止向页面输入凭据"]} />
        <Toggle field="redact_secrets_in_content" title={["Redact credentials in page content", "遮盖页面内容中的凭据"]} />
        <Text class="text-sm text-muted-foreground">{t("Enter one domain per line.", "每行输入一个域名。")}</Text>
        <SettingText field="blocked_domains" title={["Blocked domains", "禁止访问的域名"]} />
        <SettingText field="allowed_domains" title={["Allowed domains", "允许访问的域名"]} />
      </View>
      <View class={card} accessibilityLabel={t("Timeouts", "超时")} role="group">
        <Text role="header" class={cardTitle}>{t("Timeouts", "超时")}</Text>
        <SettingText field="nav_timeout_secs" title={["Navigation timeout (seconds)", "导航超时（秒）"]} />
        <SettingText field="action_timeout_secs" title={["Action timeout (seconds)", "操作超时（秒）"]} />
      </View>
    </If>
  </View>;
}
