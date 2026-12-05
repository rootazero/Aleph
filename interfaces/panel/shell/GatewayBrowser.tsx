import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PANEL_CONTROL, PANEL_FIELD } from "./panelLook";
import { RpcError, type PanelSdk } from "./sdk";

type BrowserSettings = {
  default_driver: "managed" | "existing_session" | "cdp";
  engine: "obscura" | "chromium";
  headless: boolean;
  nav_timeout_secs: number;
  action_timeout_secs: number;
  devtools_profile: "auto" | "managed" | "off";
  allow_insecure_devtools: boolean;
  remote_allow_origins: string[];
  blocked_domains: string[];
  headless_shadowed_by?: string | null;
};

type Field = keyof BrowserSettings;
type DraftField = "nav_timeout_secs" | "action_timeout_secs" | "remote_allow_origins" | "blocked_domains";
type FieldState = "saving" | "refused" | "uncertain";
type Receipt = { success?: boolean; reload_impact?: { kind?: string } };
type Runtime = { name: string; status: string; supported_on_current_os: boolean };
type Copy = { en: string; zh: string };

const GROUPS = {
  driver: { en: "Default browser mode", zh: "默认浏览器模式" },
  engine: { en: "Playwright CLI engine", zh: "Playwright CLI 引擎" },
  devtools: { en: "DevTools profile", zh: "DevTools 配置" },
  security: { en: "Security", zh: "安全" },
} satisfies Record<string, Copy>;
const DRIVERS: { value: BrowserSettings["default_driver"]; en: string; zh: string }[] = [
  { value: "managed", en: "Managed browser", zh: "托管浏览器" },
  { value: "existing_session", en: "Existing session", zh: "现有会话" },
  { value: "cdp", en: "DevTools (CDP)", zh: "DevTools（CDP）" },
];
const PROFILES: { value: BrowserSettings["devtools_profile"]; en: string; zh: string }[] = [
  { value: "auto", en: "Auto", zh: "自动" },
  { value: "managed", en: "Managed profile", zh: "托管配置" },
  { value: "off", en: "Off", zh: "关闭" },
];
const LABELS: Record<DraftField, Copy> = {
  nav_timeout_secs: { en: "Navigation timeout", zh: "导航超时" },
  action_timeout_secs: { en: "Action timeout", zh: "操作超时" },
  remote_allow_origins: { en: "Remote allow origins", zh: "远程允许来源" },
  blocked_domains: { en: "Blocked domains", zh: "阻止的域名" },
};

