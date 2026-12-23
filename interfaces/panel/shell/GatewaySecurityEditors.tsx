import type { Translator } from "../i18n";
import { Text, View, type JSX } from "nsh";
import { PanelAction, PanelInput, PanelRow, PanelSection, PanelSelect } from "../ui";

export type NetworkAccess = "localhost" | "allnetworks";
// The initial replacement token is persisted with the rule.
const DEFAULT_PII_REPLACEMENT = "[CUSTOM_PII]";

type PiiAction = "off" | "warn" | "block";
type PiiSeverity = "low" | "medium" | "high" | "critical";
type RiskRule = { pattern: string; reason?: string };
type VirtualKey = { alias: string; secret_name: string };
type LeakPattern = { name: string; pattern: string };
type PiiRule = LeakPattern & { placeholder: string; severity: PiiSeverity; action: PiiAction };

const detectors = [
  ["email"], ["phone"], ["id_card"], ["bank_card"],
] as const;
type Detector = typeof detectors[number][0];
type DetectorSwitches = Record<Detector | "enabled", boolean>;

const rateBuckets = [["read"], ["write"], ["dangerous"], ["admin"]] as const;
type RateBucket = typeof rateBuckets[number][0];
const uint32Max = 0xffff_ffff;
const rateFields = [
  ["max_requests", uint32Max],
  ["window_secs", Number.MAX_SAFE_INTEGER],
  ["burst_allow", uint32Max],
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

function mapRateLimits<T, U>(limits: RateLimits<T>, map: (value: T, bucket: RateBucket, field: RateField, max: number) => U): RateLimits<U> {
  const bucketOf = (bucket: RateBucket) => {
    const [requests, window, burst] = rateFields;
    return {
      max_requests: map(limits[bucket][requests[0]], bucket, requests[0], requests[1]),
      window_secs: map(limits[bucket][window[0]], bucket, window[0], window[1]),
      burst_allow: map(limits[bucket][burst[0]], bucket, burst[0], burst[1]),
    };
  };
  return { enabled: limits.enabled, read: bucketOf("read"), write: bucketOf("write"),
    dangerous: bucketOf("dangerous"), admin: bucketOf("admin") };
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

function wholeNumber(value: string, id: string, label: (t: Translator) => string, max: number, errors: Record<string, (t: Translator) => string>) {
  const number = Number(value);
  if (!/^\d+$/.test(value.trim()) || !Number.isSafeInteger(number) || number > max) {
    errors[id] = t => t("security.panel.label_must_be_a_whole_number_from_0_to_max", { label: label(t), max: String(max) });
  }
  return number;
}

export function configOf(draft: SecurityDraft, saved: SecurityDraft, original: SecuritySnapshot) {
  const errors: Record<string, (t: Translator) => string> = {};
  const lists = (value: string, previous: string, originalList: string[]) => value === previous
    ? originalList : value.split(/[\n,]/).map(entry => entry.trim()).filter(Boolean);
  const values = <T,>(rows: RuleRow<T>[]): T[] => rows.map(({ key: _, ...value }) => value as T);
  const riskRules = (rows: RuleRow<RiskRule>[]) => values(rows).map(({ pattern, reason }) =>
    reason === undefined ? { pattern } : { pattern, reason });
  const rate = mapRateLimits(draft.rate, (value, bucket, field, max) => wholeNumber(value, `${bucket}.${field}`, t => rateLabel(t, bucket, field), max, errors));
  for (const [bucket] of rateBuckets) {
    if (rate[bucket].max_requests + rate[bucket].burst_allow > uint32Max
      && !errors[`${bucket}.max_requests`] && !errors[`${bucket}.burst_allow`]) {
      errors[`${bucket}.burst_allow`] = t => t("security.panel.bucket_max_requests_and_burst_allowance_together_must_be_at", { bucket: rateBucketNames[bucket](t), max: String(uint32Max) });
    }
  }
  const config: SecurityConfig = {
    network_access: draft.network,
    ssrf_enabled: draft.protectOutbound,
    ssrf_allow_private_network: draft.allowPrivate,
    ssrf_max_redirects: wholeNumber(draft.redirects, "redirects", t => t("security.panel.maximum_redirects"), 255, errors),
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


type EditorProps = {
  t: Translator;
  draft: SecurityDraft;
  disabled: boolean;
  errors: Record<string, (t: Translator) => string>;
  nextKey: () => number;
  change: (patch: Partial<SecurityDraft>) => void;
};

export function SecurityField(props: {
  label: string; title?: string; value: string; disabled: boolean; error?: string; multiline?: boolean;
  change: (value: string) => void;
}) {
  return <View class="min-w-0 flex-1 gap-1">
    <Text class="text-sm font-medium text-foreground">{props.title ?? props.label}</Text>
    <PanelInput accessibilityLabel={props.label} value={props.value} disabled={props.disabled}
      multiline={props.multiline} onChange={({ value }) => props.change(value)} />
    <If when={!!props.error}><Text class="text-xs text-destructive" accessibilityLiveRegion="polite">{props.error}</Text></If>
  </View>;
}

function RuleList<T extends object>(props: {
  t: Translator; title: string; addLabel: string; rows: RuleRow<T>[]; empty: T; disabled: boolean; nextKey: () => number;
  change: (rows: RuleRow<T>[]) => void;
  fields: (row: () => RuleRow<T>, label: () => string, change: (patch: Partial<T>) => void) => JSX.Element;
}) {
  const actionName = () => props.addLabel.charAt(0).toLowerCase() + props.addLabel.slice(1);
  return <PanelSection title={props.title}>
    <Each of={props.rows} key={row => row.key}>{(row, index) => {
      const label = () => `${props.addLabel} ${index() + 1}`;
      const update = (patch: Partial<T>) => props.change(props.rows.map(item =>
        item.key === row().key ? { ...item, ...patch } : item));
      return <View class="gap-2 border-b border-border pb-2">
        {props.fields(row, label, update)}
        <PanelRow>
          <PanelAction label={props.t("security.panel.remove_action_name_index", { action_name: String(actionName()), index: String(index() + 1) })} tone="danger" disabled={props.disabled}
            onPress={() => props.change(props.rows.filter(item => item.key !== row().key))} />
        </PanelRow>
      </View>;
    }}</Each>
    <PanelRow>
      <PanelAction label={props.t("security.panel.add_action_name", { action_name: String(actionName()) })} disabled={props.disabled}
        onPress={() => props.change([...props.rows, { ...props.empty, key: props.nextKey() }])} />
    </PanelRow>
  </PanelSection>;
}

function RiskRules(props: {
  t: Translator; rows: RuleRow<RiskRule>[]; title: string; name: string; disabled: boolean; nextKey: () => number;
  change: (rows: RuleRow<RiskRule>[]) => void;
}) {
  return <RuleList<RiskRule> t={props.t} title={props.title} addLabel={props.name} rows={props.rows} empty={{ pattern: "" }}
    nextKey={props.nextKey} disabled={props.disabled} change={props.change} fields={(row, label, update) => <PanelRow>
      <SecurityField label={props.t("security.panel.label_pattern", { label: String(label()) })} title={props.t("security.panel.pattern")} value={row().pattern} disabled={props.disabled}
        change={pattern => update({ pattern })} />
      <SecurityField label={props.t("security.panel.label_reason", { label: String(label()) })} title={props.t("security.panel.reason_optional")} value={row().reason ?? ""} disabled={props.disabled}
        change={reason => update({ reason: reason || undefined })} />
    </PanelRow>} />;
}

const severities = (t: Translator) => [
  { value: "low", title: t("security.panel.low") },
  { value: "medium", title: t("security.panel.medium") },
  { value: "high", title: t("security.panel.high") },
  { value: "critical", title: t("security.panel.critical") },
];
const actions = (t: Translator) => [
  { value: "block", title: t("security.panel.block") },
  { value: "warn", title: t("security.panel.warn") },
  { value: "off", title: t("security.panel.off") },
];


export function GatewaySecurityEditors(props: EditorProps) {
  const { t } = props;
  const builtin = () => props.draft.builtinPii;
  const toggleDetector = (field: keyof DetectorSwitches) => {
    const current = builtin();
    if (current) props.change({ builtinPii: { ...current, [field]: !current[field] } });
  };
  return <>
    <PanelSection title={t("security.panel.shell_rules")}>
      <PanelRow><PanelAction label={props.draft.shellEnabled ? t("security.panel.disable_custom_shell_rules") : t("security.panel.enable_custom_shell_rules")}
        disabled={props.disabled} onPress={() => props.change({ shellEnabled: !props.draft.shellEnabled })} /></PanelRow>
      <RiskRules t={t} title={t("security.panel.blocked_patterns")} name={t("security.panel.blocked_rule")} rows={props.draft.blockedRules} disabled={props.disabled}
        nextKey={props.nextKey} change={blockedRules => props.change({ blockedRules })} />
      <RiskRules t={t} title={t("security.panel.dangerous_patterns_require_confirmation")} name={t("security.panel.dangerous_rule")} rows={props.draft.dangerousRules}
        disabled={props.disabled} nextKey={props.nextKey} change={dangerousRules => props.change({ dangerousRules })} />
    </PanelSection>
    <PanelSection title={t("security.panel.secrets_protection")}>
      <RuleList<VirtualKey> t={t} title={t("security.panel.virtual_keys")} addLabel={t("security.panel.virtual_key")} rows={props.draft.virtualKeys}
        empty={{ alias: "", secret_name: "" }} nextKey={props.nextKey} disabled={props.disabled}
        change={virtualKeys => props.change({ virtualKeys })} fields={(row, label, update) => <PanelRow>
          <SecurityField label={t("security.panel.label_alias", { label: String(label()) })} title={t("security.panel.alias")} value={row().alias} disabled={props.disabled}
            change={alias => update({ alias })} />
          <SecurityField label={t("security.panel.label_secret_name", { label: String(label()) })} title={t("security.panel.secret_name")} value={row().secret_name} disabled={props.disabled}
            change={secret_name => update({ secret_name })} />
        </PanelRow>} />
      <RuleList<LeakPattern> t={t} title={t("security.panel.leak_patterns")} addLabel={t("security.panel.leak_pattern")} rows={props.draft.leakPatterns}
        empty={{ name: "", pattern: "" }} nextKey={props.nextKey} disabled={props.disabled}
        change={leakPatterns => props.change({ leakPatterns })} fields={(row, label, update) => <PanelRow>
          <SecurityField label={t("security.panel.label_name", { label: String(label()) })} title={t("security.panel.name")} value={row().name} disabled={props.disabled}
            change={name => update({ name })} />
          <SecurityField label={t("security.panel.label_pattern", { label: String(label()) })} title={t("security.panel.pattern")} value={row().pattern} disabled={props.disabled}
            change={pattern => update({ pattern })} />
        </PanelRow>} />
    </PanelSection>
    <PanelSection title={t("security.panel.sandbox_rate_limits")}>
      <PanelRow><PanelAction label={props.draft.rate.enabled ? t("security.panel.disable_sandbox_rate_limits") : t("security.panel.enable_sandbox_rate_limits")}
        disabled={props.disabled} onPress={() => props.change({ rate: { ...props.draft.rate, enabled: !props.draft.rate.enabled } })} /></PanelRow>
      <Each of={[...rateBuckets]}>{entry => {
        const [bucket] = entry();
        return <PanelSection title={rateBucketNames[bucket](t)}>
          <PanelRow><Each of={[...rateFields]}>{field => {
            const [key] = field();
            const id = `${bucket}.${key}`;
            return <SecurityField label={rateLabel(t, bucket, key)}
              title={rateFieldNames[key](t)} value={props.draft.rate[bucket][key]}
              disabled={props.disabled} error={props.errors[id]?.(t)} change={value => props.change({
                rate: { ...props.draft.rate, [bucket]: { ...props.draft.rate[bucket], [key]: value } },
              })} />;
          }}</Each></PanelRow>
        </PanelSection>;
      }}</Each>
    </PanelSection>
    <RuleList<PiiRule> t={t} title={t("security.panel.custom_pii_rules")} addLabel={t("security.panel.custom_pii_rule")} rows={props.draft.piiRules}
      empty={{ name: "", pattern: "", placeholder: DEFAULT_PII_REPLACEMENT, severity: "low", action: "block" }}
      nextKey={props.nextKey} disabled={props.disabled} change={piiRules => props.change({ piiRules })}
      fields={(row, label, update) => <>
        <PanelRow>
          <SecurityField label={t("security.panel.label_name", { label: String(label()) })} title={t("security.panel.name")} value={row().name} disabled={props.disabled}
            change={name => update({ name })} />
          <SecurityField label={t("security.panel.label_pattern", { label: String(label()) })} title={t("security.panel.pattern")} value={row().pattern} disabled={props.disabled}
            change={pattern => update({ pattern })} />
        </PanelRow>
        <PanelRow>
          <SecurityField label={t("security.panel.label_placeholder", { label: String(label()) })} title={t("security.panel.placeholder")} value={row().placeholder} disabled={props.disabled}
            change={placeholder => update({ placeholder })} />
          <View class="min-w-0 flex-1 gap-1"><Text class="text-sm font-medium text-foreground">{t("security.panel.severity")}</Text>
            <PanelSelect label={t("security.panel.label_severity", { label: String(label()) })} value={row().severity} items={severities(t)} disabled={props.disabled}
              onChange={value => { if (value) update({ severity: value as PiiSeverity }); }} />
          </View>
          <View class="min-w-0 flex-1 gap-1"><Text class="text-sm font-medium text-foreground">{t("security.panel.action")}</Text>
            <PanelSelect label={t("security.panel.label_action", { label: String(label()) })} value={row().action} items={actions(t)} disabled={props.disabled}
              onChange={value => { if (value) update({ action: value as PiiAction }); }} />
          </View>
        </PanelRow>
      </>} />
    <If when={!!builtin()}>{() => <PanelSection title={t("security.panel.built_in_pii_detection")}>
      <PanelRow><PanelAction label={builtin()?.enabled ? t("security.panel.disable_built_in_pii_detection") : t("security.panel.enable_built_in_pii_detection")}
        disabled={props.disabled} onPress={() => toggleDetector("enabled")} /></PanelRow>
      <Each of={[...detectors]}>{detector => {
        const [field] = detector();
        return <PanelRow><PanelAction label={builtin()?.[field] ? t("security.panel.disable_name_detection", { name: detectorNames[field](t) }) : t("security.panel.enable_name_detection", { name: detectorNames[field](t) })}
          disabled={props.disabled} onPress={() => toggleDetector(field)} /></PanelRow>;
      }}</Each>
    </PanelSection>}</If>
  </>;
}

const rateBucketNames = {
  read: (t: Translator) => t("security.panel.read"),
  write: (t: Translator) => t("security.panel.write"),
  dangerous: (t: Translator) => t("security.panel.dangerous"),
  admin: (t: Translator) => t("security.panel.admin"),
};

const rateFieldNames = {
  max_requests: (t: Translator) => t("security.panel.max_requests"),
  window_secs: (t: Translator) => t("security.panel.window_seconds"),
  burst_allow: (t: Translator) => t("security.panel.burst_allowance"),
};

const detectorNames = {
  email: (t: Translator) => t("security.panel.email"),
  phone: (t: Translator) => t("security.panel.phone"),
  id_card: (t: Translator) => t("security.panel.identity_number"),
  bank_card: (t: Translator) => t("security.panel.bank_card"),
};

function rateLabel(t: Translator, bucket: RateBucket, field: RateField) {
  return t("security.panel.rate_label", { bucket: rateBucketNames[bucket](t), field: rateFieldNames[field](t) });
}
