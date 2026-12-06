import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { GatewayCredentials } from "./GatewayCredentials";
import { SettingsButton, SettingsGroup, SettingsInput, SettingsRow } from "./SettingsControls";
import { SettingsSelect } from "./SettingsSelect";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Rule = Record<string, string>;
type RuleField = readonly [key: string, label: string, chinese: string, choices?: readonly string[]];
const patternFields = [["pattern", "Pattern", "模式"], ["reason", "Reason", "原因"]] as const;
const piiFields = [
  ["name", "Name", "名称"], ["pattern", "Pattern", "模式"], ["placeholder", "Replacement", "替换文字"],
  ["severity", "Severity", "严重程度", ["low", "medium", "high", "critical"]],
  ["action", "Action", "操作", ["block", "warn", "off"]],
] as const;
const aliasFields = [["alias", "Alias", "别名"], ["secret_name", "Secret name", "密钥名称"]] as const;
const leakFields = [["name", "Name", "名称"], ["pattern", "Pattern", "模式"]] as const;
const rateLanes = [["read", "Read", "读取"], ["write", "Write", "写入"], ["dangerous", "Dangerous", "危险"], ["admin", "Admin", "管理"]] as const;
const rateFields = [["max_requests", "Maximum requests", "最大请求数"], ["window_secs", "Window (seconds)", "窗口（秒）"], ["burst_allow", "Burst allowance", "突发额度"]] as const;
type RateLane = typeof rateLanes[number][0];
type RateField = typeof rateFields[number][0];
type RateLimit = { enabled: boolean } & Record<RateLane, Record<RateField, number>>;
type RateEdits = Partial<Record<RateLane, Partial<Record<RateField, string>>>>;
type NetworkAccess = "localhost" | "allnetworks";
type SecurityConfig = {
  shell_security: { enable_custom_patterns: boolean; custom_blocked?: Rule[]; custom_danger?: Rule[] };
  custom_pii_rules: Rule[];
  secrets_protection: { virtual_keys?: Rule[]; custom_leak_patterns?: Rule[] };
  sandbox_rate_limit: RateLimit;
  network_access: NetworkAccess;
  ssrf_enabled: boolean;
  ssrf_allow_private_network: boolean;
  ssrf_max_redirects: number;
  ssrf_allowed_hosts: string[];
  ssrf_blocked_hosts: string[];
};

type Draft = {
  network: NetworkAccess;
  protectOutbound: boolean;
  allowPrivate: boolean;
  redirects: string;
  allowed: string;
  blocked: string;
  rules: Pick<SecurityConfig, "shell_security" | "custom_pii_rules" | "secrets_protection" | "sandbox_rate_limit">;
  rateEdits: RateEdits;
};

function draftOf(config: SecurityConfig): Draft {
  return {
    network: config.network_access,
    protectOutbound: config.ssrf_enabled,
    allowPrivate: config.ssrf_allow_private_network,
    redirects: `${config.ssrf_max_redirects}`,
    allowed: config.ssrf_allowed_hosts.join("\n"),
    blocked: config.ssrf_blocked_hosts.join("\n"),
    rules: {
      shell_security: config.shell_security,
      custom_pii_rules: config.custom_pii_rules,
      secrets_protection: config.secrets_protection,
      sandbox_rate_limit: config.sandbox_rate_limit,
    },
    rateEdits: {},
  };
}

function configOf(draft: Draft): SecurityConfig {
  const redirects = Number(draft.redirects);
  if (!draft.redirects.trim() || !Number.isInteger(redirects) || redirects < 0 || redirects > 255) {
    throw new Error("Maximum redirects must be a whole number from 0 to 255.");
  }
  const lists = (value: string) => value.split(/[\n,]/).map(entry => entry.trim()).filter(Boolean);
  const sandbox_rate_limit = { ...draft.rules.sandbox_rate_limit };
  for (const [lane, title] of rateLanes) {
    const edits = draft.rateEdits[lane];
    if (!edits) continue;
    sandbox_rate_limit[lane] = { ...sandbox_rate_limit[lane] };
    for (const [field, label] of rateFields) {
      const value = edits[field]?.trim();
      if (value === undefined) continue;
      const number = Number(value);
      const max = field === "window_secs" ? Number.MAX_SAFE_INTEGER : 0xffff_ffff;
      if (!/^\d+$/.test(value) || !Number.isSafeInteger(number) || number > max) {
        throw new Error(`${title}: ${label} requires a whole number from 0 to ${max}.`);
      }
      sandbox_rate_limit[lane][field] = number;
    }
  }
  return {
    ...draft.rules,
    sandbox_rate_limit,
    network_access: draft.network,
    ssrf_enabled: draft.protectOutbound,
    ssrf_allow_private_network: draft.allowPrivate,
    ssrf_max_redirects: redirects,
    ssrf_allowed_hosts: lists(draft.allowed),
    ssrf_blocked_hosts: lists(draft.blocked),
  };
}

