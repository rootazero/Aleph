import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { GatewayCredentials } from "./GatewayCredentials";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const advanced = [
  ["shell_security", "Shell rules", false],
  ["custom_pii_rules", "Custom PII rules", true],
  ["secrets_protection", "Secret aliases and leak rules", false],
  ["sandbox_rate_limit", "Sandbox rate limits", false],
] as const;

type AdvancedKey = typeof advanced[number][0];
type NetworkAccess = "localhost" | "allnetworks";
type SecurityConfig = Record<AdvancedKey, unknown> & {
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
  advanced: Record<AdvancedKey, string>;
};

function draftOf(config: SecurityConfig): Draft {
  return {
    network: config.network_access,
    protectOutbound: config.ssrf_enabled,
    allowPrivate: config.ssrf_allow_private_network,
    redirects: `${config.ssrf_max_redirects}`,
    allowed: config.ssrf_allowed_hosts.join("\n"),
    blocked: config.ssrf_blocked_hosts.join("\n"),
    advanced: {
      shell_security: JSON.stringify(config.shell_security, null, 2),
      custom_pii_rules: JSON.stringify(config.custom_pii_rules, null, 2),
      secrets_protection: JSON.stringify(config.secrets_protection, null, 2),
      sandbox_rate_limit: JSON.stringify(config.sandbox_rate_limit, null, 2),
    },
  };
}

function configOf(draft: Draft): SecurityConfig {
  const redirects = Number(draft.redirects);
  if (!draft.redirects.trim() || !Number.isInteger(redirects) || redirects < 0 || redirects > 255) {
    throw new Error("Maximum redirects must be a whole number from 0 to 255.");
  }
  const lists = (value: string) => value.split(/[\n,]/).map(entry => entry.trim()).filter(Boolean);
  const config = {
    network_access: draft.network,
    ssrf_enabled: draft.protectOutbound,
    ssrf_allow_private_network: draft.allowPrivate,
    ssrf_max_redirects: redirects,
    ssrf_allowed_hosts: lists(draft.allowed),
    ssrf_blocked_hosts: lists(draft.blocked),
  } as SecurityConfig;
  for (const [key, label, array] of advanced) {
    let value: unknown;
    try {
      value = JSON.parse(draft.advanced[key]);
    } catch {
      throw new Error(`${label} contains invalid JSON.`);
    }
    if (value === null || typeof value !== "object" || Array.isArray(value) !== array) {
      throw new Error(`${label} requires a JSON ${array ? "array" : "object"}.`);
    }
    config[key] = value;
  }
  return config;
}

export function GatewaySecurity(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const sdk = props.sdk;
  const chinese = () => props.chinese?.() ?? false;
  const draft = signal<Draft | null>(null);
  const loaded = signal<SecurityConfig | null>(null);
  const pending = signal(false);
  const needsRefresh = signal(false);
  const confirm = signal(false);
  const status = signal("");
  let mounted = true;
  let securityWrite: { payload: string; key: string } | null = null;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const blocked = () => pending() || needsRefresh();
  const current = () => draft()!;
  const t = (english: string, chineseText: string) => chinese() ? chineseText : english;
  const dirty = () => !!draft() && !!loaded()
    && JSON.stringify(draft()) !== JSON.stringify(draftOf(loaded()!));
  const change = (patch: Partial<Draft>) => {
    if (draft() && !blocked()) {
      confirm.set(false);
      draft.set({ ...current(), ...patch });
    }
  };
  const reset = () => {
    const saved = loaded();
    if (!saved || blocked()) return;
    confirm.set(false);
    draft.set(draftOf(saved));
    status.set(t("Draft reset to the last Gateway snapshot.", "已重置为最近一次 Gateway 快照。"));
  };
  const accessChanged = () => loaded()?.network_access !== draft()?.network
    || loaded()?.ssrf_enabled !== draft()?.protectOutbound
    || loaded()?.ssrf_allow_private_network !== draft()?.allowPrivate;

  async function perform(save = false) {
    if (!active() || pending() || (save && (!draft() || needsRefresh() || !dirty()))) return;
    status.set("");
    confirm.set(false);
    pending.set(true);
    let writeStarted = false;
    let saved = false;
    try {
      let restart = false;
      if (save) {
        const config = configOf(current());
        const payload = JSON.stringify(config);
        if (securityWrite?.payload !== payload) {
          securityWrite = { payload, key: newIdempotencyKey() };
        }
        writeStarted = true;
        const reply = await sdk.invoke("security_config.update", {
          ...config, idempotency_key: securityWrite.key,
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
      securityWrite = null;
      if (save) status.set(restart
        ? t("Security settings saved. Restart the Gateway to apply all changes.", "安全设置已保存。重启 Gateway 后全部更改生效。")
        : t("Security settings saved.", "安全设置已保存。"));
    } catch (failure) {
      if (!active()) return;
      if (saved || (writeStarted && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE)) {
        needsRefresh.set(true);
        status.set(t(
          "Refresh security settings to check the result before saving again.",
          "请刷新安全设置并核对结果，然后才能再次保存。",
        ));
      } else {
        status.set((failure as Error).message);
      }
    } finally {
      if (active()) pending.set(false);
    }
  }

  void perform();
  return <View class="gap-4">
    <Text role="header">{t("Security", "安全")}</Text>
    <Button disabled={pending()} onPress={() => void perform()}><Text>{t("Refresh security settings", "刷新安全设置")}</Text></Button>
    <If when={!!status()}>{() => <Text accessibilityLiveRegion="polite">{status()}</Text>}</If>
    <If when={draft() !== null}>{() => <View class="gap-4">
      <Text role="header">{t("Gateway access", "Gateway 访问")}</Text>
      <Text>{t("Gateway binds to", "Gateway 绑定到")} {current().network === "localhost"
        ? t("loopback only", "仅回环地址") : t("all networks", "所有网络")}.</Text>
      <Button disabled={blocked()} onPress={() => change({ network: current().network === "localhost" ? "allnetworks" : "localhost" })}>
        <Text>{current().network === "localhost" ? "Use all networks" : "Use loopback only"}</Text>
      </Button>
      <Text role="header">{t("Outbound request protection", "出站请求保护")}</Text>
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
      <Each of={[...advanced]}>{entry => <View class="gap-2">
        <Text>{entry()[1]}</Text>
        <Input accessibilityLabel={entry()[1]} value={current().advanced[entry()[0]]} disabled={blocked()} multiline
          onChange={({ value }) => change({ advanced: { ...current().advanced, [entry()[0]]: value } })} />
      </View>}</Each>
      <Text>{t("Built-in search PII settings are under Search settings.", "内置搜索 PII 设置位于搜索设置中。")}</Text>
      <Button disabled={blocked() || !dirty()} onPress={reset}>
        <Text>{t("Reset security draft", "重置安全设置草稿")}</Text>
      </Button>
      <Button disabled={blocked() || confirm() || !dirty()} onPress={() => {
        if (accessChanged()) confirm.set(true);
        else void perform(true);
      }}><Text>{t("Save security settings", "保存安全设置")}</Text></Button>
      <If when={confirm()}>{() => <View class="gap-2">
        <Text>Apply the changes to Gateway access or outbound protection?</Text>
        <Button onPress={() => confirm.set(false)}><Text>Cancel access changes</Text></Button>
        <Button disabled={blocked()} onPress={() => void perform(true)}><Text>Confirm access changes</Text></Button>
      </View>}</If>
      <GatewayCredentials sdk={sdk} />
    </View>}</If>
  </View>;
}
