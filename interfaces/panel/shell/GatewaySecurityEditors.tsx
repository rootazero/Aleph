import { Text, View, type JSX } from "nsh";
import { SettingsButton, SettingsGroup, SettingsInput, SettingsRow } from "./SettingsControls";
import { SettingsSelect } from "./SettingsSelect";

export type NetworkAccess = "localhost" | "allnetworks";
type PiiAction = "off" | "warn" | "block";
type PiiSeverity = "low" | "medium" | "high" | "critical";
type RiskRule = { pattern: string; reason?: string };
type VirtualKey = { alias: string; secret_name: string };
type LeakPattern = { name: string; pattern: string };
type PiiRule = LeakPattern & { placeholder: string; severity: PiiSeverity; action: PiiAction };

const detectors = [
  ["email", "email"], ["phone", "phone"], ["id_card", "identity number"], ["bank_card", "bank card"],
] as const;
type Detector = typeof detectors[number][0];
type DetectorSwitches = Record<Detector | "enabled", boolean>;

const rateBuckets = [["read", "Read"], ["write", "Write"], ["dangerous", "Dangerous"], ["admin", "Admin"]] as const;
type RateBucket = typeof rateBuckets[number][0];
const uint32Max = 0xffff_ffff;
const rateFields = [
  ["max_requests", "max requests", uint32Max],
  ["window_secs", "window seconds", Number.MAX_SAFE_INTEGER],
  ["burst_allow", "burst allowance", uint32Max],
] as const;
type RateField = typeof rateFields[number][0];
type RateLimits<T> = { enabled: boolean } & Record<RateBucket, Record<RateField, T>>;

export type SecurityConfig = {
  network_access: NetworkAccess;
  ssrf_enabled: boolean;
  ssrf_allow_private_network: boolean;
  ssrf_max_redirects: number;
  ssrf_allowed_hosts: string[];
  ssrf_blocked_hosts: string[];
  shell_security: { enable_custom_patterns: boolean; custom_blocked?: RiskRule[]; custom_danger?: RiskRule[] };
  custom_pii_rules: PiiRule[];
  secrets_protection: { virtual_keys?: VirtualKey[]; custom_leak_patterns?: LeakPattern[] };
  sandbox_rate_limit: RateLimits<number>;
};

export type SecuritySnapshot = SecurityConfig & { revision?: string; builtin_pii?: DetectorSwitches };
type RuleRow<T> = T & { key: number };
export type SecurityDraft = {
  network: NetworkAccess;
  protectOutbound: boolean;
  allowPrivate: boolean;
  redirects: string;
  allowed: string;
  blocked: string;
  shellEnabled: boolean;
  blockedRules: RuleRow<RiskRule>[];
  dangerousRules: RuleRow<RiskRule>[];
  virtualKeys: RuleRow<VirtualKey>[];
  leakPatterns: RuleRow<LeakPattern>[];
  piiRules: RuleRow<PiiRule>[];
  rate: RateLimits<string>;
  builtinPii?: DetectorSwitches;
};

function mapRateLimits<T, U>(limits: RateLimits<T>, map: (value: T, bucket: string, field: string, max: number) => U): RateLimits<U> {
  const bucketOf = (bucket: RateBucket, title: string) => {
    const [requests, window, burst] = rateFields;
    return {
      max_requests: map(limits[bucket][requests[0]], title, requests[1], requests[2]),
      window_secs: map(limits[bucket][window[0]], title, window[1], window[2]),
      burst_allow: map(limits[bucket][burst[0]], title, burst[1], burst[2]),
    };
  };
  return { enabled: limits.enabled, read: bucketOf("read", "Read"), write: bucketOf("write", "Write"),
    dangerous: bucketOf("dangerous", "Dangerous"), admin: bucketOf("admin", "Admin") };
}

export function draftOf(config: SecuritySnapshot, nextKey: () => number): SecurityDraft {
  const rows = <T,>(values: T[] = []): RuleRow<T>[] => values.map(value => ({ ...value, key: nextKey() }));
  const pii = config.builtin_pii;
  return {
    network: config.network_access,
    protectOutbound: config.ssrf_enabled,
    allowPrivate: config.ssrf_allow_private_network,
    redirects: String(config.ssrf_max_redirects),
    allowed: config.ssrf_allowed_hosts.join("\n"),
    blocked: config.ssrf_blocked_hosts.join("\n"),
    shellEnabled: config.shell_security.enable_custom_patterns,
    blockedRules: rows(config.shell_security.custom_blocked),
    dangerousRules: rows(config.shell_security.custom_danger),
    virtualKeys: rows(config.secrets_protection.virtual_keys),
    leakPatterns: rows(config.secrets_protection.custom_leak_patterns),
    piiRules: rows(config.custom_pii_rules),
    rate: mapRateLimits(config.sandbox_rate_limit, String),
    builtinPii: pii && { ...pii },
  };
}