export function GatewayBrowser(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const settings = signal<BrowserSettings | null>(null);
  const drafts = signal<Record<DraftField, string>>({
    nav_timeout_secs: "", action_timeout_secs: "", remote_allow_origins: "", blocked_domains: "",
  });
  const states = signal<Partial<Record<Field, FieldState>>>({});
  const notices = signal<Partial<Record<Field, string>>>({});
  const runtimes = signal<Runtime[] | null>(null);
  const runtimeUnknown = signal(false);
  let mounted = true;
  let generation = 0;
  const queues = new Map<Field, Promise<void>>();
  const latest = new Map<Field, unknown>();
  const text = (copy: Copy) => props.chinese() ? copy.zh : copy.en;
  const active = (request: number) => mounted && sdk.active() && request === generation;
  const setState = (field: Field, state?: FieldState) => {
    const next = { ...states() };
    if (state) next[field] = state; else delete next[field];
    states.set(next);
  };
  const setNotice = (field: Field, notice?: string) => {
    const next = { ...notices() };
    if (notice) next[field] = notice; else delete next[field];
    notices.set(next);
  };
  const setDraft = (field: DraftField, value: string) => drafts.set({ ...drafts(), [field]: value });

  function validate(value: unknown): BrowserSettings {
    const candidate = value as BrowserSettings | null;
    if (!candidate || !DRIVERS.some(({ value: driver }) => driver === candidate.default_driver)
      || !["obscura", "chromium"].includes(candidate.engine)
      || !PROFILES.some(({ value: profile }) => profile === candidate.devtools_profile)
      || typeof candidate.headless !== "boolean" || typeof candidate.allow_insecure_devtools !== "boolean"
      || !Number.isSafeInteger(candidate.nav_timeout_secs) || !Number.isSafeInteger(candidate.action_timeout_secs)
      || !Array.isArray(candidate.remote_allow_origins) || !Array.isArray(candidate.blocked_domains)) {
      throw new Error("Invalid browser settings");
    }
    return candidate;
  }

  function present(value: BrowserSettings) {
    settings.set(value);
    drafts.set({
      nav_timeout_secs: String(value.nav_timeout_secs), action_timeout_secs: String(value.action_timeout_secs),
      remote_allow_origins: value.remote_allow_origins.join("\n"), blocked_domains: value.blocked_domains.join("\n"),
    });
  }

  async function read(request = generation, resetDrafts = true) {
    try {
      const confirmed = validate(await sdk.invoke("browser_config.get"));
      if (!active(request)) return null;
      if (resetDrafts) present(confirmed); else settings.set(confirmed);
      return confirmed;
    } catch {
      if (active(request)) settings.set(null);
      return null;
    }
  }

  async function loadRuntimes(request = generation) {
    try {
      const answer = await sdk.invoke("runtimes.list") as { runtimes?: Runtime[] } | null;
      if (!active(request)) return;
      if (!Array.isArray(answer?.runtimes)) throw new Error("Missing runtime inventory");
      runtimes.set(answer.runtimes);
      runtimeUnknown.set(false);
    } catch {
      if (active(request)) { runtimes.set(null); runtimeUnknown.set(true); }
    }
  }

  function load() {
    const request = ++generation;
    settings.set(null);
    runtimes.set(null);
    runtimeUnknown.set(false);
    states.set({});
    notices.set({});
    latest.clear();
    void read(request);
    void loadRuntimes(request);
  }

  function feedback(field: Field, receipt: Receipt | null) {
    const restart = receipt?.reload_impact?.kind === "restart";
    setNotice(field, props.chinese()
      ? `${text(LABELS[field as DraftField] ?? { en: field, zh: field })}已保存。${restart ? "需要重启。" : ""}`
      : `${LABELS[field as DraftField]?.en ?? field} saved.${restart ? " Restart required." : ""}`);
  }

  async function write(field: Field, value: unknown, request: number) {
    setState(field, "saving");
    setNotice(field);
    try {
      const receipt = await sdk.invoke("browser_config.update", { patch: { [field]: value } }) as Receipt | null;
      if (!active(request)) return;
      if (receipt?.success !== true) throw new RpcError(-32602, "Browser settings not confirmed");
      const current = settings();
      if (current) settings.set({ ...current, [field]: value });
      setState(field);
      feedback(field, receipt);
    } catch (error) {
      if (!active(request)) return;
      const refused = error instanceof RpcError && (error.code === -32602 || error.code === -32000);
      if (refused) {
        setState(field, "refused");
        setNotice(field, error.code === -32000
          ? (props.chinese() ? "浏览器设置需要管理员权限。" : "Browser settings require administrator permission.")
          : (props.chinese() ? "网关拒绝了此修改。" : "The Gateway rejected this change."));
        return;
      }
      // The request may have committed. Read once; never replay an uncertain write.
      const confirmed = await read(request, false);
      if (!active(request)) return;
      const matches = confirmed && JSON.stringify(confirmed[field]) === JSON.stringify(value);
      setState(field, matches ? undefined : "uncertain");
      setNotice(field, matches
        ? (props.chinese() ? "回读确认修改已保存。" : "Readback confirmed the change was saved.")
        : (props.chinese() ? "无法确认保存结果，请重试。" : "The save outcome could not be confirmed; retry when ready."));
    }
  }

  function save(field: Field, value: unknown) {
    if (!settings() || !sdk.active()) return;
    latest.set(field, value);
    const request = generation;
    const previous = queues.get(field) ?? Promise.resolve();
    const next = previous.then(async () => {
      // Coalesce edits made while a request was in flight; always write the latest draft.
      const pending = latest.get(field);
      latest.delete(field);
      if (pending !== undefined && active(request)) await write(field, pending, request);
    });
    queues.set(field, next);
    void next.finally(() => { if (queues.get(field) === next) queues.delete(field); });
  }

  function commit(field: DraftField) {
    if (!settings() || states()[field] === "saving") return;
    const raw = drafts()[field];
    let value: string[] | number;
    if (field === "nav_timeout_secs" || field === "action_timeout_secs") {
      const trimmed = raw.trim();
      const number = Number(trimmed);
      const min = field === "nav_timeout_secs" ? 5 : 1;
      const max = field === "nav_timeout_secs" ? 300 : 60;
      if (!/^\d+$/.test(trimmed) || !Number.isSafeInteger(number) || number < min || number > max) {
        setNotice(field, props.chinese()
          ? `请输入 ${min} 到 ${max} 之间的整数秒数。` : `Enter a whole number of seconds between ${min} and ${max}.`);
        return;
      }
      value = number;
    } else {
      value = raw.split("\n").map(line => line.trim()).filter(Boolean);
    }
    if (JSON.stringify(settings()?.[field]) === JSON.stringify(value)) { setNotice(field); return; }
    save(field, value);
  }

  function choice(field: "default_driver" | "devtools_profile", value: string) {
    if (settings()?.[field] !== value) save(field, value);
  }
  function toggle(field: "headless" | "allow_insecure_devtools", value: boolean) {
    if (settings()?.[field] !== value) save(field, value);
  }

  const stop = sdk.subscribe(() => load());
  cleanup(() => { mounted = false; generation += 1; stop(); });
  load();

  const choiceRow = (field: "default_driver" | "devtools_profile", options: { value: string; en: string; zh: string }[]) =>
    <View class="flex-row flex-wrap gap-2"><Each of={options} key={option => option.value}>{option =>
      <Button accessibilityLabel={field === "default_driver" ? `Default browser ${option().en}` : `DevTools ${option().en}`}
        class={PANEL_CONTROL} selected={settings()?.[field] === option().value}
        disabled={states()[field] === "saving"} onPress={() => choice(field, option().value)}>
        <Text>{text(option())}{settings()?.[field] === option().value ? " ✓" : ""}</Text>
      </Button>}
    </Each></View>;

  const retry = (field: Field) => <If when={states()[field] === "refused" || states()[field] === "uncertain"}>
    <Button accessibilityLabel={`${props.chinese() ? "重试" : "Retry"} ${LABELS[field as DraftField] ? text(LABELS[field as DraftField]) : field}`}
      class={PANEL_CONTROL} onPress={() => {
        if (LABELS[field as DraftField]) commit(field as DraftField);
        else if (field === "headless" || field === "allow_insecure_devtools") save(field, !settings()?.[field]);
        else save(field, field === "default_driver" ? settings()?.default_driver : settings()?.devtools_profile);
    }}><Text>{props.chinese() ? "重试" : "Retry"}</Text></Button>
  </If>;
  const notice = (field: Field) => <>
    <If when={notices()[field]}><Text class={states()[field] ? "text-destructive" : "text-muted-foreground"}>{notices()[field]}</Text></If>
    {retry(field)}
  </>;

  const effectiveEngine = () => settings()?.default_driver === "cdp" ? settings()?.engine : "chromium";
  const runtime = () => {
    const rows = runtimes();
    if (runtimeUnknown()) return props.chinese() ? "无法判断" : "Availability unknown";
    const name = effectiveEngine() === "obscura" ? "obscura" : "playwright-cli";
    const row = rows?.find(candidate => candidate.name === name);
    if (!row) return props.chinese() ? "无法判断" : "Availability unknown";
    if (!row.supported_on_current_os) return props.chinese() ? "当前网关系统不支持" : "Unsupported on this Gateway";
    if (row.status === "ready") return props.chinese() ? "就绪" : "Ready";
    return props.chinese() ? "缺少依赖" : "Missing dependencies";
  };

  return <View class="gap-4">
    <If when={!settings()}><Text class="text-muted-foreground">{props.chinese() ? "正在读取浏览器设置…" : "Loading browser settings…"}</Text></If>
    <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text class="font-semibold text-foreground">{text(GROUPS.driver)}</Text>
      {choiceRow("default_driver", DRIVERS)}
      {notice("default_driver")}
    </View>
    <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text class="font-semibold text-foreground">{text(GROUPS.engine)}</Text>
      <View class="flex-row flex-wrap gap-2"><Each of={(["obscura", "chromium"] as const)} key={engine => engine}>{engine =>
        <Button accessibilityLabel={`Engine ${engine()}`} class={PANEL_CONTROL} selected={settings()?.engine === engine()}
          disabled={states().engine === "saving"} onPress={() => { if (settings()?.engine !== engine()) save("engine", engine()); }}>
          <Text>{engine()}{settings()?.engine === engine() ? " ✓" : ""}</Text></Button>}
      </Each></View>
      <Text class="text-muted-foreground">{text(GROUPS.engine)} · {runtime()}</Text>
      <Button class={PANEL_CONTROL} accessibilityLabel={props.chinese() ? "打开运行时设置" : "Open runtime settings"}
        onPress={() => sdk.navigateSection("runtimes")}><Text>{props.chinese() ? "管理运行时" : "Manage runtimes"}</Text></Button>
      <If when={effectiveEngine() === "chromium"}>
        <Text>{props.chinese() ? "无头模式" : "Headless"}</Text>
        <View class="flex-row gap-2"><Each of={[true, false]} key={value => String(value)}>{value =>
          <Button accessibilityLabel={`Headless ${value() ? "On" : "Off"}`} class={PANEL_CONTROL}
            selected={settings()?.headless === value()} disabled={states().headless === "saving"}
            onPress={() => toggle("headless", value())}><Text>{value() ? (props.chinese() ? "开" : "On") : (props.chinese() ? "关" : "Off")}</Text></Button>}
        </Each></View>
        <If when={settings()?.headless_shadowed_by}><Text class="text-muted-foreground">{props.chinese()
          ? `无头设置被 ${settings()?.headless_shadowed_by} 覆盖。` : `Headless is overridden by ${settings()?.headless_shadowed_by}.`}</Text></If>
        {notice("headless")}
      </If>
      <If when={effectiveEngine() === "obscura"}><Text class="text-muted-foreground">{props.chinese() ? "Obscura 始终以无头模式运行。" : "Obscura always runs headless."}</Text></If>
      {(["nav_timeout_secs", "action_timeout_secs"] as const).map(field => <View class="gap-1">
        <Text>{text(LABELS[field])} ({props.chinese() ? "秒" : "seconds"})</Text>
        <Input accessibilityLabel={text(LABELS[field])} class={PANEL_FIELD} value={drafts()[field]}
          onChange={({ value }) => setDraft(field, value)} onSubmit={() => commit(field)} onBlur={() => commit(field)} />
        {notice(field)}
      </View>)}
      {notice("engine")}
    </View>
    <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text class="font-semibold text-foreground">{text(GROUPS.devtools)}</Text>
      {choiceRow("devtools_profile", PROFILES)}
      {notice("devtools_profile")}
    </View>
    <View class="gap-2 rounded-(--radius) border border-border bg-card p-3">
      <Text class="font-semibold text-foreground">{text(GROUPS.security)}</Text>
      <Text>{props.chinese() ? "允许不安全的 DevTools 连接" : "Allow insecure DevTools connections"}</Text>
      <View class="flex-row gap-2"><Each of={[true, false]} key={value => String(value)}>{value =>
        <Button accessibilityLabel={`Allow insecure DevTools connections ${value() ? "On" : "Off"}`} class={PANEL_CONTROL}
          selected={settings()?.allow_insecure_devtools === value()} disabled={states().allow_insecure_devtools === "saving"}
          onPress={() => toggle("allow_insecure_devtools", value())}><Text>{value() ? (props.chinese() ? "开" : "On") : (props.chinese() ? "关" : "Off")}</Text></Button>}
      </Each></View>
      {notice("allow_insecure_devtools")}
      <Text class="text-muted-foreground">{props.chinese() ? "凭据仍受保护：自动允许的来源、打开来源和已阻止域名不可编辑。" : "Credential protections remain enforced: auto-allowed origins, open origins, and open blocked domains are not editable."}</Text>
      <Text>{text(LABELS.remote_allow_origins)}</Text>
      <Input multiline accessibilityLabel={text(LABELS.remote_allow_origins)} class={PANEL_FIELD} value={drafts().remote_allow_origins}
        onChange={({ value }) => setDraft("remote_allow_origins", value)}
        onSubmit={() => commit("remote_allow_origins")} onBlur={() => commit("remote_allow_origins")} />
      {notice("remote_allow_origins")}
      <Text>{text(LABELS.blocked_domains)}</Text>
      <Input multiline accessibilityLabel={text(LABELS.blocked_domains)} class={PANEL_FIELD} value={drafts().blocked_domains}
        onChange={({ value }) => setDraft("blocked_domains", value)}
        onSubmit={() => commit("blocked_domains")} onBlur={() => commit("blocked_domains")} />
      {notice("blocked_domains")}
    </View>
  </View>;
}
