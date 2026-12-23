import { cleanup, host, openUrl, Scroll, signal, Text, View } from "nsh";
import type { Translator } from "../i18n";
import { PanelAction, PanelRow, PanelStatus } from "../ui";
import { ModelSettingsField } from "./ModelSettingsLayout";
import type { Preset } from "./GatewayProviders";
import { createPanelRpc } from "./panelRpc";

type WizardError = "common.wizard.unavailable" | "common.wizard.administrator" | "common.wizard.timeout"
  | "common.wizard.credentials" | "common.wizard.quota" | "common.wizard.model_error"
  | "common.wizard.save_error" | "common.wizard.conflict" | { url: string };
type Service = { service: "ollama" | "lmstudio"; status: string; models: string[] };
type Page = "find" | "install" | "catalog" | "key" | "confirm";
type Choice = { service: string; model: string; auth: "local" | "apiKey" | "oauth" };
type Status = { status: string; local: boolean; version: string };
type Result = { status: string; error?: string; chatOnly?: boolean };

export function FirstAIWizard(props: { t: Translator; connected(chatOnly: boolean): void }) {
  const rpc = createPanelRpc((topic, data) => host.call(topic, data, { timeout: 90000 }));
  const { t } = props;
  const page = signal<Page>("find");
  const busy = signal(false);
  const scanning = signal(false);
  const error = signal<WizardError | null>(null);
  const services = signal<Service[]>([]);
  const presets = signal<Preset[]>([]);
  const selected = signal<Preset | null>(null);
  const model = signal("");
  const key = signal("");
  const chatOnly = signal<Choice | null>(null);
  let version = "";
  let epoch = 0;
  cleanup(() => { ++epoch; key.set(""); });
  const move = (next: Page) => {
    ++epoch;
    scanning.set(false);
    error.set(null);
    key.set("");
    page.set(next);
    return epoch;
  };
  const status = async (ticket: number) => {
    const state = await rpc("wizard.firstAIStatus", {}) as Status;
    if (ticket !== epoch) return false;
    if (state.status !== "Eligible" || !state.local || !state.version) {
      error.set("common.wizard.administrator");
      return false;
    }
    version = state.version;
    return true;
  };
  async function find() {
    const ticket = move("find");
    scanning.set(true);
    services.set([]);
    try {
      if (!await status(ticket)) return;
      const reply = await rpc("wizard.discoverLocal", {}) as { services: Service[] };
      if (ticket === epoch) services.set(reply.services);
    } catch { if (ticket === epoch) error.set("common.wizard.unavailable"); }
    finally { if (ticket === epoch) scanning.set(false); }
  }
  async function online() {
    const ticket = move("catalog");
    scanning.set(true);
    try {
      if (!await status(ticket)) return;
      const reply = await rpc("providers.catalog", { view: "all" }) as { items: Preset[] };
      if (ticket === epoch) presets.set(reply.items.filter(p => p.base_url.startsWith("https://") && (p.auth_kind !== "oauth" || p.id === "chatgpt")));
    } catch { if (ticket === epoch) error.set("common.wizard.unavailable"); }
    finally { if (ticket === epoch) scanning.set(false); }
  }
  function explain(code?: string): WizardError {
    switch (code) {
      case "timeout": return "common.wizard.timeout";
      case "credentials": return "common.wizard.credentials";
      case "quota": return "common.wizard.quota";
      case "model": return "common.wizard.model_error";
      case "save": case "rollback": return "common.wizard.save_error";
      default: return "common.wizard.unavailable";
    }
  }
  async function connect(choice: Choice, confirmChatOnly = false) {
    if (busy()) return;
    const ticket = ++epoch;
    busy.set(true);
    error.set(null);
    try {
      if (choice.auth === "oauth" && !confirmChatOnly) {
        await rpc("providers.oauthLogin", { provider: choice.service });
        if (ticket !== epoch || !await status(ticket)) return;
      }
      const result = await rpc("wizard.connectFirstAI", { ...choice, version, confirmChatOnly,
        apiKey: choice.auth === "apiKey" ? key().trim() : undefined }) as Result;
      if (ticket !== epoch) return;
      if (result.status === "Connected") {
        key.set("");
        props.connected(result.chatOnly === true);
      } else if (result.status === "ChatOnlyConfirmation") {
        chatOnly.set(choice);
        page.set("confirm");
      } else error.set(result.status === "Conflict" ? "common.wizard.conflict" : explain(result.error));
    } catch { if (ticket === epoch) error.set("common.wizard.unavailable"); }
    finally { if (ticket === epoch) busy.set(false); }
  }
  const link = (url: string) => {
    if (url.startsWith("https://")) void openUrl(url).then(r => {
      if (!r.opened) error.set({ url });
    }, () => error.set({ url }));
  };
  const errorMessage = (message: WizardError) => typeof message === "string" ? t(message) : message.url;
  const empty = () => services().find(s => s.status === "Empty");
  const candidates = () => services().flatMap(s => s.models.map(name => ({ service: s.service, model: name })));
  const studio = () => empty()?.service === "lmstudio";
  void find();
  return <Scroll class="flex-1 bg-background" scrollbar>
    <View class="items-center px-4 py-10">
      <View class="w-full max-w-xl gap-4 p-5">
        <Text class="text-3xl text-primary">{props.t("shell.panel.aleph_mark")}</Text>
        <Text role="header" class="text-2xl font-semibold text-foreground">{t("common.wizard.welcome")}</Text>
        <Text class="text-muted-foreground">{t("common.wizard.introduction")}</Text>
        <If when={busy()} else={<>
          <If when={page() === "find"}>
            <Text class="text-foreground">{scanning() ? t("common.wizard.looking") : candidates().length ? t("common.wizard.choose_model") : empty() ? t("common.wizard.local_setup") : t("common.wizard.no_local")}</Text>
            <Each of={candidates()} key={c => `${c.service}/${c.model}`}>{c => <PanelAction label={`${c().service === "ollama" ? "Ollama" : "LM Studio"} · ${c().model}`} onPress={() => void connect({ ...c(), auth: "local" })} />}</Each>
            <PanelAction label={t("common.wizard.online")} onPress={() => void online()} />
            <PanelRow><PanelAction tone="quiet" label={t("common.wizard.run_local")} onPress={() => move("install")} />
              <PanelAction tone="quiet" label={t("common.wizard.search_again")} disabled={scanning()} onPress={() => void find()} /></PanelRow>
          </If>
          <If when={page() === "install"}>
            <Text class="text-foreground">{studio() ? t("common.wizard.studio") : t("common.wizard.ollama")}</Text>
            <PanelAction label={studio() ? props.t("shell.panel.lm_studio") : props.t("shell.panel.ollama")} onPress={() => link(studio() ? "https://lmstudio.ai/download" : "https://ollama.com/download")} />
          </If>
          <If when={page() === "catalog"}>
            <Text class="text-foreground">{scanning() ? t("common.wizard.loading_services") : t("common.wizard.choose_service")}</Text>
            <Each of={presets()} key={p => p.id}>{p => <PanelAction label={p().display_name} onPress={() => { selected.set(p()); model.set(p().default_model); move("key"); }} />}</Each>
          </If>
          <If when={page() === "key" ? selected() : null}>{p => <>
            <Text class="text-lg text-foreground">{p().display_name}</Text>
            <If when={p().auth_kind !== "oauth"} else={<Text class="text-muted-foreground">{t("common.wizard.sign_in")}</Text>}>
              <ModelSettingsField masked title={t("common.wizard.key")} value={key()} onChange={({ value }) => key.set(value)} hint={t("common.wizard.key_hint")}/>
              <If when={p().signup_url || p().homepage}>{url => <PanelAction tone="quiet" label={t("common.wizard.get_key")} onPress={() => link(url())} />}</If>
            </If>
            <ModelSettingsField title={t("common.wizard.model")} hint={t("common.wizard.model_hint")} value={model()} onChange={({ value }) => model.set(value)} />
            <PanelAction label={p().auth_kind === "oauth" ? t("common.wizard.sign_in_connect") : t("common.wizard.test_connect")} disabled={!model().trim() || (p().auth_kind !== "oauth" && !key().trim())} onPress={() => void connect({ service: p().id, model: model().trim(), auth: p().auth_kind === "oauth" ? "oauth" : "apiKey" })} />
          </>}</If>
          <If when={page() === "confirm" ? chatOnly() : null}>{choice => <>
            <Text class="text-foreground">{t("common.wizard.chat_only")}</Text>
            <PanelAction label={t("common.wizard.start_chat")} onPress={() => void connect(choice(), true)} />
          </>}</If>
          <If when={page() !== "find"}><PanelAction tone="quiet" label={t("common.wizard.back")} onPress={() => void find()} /></If>
        </>}><Text class="text-foreground">{t("common.wizard.checking")}</Text></If>
        <If when={error()}>{message => <PanelStatus error message={errorMessage(message())} />}</If>
      </View>
    </View>
  </Scroll>;
}
