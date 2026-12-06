import { computed, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { Button, Dialog, Input, Switch } from "nsh/base";
import type { PanelSdk } from "./sdk";
import type { CapabilitySettingsModel } from "./CapabilityActivation";
import type { CapabilitySetting } from "./capabilitySettings";
import { createGatewayPluginSettings, offerKey, type PluginOperation } from "./gatewayPluginSettings";
import { PANEL_CONTROL, PANEL_FIELD } from "./panelLook";

type Copy = [english: string, chinese: string];
type Confirmation = { title: Copy; operation: PluginOperation; receipt: Copy };
const CARD = "min-w-0 gap-2 rounded-(--radius) border border-border bg-card p-3";
const ACTIONS = "flex-row flex-wrap items-center gap-2";
const MUTED = "text-sm text-muted-foreground";
const SECTION = "text-base font-semibold text-foreground";
const DIALOG_FRAME = "h-full w-full items-center justify-center p-4";
const DIALOG = "max-h-full w-full max-w-2xl gap-3 rounded-(--radius) border border-border bg-background p-4";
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
    <If when={failure()}>{value => <Text accessibilityLiveRegion="polite" class="text-sm text-destructive">{t(...value())}</Text>}</If>
    <If when={message()}>{value => <Text accessibilityLiveRegion="polite" class={MUTED}>{t(...value())}</Text>}</If>
  </>;
  const confirmButtons = (current: () => Confirmation) => <View class={ACTIONS}>
    <Button class={PANEL_CONTROL} disabled={blocked()} onPress={() => void write(current().operation, current().receipt)}>
      <Text>{t("Confirm plugin change", "确认插件变更")}</Text>
    </Button>
    <Button class={PANEL_CONTROL} onPress={() => confirmation.set(null)}><Text>{cancelLabel()}</Text></Button>
  </View>;

  void settings.refresh(false);

  return <View class="min-w-0 gap-5">
    <View class="gap-2">
      <Text class={MUTED}>{t("Manage installed plugins and discover more in marketplaces.", "管理已安装插件，或从市场查找更多插件。")}</Text>
      <View class={ACTIONS}>
        <Button class={PANEL_CONTROL} disabled={pending()} onPress={() => void settings.refresh()}><Text>{t("Refresh plugins", "刷新插件")}</Text></Button>
        <Button ref={ref => { installTrigger = ref; }} class={PANEL_CONTROL} disabled={pending()} onPress={openInstall}><Text>{installTitle()}</Text></Button>
      </View>
      <If when={!installOpen()}>{feedback()}</If>
    </View>

    <View class="gap-2">
      <Text class={SECTION}>{settings.plugins.data()
        ? t(`Installed plugins (${plugins().length})`, `已安装插件（${plugins().length}）`)
        : t("Installed plugins", "已安装插件")}</Text>
      <If when={settings.plugins.reading()}><Text class={MUTED}>{t("Loading installed plugins…", "正在加载已安装插件…")}</Text></If>
      <If when={settings.plugins.error()}>{error => <Text class="text-sm text-destructive">{error()}</Text>}</If>
      <If when={settings.plugins.data()?.length === 0 && !settings.plugins.error() && !settings.plugins.reading()}>
        <Text class={MUTED}>{t("No plugins installed.", "尚未安装插件。")}</Text>
      </If>
      <If when={props.capabilitySettings.loading()}><Text class={MUTED}>{t("Loading capability settings…", "正在加载能力设置…")}</Text></If>
      <If when={props.capabilitySettings.loadError() && !props.capabilitySettings.unsupported()}>
        <Text class="text-sm text-destructive">{props.capabilitySettings.loadError()}</Text>
        <Button class={PANEL_CONTROL} disabled={pending()} onPress={() => void settings.refresh()}><Text>{t("Retry capability settings", "重试加载能力设置")}</Text></Button>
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
          return <View class={CARD}>
            <Text class={SECTION}>{[plugin().name, plugin().version].filter(Boolean).join(" ")}</Text>
            <If when={plugin().description}>{description => <Text class={MUTED}>{description()}</Text>}</If>
            <If when={metadata()}>{detail => <Text class={MUTED}>{detail()}</Text>}</If>
            <If when={plugin().status_detail || (runtime() && t(...runtime()))}>
              {detail => <Text class={MUTED}>{t("Runtime", "运行状态")} · {detail()}</Text>}
            </If>
            <Each of={plugin().import_diagnostics ?? []}>{diagnostic => <Text class={MUTED}>{diagnostic().message}</Text>}</Each>
            <If when={item()}>{current => <View class="gap-1">
              <Switch class="flex-row items-center gap-2 rounded-(--radius) focus-visible:border-ring"
                trackClass="h-5 w-9 justify-center rounded-full bg-muted checked:bg-primary disabled:opacity-40"
                thumbClass="size-4 translate-x-0.5 rounded-full bg-foreground checked:translate-x-4 checked:bg-primary-foreground"
                accessibilityLabel={t(current().label, `启用插件 ${plugin().name}${scope() ? `（${scope()}）` : ""}`)} checked={current().configured_enabled}
                disabled={blocked() || !current().editable || !!props.capabilitySettings.loadError()}
                onChange={({ checked }) => void activate(current(), checked)}><Text class="text-foreground">{t("Enabled", "已启用")}</Text></Switch>
              <If when={current().blocked_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
              <If when={props.capabilitySettings.notice()?.id === current().id}>
                <Text accessibilityLiveRegion="polite" class={MUTED}>{props.capabilitySettings.notice()?.text(props.chinese())}</Text>
              </If>
            </View>}</If>
            <If when={plugin().origin !== "claude_cache"}>
              <View class={ACTIONS}>
                <Button class={PANEL_CONTROL} disabled={blocked()} accessibilityLabel={t(`Update plugin ${plugin().name}`, `更新插件 ${plugin().name}`)}
                  onPress={() => confirm({ kind: "update", target: { ...target(), marketplace: settings.marketplaceFor(plugin().selector) } },
                    [`Update ${plugin().name}?`, `更新 ${plugin().name}？`], ["Plugin updated.", "插件已更新。"])}><Text>{t("Update", "更新")}</Text></Button>
                <If when={props.capabilitySettings.unsupported()}>
                  <Button class={PANEL_CONTROL} disabled={blocked()} onPress={() => void write({ kind: "legacyActivation", target: target(), enabled: !plugin().enabled }, ["Plugin state saved.", "插件状态已保存。"])}>
                    <Text>{plugin().enabled ? t("Disable", "禁用") : t("Enable", "启用")}</Text>
                  </Button>
                </If>
                <Button class={PANEL_CONTROL} disabled={blocked()} accessibilityLabel={t(`Remove plugin ${plugin().name}`, `移除插件 ${plugin().name}`)}
                  onPress={() => confirm({ kind: "uninstall", target: target() }, [`Remove ${plugin().name}?`, `移除 ${plugin().name}？`], ["Plugin removed.", "插件已移除。"])}><Text>{t("Remove", "移除")}</Text></Button>
              </View>
            </If>
          </View>;
        }}
      </Each>
    </View>

    <View class="gap-2">
      <Text class={SECTION}>{t("Marketplaces", "插件市场")}</Text>
      <If when={settings.markets.reading()}><Text class={MUTED}>{t("Loading marketplaces…", "正在加载插件市场…")}</Text></If>
      <If when={settings.markets.error()}>{error => <Text class="text-sm text-destructive">{error()}</Text>}</If>
      <If when={settings.markets.data()?.length === 0 && !settings.markets.error() && !settings.markets.reading()}>
        <Text class={MUTED}>{t("No marketplaces registered.", "尚未添加插件市场。")}</Text>
      </If>
      <Each of={markets()} key={row => row.name}>{row => <View class={CARD}>
        <Text class={SECTION}>{row().name}</Text>
        <Text class={MUTED}>{[marketType(row().type ?? ""), row().source].filter(Boolean).join(" · ")}</Text>
        <If when={row().unremovable_reason}>{reason => <Text class={MUTED}>{reason()}</Text>}</If>
        <View class={ACTIONS}>
          <Button class={PANEL_CONTROL} disabled={blocked()} accessibilityLabel={t(`Sync marketplace ${row().name}`, `同步市场 ${row().name}`)}
            onPress={() => void write({ kind: "syncMarket", name: row().name }, ["Marketplace synced.", "市场已同步。"])}><Text>{t("Sync", "同步")}</Text></Button>
          <If when={row().removable === true}>
            <Button class={PANEL_CONTROL} disabled={blocked()} accessibilityLabel={t(`Remove marketplace ${row().name}`, `移除市场 ${row().name}`)}
              onPress={() => confirm({ kind: "removeMarket", name: row().name }, [`Remove marketplace ${row().name}?`, `移除市场 ${row().name}？`], ["Marketplace removed.", "市场已移除。"])}><Text>{t("Remove marketplace", "移除市场")}</Text></Button>
          </If>
        </View>
      </View>}</Each>
      <Input class={PANEL_FIELD} accessibilityLabel={t("Marketplace source", "市场来源")} placeholder={t("Repository or local directory", "仓库或本地目录")}
        autoCorrect={false} value={source()} onChange={({ value }) => source.set(value)} />
      <Button class={PANEL_CONTROL} disabled={blocked() || !source().trim()}
        onPress={() => void write({ kind: "addMarket", source: source().trim() }, ["Marketplace added.", "市场已添加。"])}><Text>{t("Add marketplace", "添加市场")}</Text></Button>
    </View>

    <If when={installOpen()}>
      <Dialog testID="plugin-install-dialog" role="dialog" animation="none" class={DIALOG_FRAME} backdropClass="bg-black/40" accessibilityLabel={installTitle()}
        closeOnEscape={!pending()} closeOnBackdropPress={false}
        onCancel={() => { if (!pending()) closeInstall(); }}
        onOpenChange={({ open }) => { if (!open && !pending()) closeInstall(); }}>
        <View class={DIALOG}>
          <Text class={SECTION}>{installTitle()}</Text>
          {feedback()}
          <If when={settings.recovery().length > 0}>
            <Button class={PANEL_CONTROL} disabled={pending()} onPress={() => void settings.refresh()}><Text>{t("Refresh plugins", "刷新插件")}</Text></Button>
          </If>
          <Scroll class="min-h-0" scrollbar>
            <View class="gap-3">
              <Input class={PANEL_FIELD} accessibilityLabel={t("Plugin install source", "插件安装来源")} value={installSource()}
                placeholder={t("Git URL or marketplace name", "Git URL 或市场中的插件名称")} autoFocus autoCorrect={false}
                onKeyPress={handleInstallKey} onChange={({ value }) => installSource.set(value)}
                onSubmit={({ text }) => confirmSource(text)} />
              <Button class={PANEL_CONTROL} disabled={blocked() || !installSource().trim()} onPress={() => confirmSource(installSource())}><Text>{t("Install from source", "从来源安装")}</Text></Button>
              <Text class={SECTION}>{t("Browse marketplaces", "浏览插件市场")}</Text>
              <Input class={PANEL_FIELD} accessibilityLabel={t("Search marketplace plugins", "搜索市场插件")} value={query()}
                placeholder={t("Plugin name or description", "插件名称或说明")} onKeyPress={handleInstallKey} onChange={({ value }) => query.set(value)}
                onSubmit={() => void settings.search(query())} />
              <View class={ACTIONS}>
                <Button class={PANEL_CONTROL} onPress={() => void settings.search(query())}><Text>{t("Search marketplaces", "搜索市场")}</Text></Button>
                <Button class={PANEL_CONTROL} disabled={blocked()} onPress={() => void write({ kind: "syncMarket" }, ["Marketplaces synced.", "市场已同步。"])}><Text>{t("Sync all marketplaces", "同步所有市场")}</Text></Button>
              </View>
              <If when={settings.catalog.reading()}><Text class={MUTED}>{t("Loading marketplace catalog…", "正在加载市场目录…")}</Text></If>
              <If when={settings.catalog.error()}>{error => <Text class="text-sm text-destructive">{error()}</Text>}</If>
              <If when={settings.catalog.data()}>{result => <View class="gap-2">
                <Each of={result().problems} key={problem => problem.marketplace}>{problem => <Text class="text-sm text-destructive">{problem().marketplace} · {problem().reason}</Text>}</Each>
                <Each of={result().plugins} key={offerKey}>{offer => {
                  const installed = () => installedSelectors().has(settings.installedOffers()[offerKey(offer())]?.selector ?? "");
                  return <View class={CARD}>
                    <Text class={SECTION}>{[offer().name, offer().version].filter(Boolean).join(" ")}</Text>
                    <Text class={MUTED}>{[offer().marketplace, offer().description].filter(Boolean).join(" · ")}</Text>
                    <If when={installed()} else={<If when={offer().installable} else={<Text class={MUTED}>{offer().unavailable_reason}</Text>}>
                      <Button class={PANEL_CONTROL} disabled={blocked()} accessibilityLabel={t(`Install plugin ${offer().name} from ${offer().marketplace}`, `从 ${offer().marketplace} 安装插件 ${offer().name}`)}
                        onPress={() => confirm({ kind: "installOffer", name: offer().name, marketplace: offer().marketplace },
                          [`Install ${offer().name} from ${offer().marketplace}?`, `从 ${offer().marketplace} 安装 ${offer().name}？`], INSTALLED)}>
                        <Text>{t("Install plugin", "安装插件")}</Text>
                      </Button>
                    </If>}><Text class={MUTED}>{t("Installed", "已安装")}</Text></If>
                  </View>;
                }}</Each>
                <If when={result().plugins.length === 0 && result().problems.length === 0 && !settings.catalog.error() && !settings.catalog.reading()}>
                  <Text class={MUTED}>{t("No matching plugins.", "没有匹配的插件。")}</Text>
                </If>
              </View>}</If>
            </View>
          </Scroll>
          <If when={confirmation()} else={<View class={ACTIONS}><Button class={PANEL_CONTROL} disabled={pending()} onPress={closeInstall}><Text>{cancelLabel()}</Text></Button></View>}>
            {current => <View class="gap-2 border-t border-border pt-3">
              <Text class={SECTION}>{t(...current().title)}</Text>
              {confirmButtons(current)}
            </View>}
          </If>
        </View>
      </Dialog>
    </If>
    <If when={!installOpen() ? confirmation() : null}>{current => <Dialog class={DIALOG_FRAME} backdropClass="bg-black/40" role="alertdialog" animation="none"
      accessibilityLabel={t(...current().title)} closeOnBackdropPress={false}
      onCancel={() => confirmation.set(null)} onOpenChange={({ open }) => { if (!open) confirmation.set(null); }}>
      <View class={DIALOG}>
        <Text class={SECTION}>{t(...current().title)}</Text>
        {confirmButtons(current)}
      </View>
    </Dialog>}</If>
  </View>;
}
