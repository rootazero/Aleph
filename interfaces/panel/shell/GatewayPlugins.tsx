import { computed, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { Dialog, Input } from "nsh/base";
import type { PanelSdk } from "./sdk";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import type { CapabilitySetting } from "./capabilitySettings";
import { createGatewayPluginSettings, offerKey, type PluginOperation } from "./gatewayPluginSettings";
import {
  PanelAction, PanelDialog, PanelEmpty, PanelFloat, PanelHeading, PanelInput, panelInputClass, PanelRow, PanelSection, PanelStatus, PanelSwitch,
  type PanelActionTone,
} from "../ui";

type Copy = [english: string, chinese: string];
type Confirmation = { title: Copy; operation: PluginOperation; receipt: Copy };
const MUTED = "text-sm text-muted-foreground";
// The install dialog is a form (sources, search, results), not a confirm, so
// it frames a floating surface itself instead of using `PanelDialog`.
const DIALOG_FRAME = "h-full w-full items-center justify-center p-4";
const DESTRUCTIVE: ReadonlySet<PluginOperation["kind"]> = new Set(["uninstall", "removeMarket"]);
const INSTALLED: Copy = ["Plugin installed.", "插件已安装。"];
const UNKNOWN: Copy = ["The outcome is unknown. Refresh plugins before repeating the change.", "操作结果未知。请先刷新插件再重试。"];
const RUNTIME_STATUS: Record<string, Copy> = {
  cold: ["Inactive", "未激活"], starting: ["Starting", "正在启动"],
  blocked: ["Blocked", "已阻止"], pending: ["Waiting for dependencies", "等待依赖"], error: ["Error", "错误"],
};
const MARKET_TYPE: Record<string, Copy> = { local: ["Local", "本地"], bundled: ["Built in", "内置"] };

export function GatewayPlugins(props: { sdk: PanelSdk; capabilitySettings: CapabilitySettingsModel; chinese: () => boolean }) {
  const t = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const settings = createGatewayPluginSettings(props.sdk, async () =>
    await props.capabilitySettings.refresh() || props.capabilitySettings.unsupported());
  const capabilityById = computed(() => new Map(props.capabilitySettings.items().map((item) => [item.id, item])));
  const plugins = () => settings.plugins.data() ?? [];
  const installedSelectors = computed(() => new Set(plugins().map((plugin) => plugin.selector)));
  const markets = computed(() => {
    const rows = settings.markets.data() ?? [];
    const names = new Set(rows.map((row) => row.name));
    return [...rows, ...settings.savedMarkets().filter((saved) => !names.has(saved.name))];
  });
  const query = signal("");
  const source = signal("");
  const installSource = signal("");
  const installOpen = signal(false);
  let installTrigger: ViewRef | undefined;
  const message = signal<Copy | null>(null);
  const failure = signal<Copy | null>(null);
  const confirmation = signal<Confirmation | null>(null);
  const pending = settings.writing;
  const blocked = () => pending() || settings.recovery().length > 0;
  const installTitle = () => t("Install Plugin", "安装插件");
  const cancelLabel = () => t("Cancel", "取消");
  const marketType = (type: string) => MARKET_TYPE[type] ? t(...MARKET_TYPE[type]) : type;

  function openInstall() {
    message.set(null);
    failure.set(null);
    installOpen.set(true);
    if (!settings.catalog.data() || settings.catalog.error()) void settings.search(query());
  }

  function closeInstall() {
    if (!installOpen()) return;
    confirmation.set(null);
    installSource.set("");
    installOpen.set(false);
    requestAnimationFrame(() => {
      if (!installOpen() && settings.active()) installTrigger?.focus();
    });
  }

  function handleInstallKey({ key }: { key: string }) {
    if (key === "Escape" && !pending()) closeInstall();
  }

  async function write(operation: PluginOperation, label: Copy) {
    if (blocked() || !settings.active()) return;
    confirmation.set(null);
    failure.set(null);
    message.set(null);
    const result = await settings.write(operation);
    if (!settings.active() || result.kind === "ignored") return;
    if (result.kind === "unknown") {
      failure.set(UNKNOWN);
    } else if (result.kind === "rejected") {
      failure.set([result.error, result.error]);
    } else {
      if (result.refreshIssue === "selector") {
        failure.set(["Core confirmed the install request. The installed instance is not yet visible. Refresh to check its state.", "Core 已确认安装请求，清单尚未显示该实例。请刷新以核对状态。"]);
        return;
      }
      if (operation.kind === "install" || operation.kind === "installOffer") closeInstall();
      if (operation.kind === "addMarket") source.set("");
      message.set(result.receipt.updated === false ? ["Already on the latest version.", "已是最新版本。"] : label);
      if (result.receipt.runtimeError) {
        const reason = result.receipt.runtimeError;
        failure.set([`Runtime: ${reason}`, `运行状态：${reason}`]);
      }
      if (result.syncError) {
        failure.set([`Marketplace added. Initial sync failed: ${result.syncError}`, `市场已添加，首次同步失败：${result.syncError}`]);
      } else if (result.refreshIssue) {
        failure.set(["Core confirmed the change, but the latest state could not be read.", "Core 已确认操作，暂时无法读取最新状态。"]);
      }
    }
  }

  function confirm(operation: PluginOperation, title: Copy, receipt: Copy) {
    if (!blocked()) confirmation.set({ title, operation, receipt });
  }

  function confirmSource(source: string) {
    const target = source.trim();
    if (target) confirm({ kind: "install", source: target }, [`Install ${target}?`, `安装 ${target}？`], INSTALLED);
  }

  async function activate(item: CapabilitySetting, enabled: boolean) {
    const capability = props.capabilitySettings;
    await settings.withWrite(async () => {
      failure.set(null);
      message.set(null);
      const result = await capability.set(item, enabled);
      if (result.kind !== "ignored") await settings.reconcileActivation(result.kind === "unknown");
      if (result.kind === "unknown" && settings.active()) failure.set(UNKNOWN);
    });
  }

  const feedback = () => <>
    <If when={failure()}>{value => <PanelStatus error message={t(...value())} />}</If>
    <If when={message()}>{value => <PanelStatus message={t(...value())} />}</If>
  </>;
  const confirmLabel = () => t("Confirm plugin change", "确认插件变更");
  const confirmTone = (current: Confirmation): PanelActionTone => DESTRUCTIVE.has(current.operation.kind) ? "danger" : "primary";
  const confirmButtons = (current: () => Confirmation) => <PanelRow>
    <PanelAction tone="quiet" label={cancelLabel()} onPress={() => confirmation.set(null)} />
    <PanelAction tone={confirmTone(current())} label={confirmLabel()} disabled={blocked()}
      onPress={() => void write(current().operation, current().receipt)} />
  </PanelRow>;

  void settings.refresh(false);

  return <View class="min-w-0 gap-5">
    <View class="gap-2">
      <Text class={MUTED}>{t("Manage installed plugins and discover more in marketplaces.", "管理已安装插件，或从市场查找更多插件。")}</Text>
      <PanelRow>
        <PanelAction label={t("Refresh plugins", "刷新插件")} disabled={pending()} onPress={() => void settings.refresh()} />
        <PanelAction ref={ref => { installTrigger = ref; }} label={installTitle()} disabled={pending()} onPress={openInstall} />
      </PanelRow>
      <If when={!installOpen()}>{feedback()}</If>
    </View>

    <View class="gap-2">
      <PanelHeading level={2}>{settings.plugins.data()
        ? t(`Installed plugins (${plugins().length})`, `已安装插件（${plugins().length}）`)
        : t("Installed plugins", "已安装插件")}</PanelHeading>
      <If when={settings.plugins.reading()}><PanelStatus message={t("Loading installed plugins…", "正在加载已安装插件…")} /></If>
      <If when={settings.plugins.error()}>{error => <PanelStatus error message={error()} />}</If>
      <If when={settings.plugins.data()?.length === 0 && !settings.plugins.error() && !settings.plugins.reading()}>
        <PanelEmpty text={t("No plugins installed.", "尚未安装插件。")} />
      </If>
      <If when={props.capabilitySettings.loading()}><PanelStatus message={t("Loading capability settings…", "正在加载能力设置…")} /></If>
      <If when={props.capabilitySettings.loadError() && !props.capabilitySettings.unsupported()}>
        <PanelStatus error message={props.capabilitySettings.loadError() ?? ""} />
        <PanelAction class="self-start" label={t("Retry capability settings", "重试加载能力设置")} disabled={pending()} onPress={() => void settings.refresh()} />
      </If>
      <Each of={plugins()} key={plugin => plugin.selector ?? `${plugin.origin}/${plugin.name}`}>
        {plugin => {
          const target = () => ({ name: plugin().name, selector: plugin().selector });
          const item = () => props.capabilitySettings.unsupported() ? undefined : capabilityById().get(`plugin:${plugin().selector}`);
          const scope = () => plugin().scope_kind === "project" ? t("Project", "项目") : plugin().scope_kind === "global" ? t("Global", "全局") : plugin().scope_kind;
          const runtime = () => RUNTIME_STATUS[plugin().status];
          const metadata = () => [
            scope(), plugin().origin === "claude_cache" ? "Claude Code" : undefined,
            plugin().usage?.calls != null ? t(`${plugin().usage?.calls} calls`, `调用 ${plugin().usage?.calls} 次`) : undefined,
            plugin().usage?.last_used_at ? t(`Last used ${plugin().usage?.last_used_at}`, `上次使用 ${plugin().usage?.last_used_at}`) : undefined,
          ].filter(Boolean).join(" · ");
          return <PanelSection title={[plugin().name, plugin().version].filter(Boolean).join(" ")}>
            <If when={plugin().description}>{description => <Text class={MUTED}>{description()}</Text>}</If>
            <If when={metadata()}>{detail => <Text class={MUTED}>{detail()}</Text>}</If>
            <If when={plugin().status_detail || (runtime() && t(...runtime()))}>
              {detail => <Text class={MUTED}>{t("Runtime", "运行状态")} · {detail()}</Text>}
            </If>
            <Each of={plugin().import_diagnostics ?? []}>{diagnostic => <Text class={MUTED}>{diagnostic().message}</Text>}</Each>
            <If when={item()}>{current => <View class="gap-1">
              <PanelSwitch class="self-start" caption={t("Enabled", "已启用")}
                label={t(current().label, `启用插件 ${plugin().name}${scope() ? `（${scope()}）` : ""}`)} checked={current().configured_enabled}
                disabled={blocked() || !current().editable || !!props.capabilitySettings.loadError()}
                change={(checked) => activate(current(), checked)} />
              <If when={current().blocked_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
              <If when={props.capabilitySettings.notice()?.id === current().id}>
                <Text accessibilityLiveRegion="polite" class={MUTED}>{props.capabilitySettings.notice()?.text(props.chinese())}</Text>
              </If>
            </View>}</If>
            <If when={plugin().origin !== "claude_cache"}>
              <PanelRow>
                <PanelAction label={t("Update", "更新")} disabled={blocked()} accessibilityLabel={t(`Update plugin ${plugin().name}`, `更新插件 ${plugin().name}`)}
                  onPress={() => confirm({ kind: "update", target: { ...target(), marketplace: settings.marketplaceFor(plugin().selector) } },
                    [`Update ${plugin().name}?`, `更新 ${plugin().name}？`], ["Plugin updated.", "插件已更新。"])} />
                <If when={props.capabilitySettings.unsupported()}>
                  <PanelAction label={plugin().enabled ? t("Disable", "禁用") : t("Enable", "启用")} disabled={blocked()}
                    onPress={() => void write({ kind: "legacyActivation", target: target(), enabled: !plugin().enabled }, ["Plugin state saved.", "插件状态已保存。"])} />
                </If>
                <PanelAction tone="danger" label={t("Remove", "移除")} disabled={blocked()} accessibilityLabel={t(`Remove plugin ${plugin().name}`, `移除插件 ${plugin().name}`)}
                  onPress={() => confirm({ kind: "uninstall", target: target() }, [`Remove ${plugin().name}?`, `移除 ${plugin().name}？`], ["Plugin removed.", "插件已移除。"])} />
              </PanelRow>
            </If>
          </PanelSection>;
        }}
      </Each>
    </View>

    <View class="gap-2">
      <PanelHeading level={2}>{t("Marketplaces", "插件市场")}</PanelHeading>
      <If when={settings.markets.reading()}><PanelStatus message={t("Loading marketplaces…", "正在加载插件市场…")} /></If>
      <If when={settings.markets.error()}>{error => <PanelStatus error message={error()} />}</If>
      <If when={settings.markets.data()?.length === 0 && !settings.markets.error() && !settings.markets.reading()}>
        <PanelEmpty text={t("No marketplaces registered.", "尚未添加插件市场。")} />
      </If>
      <Each of={markets()} key={row => row.name}>{row => <PanelSection title={row().name}>
        <Text class={MUTED}>{[marketType(row().type ?? ""), row().source].filter(Boolean).join(" · ")}</Text>
        <If when={row().unremovable_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
        <PanelRow>
          <PanelAction label={t("Sync", "同步")} disabled={blocked()} accessibilityLabel={t(`Sync marketplace ${row().name}`, `同步市场 ${row().name}`)}
            onPress={() => void write({ kind: "syncMarket", name: row().name }, ["Marketplace synced.", "市场已同步。"])} />
          <If when={row().removable === true}>
            <PanelAction tone="danger" label={t("Remove marketplace", "移除市场")} disabled={blocked()} accessibilityLabel={t(`Remove marketplace ${row().name}`, `移除市场 ${row().name}`)}
              onPress={() => confirm({ kind: "removeMarket", name: row().name }, [`Remove marketplace ${row().name}?`, `移除市场 ${row().name}？`], ["Marketplace removed.", "市场已移除。"])} />
          </If>
        </PanelRow>
      </PanelSection>}</Each>
      <PanelInput accessibilityLabel={t("Marketplace source", "市场来源")} placeholder={t("Repository or local directory", "仓库或本地目录")}
        autoCorrect={false} value={source()} onChange={({ value }) => source.set(value)} />
      <PanelAction class="self-start" label={t("Add marketplace", "添加市场")} disabled={blocked() || !source().trim()}
        onPress={() => void write({ kind: "addMarket", source: source().trim() }, ["Marketplace added.", "市场已添加。"])} />
    </View>

    <If when={installOpen()}>
      <Dialog testID="plugin-install-dialog" role="dialog" animation="none" class={DIALOG_FRAME} backdropClass="bg-black/40" accessibilityLabel={installTitle()}
        closeOnEscape={!pending()} closeOnBackdropPress={false}
        onCancel={() => { if (!pending()) closeInstall(); }}
        onOpenChange={({ open }) => { if (!open && !pending()) closeInstall(); }}>
        <PanelFloat class="max-h-full w-full max-w-2xl gap-3 p-4">
          <Text role="header" class="text-lg font-semibold text-foreground">{installTitle()}</Text>
          {feedback()}
          <If when={settings.recovery().length > 0}>
            <PanelAction class="self-start" label={t("Refresh plugins", "刷新插件")} disabled={pending()} onPress={() => void settings.refresh()} />
          </If>
          <Scroll class="min-h-0" scrollbar>
            <View class="gap-3">
              <Input class={panelInputClass()} accessibilityLabel={t("Plugin install source", "插件安装来源")} value={installSource()}
                placeholder={t("Git URL or marketplace name", "Git URL 或市场中的插件名称")} autoFocus autoCorrect={false}
                onKeyPress={handleInstallKey} onChange={({ value }) => installSource.set(value)}
                onSubmit={({ text }) => confirmSource(text)} />
              <PanelAction class="self-start" label={t("Install from source", "从来源安装")} disabled={blocked() || !installSource().trim()} onPress={() => confirmSource(installSource())} />
              <PanelHeading level={2}>{t("Browse marketplaces", "浏览插件市场")}</PanelHeading>
              <Input class={panelInputClass()} accessibilityLabel={t("Search marketplace plugins", "搜索市场插件")} value={query()}
                placeholder={t("Plugin name or description", "插件名称或说明")} onKeyPress={handleInstallKey} onChange={({ value }) => query.set(value)}
                onSubmit={() => void settings.search(query())} />
              <PanelRow>
                <PanelAction label={t("Search marketplaces", "搜索市场")} onPress={() => void settings.search(query())} />
                <PanelAction label={t("Sync all marketplaces", "同步所有市场")} disabled={blocked()} onPress={() => void write({ kind: "syncMarket" }, ["Marketplaces synced.", "市场已同步。"])} />
              </PanelRow>
              <If when={settings.catalog.reading()}><PanelStatus message={t("Loading marketplace catalog…", "正在加载市场目录…")} /></If>
              <If when={settings.catalog.error()}>{error => <PanelStatus error message={error()} />}</If>
              <If when={settings.catalog.data()}>{result => <View class="gap-2">
                <Each of={result().problems} key={problem => problem.marketplace}>{problem => <Text class="text-sm text-destructive">{problem().marketplace} · {problem().reason}</Text>}</Each>
                <Each of={result().plugins} key={offerKey}>{offer => {
                  const installed = () => installedSelectors().has(settings.installedOffers()[offerKey(offer())]?.selector ?? "");
                  return <PanelSection title={[offer().name, offer().version].filter(Boolean).join(" ")}>
                    <Text class={MUTED}>{[offer().marketplace, offer().description].filter(Boolean).join(" · ")}</Text>
                    <If when={installed()} else={<If when={offer().installable} else={<Text class={MUTED}>{offer().unavailable_reason}</Text>}>
                      <PanelAction class="self-start" label={t("Install plugin", "安装插件")} disabled={blocked()}
                        accessibilityLabel={t(`Install plugin ${offer().name} from ${offer().marketplace}`, `从 ${offer().marketplace} 安装插件 ${offer().name}`)}
                        onPress={() => confirm({ kind: "installOffer", name: offer().name, marketplace: offer().marketplace },
                          [`Install ${offer().name} from ${offer().marketplace}?`, `从 ${offer().marketplace} 安装 ${offer().name}？`], INSTALLED)} />
                    </If>}><Text class={MUTED}>{t("Installed", "已安装")}</Text></If>
                  </PanelSection>;
                }}</Each>
                <If when={result().plugins.length === 0 && result().problems.length === 0 && !settings.catalog.error() && !settings.catalog.reading()}>
                  <PanelEmpty text={t("No matching plugins.", "没有匹配的插件。")} />
                </If>
              </View>}</If>
            </View>
          </Scroll>
          <If when={confirmation()} else={<PanelRow><PanelAction tone="quiet" label={cancelLabel()} disabled={pending()} onPress={closeInstall} /></PanelRow>}>
            {current => <View class="gap-2 border-t border-border pt-3">
              <PanelHeading level={2}>{t(...current().title)}</PanelHeading>
              {confirmButtons(current)}
            </View>}
          </If>
        </PanelFloat>
      </Dialog>
    </If>
    <If when={!installOpen() ? confirmation() : null}>{current => <PanelDialog title={t(...current().title)}
      confirm={{ label: confirmLabel(), tone: confirmTone(current()), disabled: blocked(), run: () => write(current().operation, current().receipt) }}
      cancel={{ label: cancelLabel(), run: () => confirmation.set(null) }} />}</If>
  </View>;
}