function wholeNumber(value: string, label: string, max: number, errors: Record<string, string>) {
  const number = Number(value);
  if (!/^\d+$/.test(value.trim()) || !Number.isSafeInteger(number) || number > max) {
    errors[label] = `${label} must be a whole number from 0 to ${max}.`;
  }
  return number;
}

export function configOf(draft: SecurityDraft, saved: SecurityDraft, original: SecuritySnapshot) {
  const errors: Record<string, string> = {};
  const lists = (value: string, previous: string, originalList: string[]) => value === previous
    ? originalList : value.split(/[\n,]/).map(entry => entry.trim()).filter(Boolean);
  const values = <T,>(rows: RuleRow<T>[]): T[] => rows.map(({ key: _, ...value }) => value as T);
  const riskRules = (rows: RuleRow<RiskRule>[]) => values(rows).map(({ pattern, reason }) =>
    reason === undefined ? { pattern } : { pattern, reason });
  const rate = mapRateLimits(draft.rate, (value, bucket, field, max) => wholeNumber(value, `${bucket} ${field}`, max, errors));
  for (const [bucket, title] of rateBuckets) {
    if (rate[bucket].max_requests + rate[bucket].burst_allow > uint32Max
      && !errors[`${title} max requests`] && !errors[`${title} burst allowance`]) {
      errors[`${title} burst allowance`] = `${title} max requests and burst allowance together must be at most ${uint32Max}.`;
    }
  }
  const config: SecurityConfig = {
    network_access: draft.network,
    ssrf_enabled: draft.protectOutbound,
    ssrf_allow_private_network: draft.allowPrivate,
    ssrf_max_redirects: wholeNumber(draft.redirects, "Maximum redirects", 255, errors),
    ssrf_allowed_hosts: lists(draft.allowed, saved.allowed, original.ssrf_allowed_hosts),
    ssrf_blocked_hosts: lists(draft.blocked, saved.blocked, original.ssrf_blocked_hosts),
    shell_security: { enable_custom_patterns: draft.shellEnabled, custom_blocked: riskRules(draft.blockedRules),
      custom_danger: riskRules(draft.dangerousRules) },
    custom_pii_rules: values(draft.piiRules),
    secrets_protection: { virtual_keys: values(draft.virtualKeys), custom_leak_patterns: values(draft.leakPatterns) },
    sandbox_rate_limit: rate,
  };
  const builtinPii: Partial<DetectorSwitches> = {};
  const current = draft.builtinPii;
  if (current && saved.builtinPii) {
    for (const field of ["enabled", ...detectors.map(([id]) => id)] as const) {
      if (current[field] !== saved.builtinPii[field]) builtinPii[field] = current[field];
    }
  }
  return { config, builtinPii, errors };
}

type Translate = (english: string, chinese: string) => string;

type EditorProps = {
  t: Translate;
  draft: SecurityDraft;
  disabled: boolean;
  errors: Record<string, string>;
  nextKey: () => number;
  change: (patch: Partial<SecurityDraft>) => void;
};

export function SecurityField(props: {
  label: string; title?: string; value: string; disabled: boolean; error?: string; multiline?: boolean;
  change: (value: string) => void;
}) {
  return <View class="min-w-0 flex-1 gap-1">
    <Text>{props.title ?? props.label}</Text>
    <SettingsInput accessibilityLabel={props.label} value={props.value} disabled={props.disabled}
      multiline={props.multiline} onChange={({ value }) => props.change(value)} />
    <If when={!!props.error}><Text class="text-destructive" accessibilityLiveRegion="polite">{props.error}</Text></If>
  </View>;
}

function RuleList<T extends object>(props: {
  t: Translate; title: string; addLabel: string; rows: RuleRow<T>[]; empty: T; disabled: boolean; nextKey: () => number;
  change: (rows: RuleRow<T>[]) => void;
  fields: (row: () => RuleRow<T>, label: () => string, change: (patch: Partial<T>) => void) => JSX.Element;
}) {
  const actionName = () => props.addLabel.charAt(0).toLowerCase() + props.addLabel.slice(1);
  return <SettingsGroup title={props.title}>
    <Each of={props.rows} key={row => row.key}>{(row, index) => {
      const label = () => `${props.addLabel} ${index() + 1}`;
      const update = (patch: Partial<T>) => props.change(props.rows.map(item =>
        item.key === row().key ? { ...item, ...patch } : item));
      return <View class="gap-2 border-b border-border pb-2">
        {props.fields(row, label, update)}
        <SettingsRow>
          <SettingsButton label={props.t(`Remove ${actionName()} ${index() + 1}`, `移除${props.addLabel} ${index() + 1}`)} tone="danger" disabled={props.disabled}
            onPress={() => props.change(props.rows.filter(item => item.key !== row().key))} />
        </SettingsRow>
      </View>;
    }}</Each>
    <SettingsRow>
      <SettingsButton label={props.t(`Add ${actionName()}`, `添加${props.addLabel}`)} disabled={props.disabled}
        onPress={() => props.change([...props.rows, { ...props.empty, key: props.nextKey() }])} />
    </SettingsRow>
  </SettingsGroup>;
}