function RuleRows(props: {
  title: string;
  rows: readonly Rule[];
  fields: readonly RuleField[];
  defaults: Rule;
  disabled: boolean;
  chinese: () => boolean;
  onChange: (rows: Rule[]) => void;
}) {
  const tr = (en: string, zh: string) => props.chinese() ? zh : en;
  const update = (index: number, key: string, value: string) =>
    props.onChange(props.rows.map((row, i) => i === index ? { ...row, [key]: value } : row));
  return <SettingsGroup title={props.title}>
    <Each of={props.rows.map((_, index) => index)} key={(index) => index}>{(index) => <View class="gap-2 border-b border-border pb-2">
      <Each of={props.fields} key={([key]) => key}>{(field) => {
        const label = () => tr(field()[1], field()[2]);
        const value = () => props.rows[index()]?.[field()[0]] ?? props.defaults[field()[0]] ?? "";
        const name = () => `${props.title} ${index() + 1} ${label()}`;
        return <View class="gap-1">
          <Text>{label()}</Text>
          <If when={field()[3]} else={<SettingsInput accessibilityLabel={name()} value={value()} disabled={props.disabled}
            onChange={({ value }) => update(index(), field()[0], value)} />}>
            {(choices) => <SettingsSelect label={name()} value={value()} disabled={props.disabled}
              items={choices().map(value => ({ value, title: value }))}
              onChange={value => { if (value !== null) update(index(), field()[0], value); }} />}
          </If>
        </View>;
      }}</Each>
      <SettingsButton class="self-start" disabled={props.disabled} label={`${tr("Remove", "移除")} ${props.title} ${index() + 1}`}
        onPress={() => props.onChange(props.rows.filter((_, i) => i !== index()))} />
    </View>}</Each>
    <SettingsButton class="self-start" label={`${tr("Add", "添加")} ${props.title}`} disabled={props.disabled}
      onPress={() => props.onChange([...props.rows, { ...props.defaults }])} />
  </SettingsGroup>;
}