function RiskRules(props: {
  t: Translate; rows: RuleRow<RiskRule>[]; title: string; name: string; disabled: boolean; nextKey: () => number;
  change: (rows: RuleRow<RiskRule>[]) => void;
}) {
  return <RuleList<RiskRule> t={props.t} title={props.title} addLabel={props.name} rows={props.rows} empty={{ pattern: "" }}
    nextKey={props.nextKey} disabled={props.disabled} change={props.change} fields={(row, label, update) => <SettingsRow>
      <SecurityField label={props.t(`${label()} pattern`, `${label()} 模式`)} title={props.t("Pattern", "模式")} value={row().pattern} disabled={props.disabled}
        change={pattern => update({ pattern })} />
      <SecurityField label={props.t(`${label()} reason`, `${label()} 原因（可选）`)} title={props.t("Reason (optional)", "原因（可选）")} value={row().reason ?? ""} disabled={props.disabled}
        change={reason => update({ reason: reason || undefined })} />
    </SettingsRow>} />;
}

const severities = (["Low", "Medium", "High", "Critical"] as const).map(title => ({ value: title.toLowerCase(), title }));
const actions = (["Block", "Warn", "Off"] as const).map(title => ({ value: title.toLowerCase(), title }));

const rateBucketNames: Record<RateBucket, string> = { read: "读取", write: "写入", dangerous: "危险", admin: "管理" };
const rateFieldNames: Record<RateField, string> = { max_requests: "请求上限", window_secs: "窗口秒数", burst_allow: "突发额度" };

export function GatewaySecurityEditors(props: EditorProps) {
  const { t } = props;
  const builtin = () => props.draft.builtinPii;
  const toggleDetector = (field: keyof DetectorSwitches) => {
    const current = builtin();
    if (current) props.change({ builtinPii: { ...current, [field]: !current[field] } });
  };
  return <>
    <SettingsGroup title={t("Shell rules", "Shell 规则")}>
      <SettingsRow><SettingsButton label={props.draft.shellEnabled ? t("Disable custom shell rules", "停用自定义 Shell 规则") : t("Enable custom shell rules", "启用自定义 Shell 规则")}
        disabled={props.disabled} onPress={() => props.change({ shellEnabled: !props.draft.shellEnabled })} /></SettingsRow>
      <RiskRules t={t} title={t("Blocked patterns", "阻止规则")} name={t("Blocked rule", "阻止规则")} rows={props.draft.blockedRules} disabled={props.disabled}
        nextKey={props.nextKey} change={blockedRules => props.change({ blockedRules })} />
      <RiskRules t={t} title={t("Dangerous patterns (require confirmation)", "危险规则（需要确认）")} name={t("Dangerous rule", "危险规则")} rows={props.draft.dangerousRules}
        disabled={props.disabled} nextKey={props.nextKey} change={dangerousRules => props.change({ dangerousRules })} />
    </SettingsGroup>
    <SettingsGroup title={t("Secrets protection", "密钥保护")}>
      <RuleList<VirtualKey> t={t} title={t("Virtual keys", "虚拟密钥")} addLabel={t("Virtual key", "虚拟密钥")} rows={props.draft.virtualKeys}
        empty={{ alias: "", secret_name: "" }} nextKey={props.nextKey} disabled={props.disabled}
        change={virtualKeys => props.change({ virtualKeys })} fields={(row, label, update) => <SettingsRow>
          <SecurityField label={t(`${label()} alias`, `${label()} 别名`)} title={t("Alias", "别名")} value={row().alias} disabled={props.disabled}
            change={alias => update({ alias })} />
          <SecurityField label={t(`${label()} secret name`, `${label()} 密钥名称`)} title={t("Secret name", "密钥名称")} value={row().secret_name} disabled={props.disabled}
            change={secret_name => update({ secret_name })} />
        </SettingsRow>} />
      <RuleList<LeakPattern> t={t} title={t("Leak patterns", "泄露规则")} addLabel={t("Leak pattern", "泄露规则")} rows={props.draft.leakPatterns}
        empty={{ name: "", pattern: "" }} nextKey={props.nextKey} disabled={props.disabled}
        change={leakPatterns => props.change({ leakPatterns })} fields={(row, label, update) => <SettingsRow>
          <SecurityField label={t(`${label()} name`, `${label()} 名称`)} title={t("Name", "名称")} value={row().name} disabled={props.disabled}
            change={name => update({ name })} />
          <SecurityField label={t(`${label()} pattern`, `${label()} 模式`)} title={t("Pattern", "模式")} value={row().pattern} disabled={props.disabled}
            change={pattern => update({ pattern })} />
        </SettingsRow>} />
    </SettingsGroup>
    <SettingsGroup title={t("Sandbox rate limits", "沙箱速率限制")}>
      <SettingsRow><SettingsButton label={props.draft.rate.enabled ? t("Disable sandbox rate limits", "停用沙箱速率限制") : t("Enable sandbox rate limits", "启用沙箱速率限制")}
        disabled={props.disabled} onPress={() => props.change({ rate: { ...props.draft.rate, enabled: !props.draft.rate.enabled } })} /></SettingsRow>
      <Each of={[...rateBuckets]}>{entry => {
        const [bucket, title] = entry();
        return <SettingsGroup title={t(title, rateBucketNames[bucket])}>
          <SettingsRow><Each of={[...rateFields]}>{field => {
            const [key, name] = field();
            const label = `${title} ${name}`;
            return <SecurityField label={t(label, `${rateBucketNames[bucket]} ${rateFieldNames[key]}`)}
              title={t(name, rateFieldNames[key])} value={props.draft.rate[bucket][key]}
              disabled={props.disabled} error={props.errors[label]} change={value => props.change({
                rate: { ...props.draft.rate, [bucket]: { ...props.draft.rate[bucket], [key]: value } },
              })} />;
          }}</Each></SettingsRow>
        </SettingsGroup>;
      }}</Each>
    </SettingsGroup>
    <RuleList<PiiRule> t={t} title={t("Custom PII rules", "自定义个人信息规则")} addLabel={t("Custom PII rule", "自定义个人信息规则")} rows={props.draft.piiRules}
      empty={{ name: "", pattern: "", placeholder: "[CUSTOM_PII]", severity: "low", action: "block" }}
      nextKey={props.nextKey} disabled={props.disabled} change={piiRules => props.change({ piiRules })}
      fields={(row, label, update) => <>
        <SettingsRow>
          <SecurityField label={t(`${label()} name`, `${label()} 名称`)} title={t("Name", "名称")} value={row().name} disabled={props.disabled}
            change={name => update({ name })} />
          <SecurityField label={t(`${label()} pattern`, `${label()} 模式`)} title={t("Pattern", "模式")} value={row().pattern} disabled={props.disabled}
            change={pattern => update({ pattern })} />
        </SettingsRow>
        <SettingsRow>
          <SecurityField label={t(`${label()} placeholder`, `${label()} 替换文本`)} title={t("Placeholder", "替换文本")} value={row().placeholder} disabled={props.disabled}
            change={placeholder => update({ placeholder })} />
          <View class="min-w-0 flex-1 gap-1"><Text>{t("Severity", "严重程度")}</Text>
            <SettingsSelect label={t(`${label()} severity`, `${label()} 严重程度`)} value={row().severity} items={severities} disabled={props.disabled}
              onChange={value => { if (value) update({ severity: value as PiiSeverity }); }} />
          </View>
          <View class="min-w-0 flex-1 gap-1"><Text>{t("Action", "处理方式")}</Text>
            <SettingsSelect label={t(`${label()} action`, `${label()} 处理方式`)} value={row().action} items={actions} disabled={props.disabled}
              onChange={value => { if (value) update({ action: value as PiiAction }); }} />
          </View>
        </SettingsRow>
      </>} />
    <If when={!!builtin()}>{() => <SettingsGroup title={t("Built-in PII detection", "内置个人信息检测")}>
      <SettingsRow><SettingsButton label={builtin()?.enabled ? t("Disable built-in PII detection", "停用内置个人信息检测") : t("Enable built-in PII detection", "启用内置个人信息检测")}
        disabled={props.disabled} onPress={() => toggleDetector("enabled")} /></SettingsRow>
      <Each of={[...detectors]}>{detector => {
        const [field, label] = detector();
        return <SettingsRow><SettingsButton label={`${builtin()?.[field] ? "Disable" : "Enable"} ${label} detection`}
          disabled={props.disabled} onPress={() => toggleDetector(field)} /></SettingsRow>;
      }}</Each>
    </SettingsGroup>}</If>
  </>;
}