export function GatewaySecurity(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const tr = (en: string, zh: string) => props.chinese() ? zh : en;
  const draft = signal<Draft | null>(null);
  const loaded = signal<SecurityConfig | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const confirm = signal(false);
  const status = signal("");
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const blocked = () => pending() || needsRefresh();
  const current = () => draft()!;
  const change = (patch: Partial<Draft>) => {
    if (draft() && !blocked()) draft.set({ ...current(), ...patch });
  };
  const rules = () => current().rules;
  function updateRules(patch: Partial<Draft["rules"]>) {
    change({ rules: { ...rules(), ...patch } });
  }
  const shell = () => rules().shell_security;
  const secrets = () => rules().secrets_protection;
  const rate = () => rules().sandbox_rate_limit;
  const accessChanged = () => loaded()?.network_access !== draft()?.network
    || loaded()?.ssrf_enabled !== draft()?.protectOutbound
    || loaded()?.ssrf_allow_private_network !== draft()?.allowPrivate;

  async function perform(save = false) {
    if (!active() || pending() || (save && (!draft() || needsRefresh()))) return;
    status.set("");
    confirm.set(false);
    pending.set(true);
    let writeStarted = false;
    let saved = false;
    try {
      let restart = false;
      if (save) {
        const config = configOf(current());
        writeStarted = true;
        const reply = await sdk.invoke("security_config.update", {
          ...config, idempotency_key: newIdempotencyKey(),
        }) as { needs_restart: boolean };
        saved = true;
        restart = reply.needs_restart;
      }
      const readback = await sdk.invoke("security_config.get") as SecurityConfig;
      if (!active()) return;
      const next = draftOf(readback);
      loaded.set(readback);
      draft.set(next);
      needsRefresh.set(false);
      if (save) status.set(restart ? "Security settings saved. Restart the Gateway to apply all changes." : "Security settings saved.");
    } catch (failure) {
      if (!active()) return;
      if (saved || (writeStarted && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE)) {
        needsRefresh.set(true);
        status.set("Refresh security settings to check the result before saving again.");
      } else {
        status.set((failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  void perform();
  return <View class="gap-4">
    <Text role="header">Security</Text>
    <Button disabled={pending()} onPress={() => void perform()}><Text>Refresh security settings</Text></Button>
    <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
    <If when={draft() !== null}>{() => <View class="gap-4">
      <Text role="header">Gateway access</Text>
      <Text>Gateway binds to {current().network === "localhost" ? "loopback only" : "all networks"}.</Text>
      <Button disabled={blocked()} onPress={() => change({ network: current().network === "localhost" ? "allnetworks" : "localhost" })}>
        <Text>{current().network === "localhost" ? "Use all networks" : "Use loopback only"}</Text>
      </Button>
      <Text role="header">Outbound request protection</Text>
      <Button disabled={blocked()} onPress={() => change({ protectOutbound: !current().protectOutbound })}>
        <Text>{current().protectOutbound ? "Disable outbound protection" : "Enable outbound protection"}</Text>
      </Button>
      <Button disabled={blocked() || !current().protectOutbound} onPress={() => change({ allowPrivate: !current().allowPrivate })}>
        <Text>{current().allowPrivate ? "Block private networks" : "Allow private networks"}</Text>
      </Button>
      <Text>Maximum redirects</Text>
      <Input accessibilityLabel="Maximum redirects" value={current().redirects} disabled={blocked()}
        onChange={({ value }) => change({ redirects: value })} />
      <Text>Allowed hosts</Text>
      <Input accessibilityLabel="Allowed hosts" value={current().allowed} disabled={blocked()} multiline
        onChange={({ value }) => change({ allowed: value })} />
      <Text>Blocked hosts</Text>
      <Input accessibilityLabel="Blocked hosts" value={current().blocked} disabled={blocked()} multiline
        onChange={({ value }) => change({ blocked: value })} />
      <SettingsGroup title={tr("Shell rules", "Shell 规则")}>
        <SettingsButton class="self-start" disabled={blocked()}
          label={shell().enable_custom_patterns ? tr("Disable custom shell rules", "停用自定义 Shell 规则") : tr("Enable custom shell rules", "启用自定义 Shell 规则")}
          onPress={() => updateRules({ shell_security: { ...shell(), enable_custom_patterns: !shell().enable_custom_patterns } })} />
        <RuleRows title={tr("Blocked shell rule", "Shell 阻止规则")} rows={shell().custom_blocked ?? []} fields={patternFields}
          defaults={{ pattern: "" }} chinese={props.chinese} disabled={blocked()}
          onChange={custom_blocked => updateRules({ shell_security: { ...shell(), custom_blocked } })} />
        <RuleRows title={tr("Dangerous shell rule", "Shell 危险规则")} rows={shell().custom_danger ?? []} fields={patternFields}
          defaults={{ pattern: "" }} chinese={props.chinese} disabled={blocked()}
          onChange={custom_danger => updateRules({ shell_security: { ...shell(), custom_danger } })} />
      </SettingsGroup>
      <RuleRows title={tr("Custom PII rule", "自定义个人信息规则")} rows={rules().custom_pii_rules} fields={piiFields}
        defaults={{ name: "", pattern: "", placeholder: "[CUSTOM_PII]", severity: "low", action: "block" }}
        chinese={props.chinese} disabled={blocked()}
        onChange={custom_pii_rules => updateRules({ custom_pii_rules })} />
      <RuleRows title={tr("Secret alias", "密钥别名")} rows={secrets().virtual_keys ?? []} fields={aliasFields}
        defaults={{ alias: "", secret_name: "" }} chinese={props.chinese} disabled={blocked()}
        onChange={virtual_keys => updateRules({ secrets_protection: { ...secrets(), virtual_keys } })} />
      <RuleRows title={tr("Secret leak rule", "密钥泄露规则")} rows={secrets().custom_leak_patterns ?? []} fields={leakFields}
        defaults={{ name: "", pattern: "" }} chinese={props.chinese} disabled={blocked()}
        onChange={custom_leak_patterns => updateRules({ secrets_protection: { ...secrets(), custom_leak_patterns } })} />
      <SettingsGroup title={tr("Sandbox rate limits", "沙箱速率限制")}>
        <SettingsButton class="self-start" disabled={blocked()}
          label={rate().enabled ? tr("Disable rate limits", "停用速率限制") : tr("Enable rate limits", "启用速率限制")}
          onPress={() => updateRules({ sandbox_rate_limit: { ...rate(), enabled: !rate().enabled } })} />
        <Each of={rateLanes} key={([lane]) => lane}>{(entry) => <SettingsGroup title={tr(entry()[1], entry()[2])}>
          <SettingsRow>
            <Each of={rateFields} key={([field]) => field}>{(spec) => {
              const lane = () => entry()[0];
              const field = () => spec()[0];
              const label = () => tr(spec()[1], spec()[2]);
              return <View class="min-w-28 flex-1 gap-1">
                <Text>{label()}</Text>
                <SettingsInput accessibilityLabel={`${tr(entry()[1], entry()[2])} ${label()}`}
                  value={current().rateEdits[lane()]?.[field()] ?? `${rate()[lane()][field()]}`} disabled={blocked()}
                  onChange={({ value }) => change({ rateEdits: {
                    ...current().rateEdits, [lane()]: { ...current().rateEdits[lane()], [field()]: value },
                  } })} />
              </View>;
            }}</Each>
          </SettingsRow>
        </SettingsGroup>}</Each>
      </SettingsGroup>
      <Text>Built-in search PII settings are under Search settings.</Text>
      <SettingsButton class="self-start" label="Save security settings" disabled={blocked() || confirm()} onPress={() => {
        if (accessChanged()) confirm.set(true);
        else void perform(true);
      }} />
      <If when={confirm()}>{() => <View class="gap-2">
        <Text>Apply the changes to Gateway access or outbound protection?</Text>
        <Button onPress={() => confirm.set(false)}><Text>Cancel access changes</Text></Button>
        <Button disabled={blocked()} onPress={() => void perform(true)}><Text>Confirm access changes</Text></Button>
      </View>}</If>
      <GatewayCredentials sdk={sdk} />
    </View>}</If>
  </View>;
}
