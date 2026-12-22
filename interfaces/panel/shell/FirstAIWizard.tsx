import { cleanup, host, locale, openUrl, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelRow, PanelStatus } from "../ui";
import { ModelSettingsField } from "./ModelSettingsLayout";
import type { Preset } from "./GatewayProviders";
import { createPanelRpc } from "./panelRpc";

type Service = { service: "ollama" | "lmstudio"; status: string; models: string[] };
type Page = "find" | "install" | "catalog" | "key" | "confirm";
type Choice = { service: string; model: string; auth: "local" | "apiKey" | "oauth" };
type Status = { status: string; local: boolean; version: string };
type Result = { status: string; error?: string; chatOnly?: boolean };

export function FirstAIWizard(props: { connected(chatOnly: boolean): void }) {
  const rpc = createPanelRpc((topic, data) => host.call(topic, data, { timeout: 90000 }));
  const t = (en: string, zh: string) => locale().toLowerCase().startsWith("zh") ? zh : en;
  const page = signal<Page>("find");
  const busy = signal(false);
  const scanning = signal(false);
  const error = signal("");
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
    error.set("");
    key.set("");
    page.set(next);
    return epoch;
  };
  const unavailable = () => t("Unable to connect. Check the service and try again.", "暂时无法连接，请检查服务后重试。");
  const status = async (ticket: number) => {
    const state = await rpc("wizard.firstAIStatus", {}) as Status;
    if (ticket !== epoch) return false;
    if (state.status !== "Eligible" || !state.local || !state.version) {
      error.set(t("Reconnect to the local Aleph service as an administrator.", "请以管理员身份重新连接本机 Aleph 服务。"));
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
    } catch { if (ticket === epoch) error.set(unavailable()); }
    finally { if (ticket === epoch) scanning.set(false); }
  }
  async function online() {
    const ticket = move("catalog");
    scanning.set(true);
    try {
      if (!await status(ticket)) return;
      const reply = await rpc("providers.catalog", { view: "all" }) as { items: Preset[] };
      if (ticket === epoch) presets.set(reply.items.filter(p => p.base_url.startsWith("https://") && (p.auth_kind !== "oauth" || p.id === "chatgpt")));
    } catch { if (ticket === epoch) error.set(unavailable()); }
    finally { if (ticket === epoch) scanning.set(false); }
  }
  function explain(code?: string) {
    switch (code) {
      case "timeout": return t("No reply yet. The model may still be loading. Try again.", "还没收到回复，模型可能仍在加载，请稍后重试。");
      case "credentials": return t("Check your access key or sign in again.", "请检查访问密钥或重新登录。");
      case "quota": return t("Check your balance or choose another service.", "请查看账户余额，或换一个服务。");
      case "model": return t("Check the model name or choose another model.", "请核对模型名称，或换一个模型。");
      case "save": case "rollback": return t("Could not finish saving. Check file permissions and restart Aleph.", "保存未完成，请检查文件权限并重新启动 Aleph。");
      default: return unavailable();
    }
  }
  async function connect(choice: Choice, confirmChatOnly = false) {
    if (busy()) return;
    const ticket = ++epoch;
    busy.set(true);
    error.set("");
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
      } else error.set(result.status === "Conflict" ? t("Settings changed. Go back and try again.", "设置已有变化，请返回重试。") : explain(result.error));
    } catch { if (ticket === epoch) error.set(unavailable()); }
    finally { if (ticket === epoch) busy.set(false); }
  }
  const link = (url: string) => {
    if (url.startsWith("https://")) void openUrl(url).then(r => {
      if (!r.opened) error.set(url);
    }, () => error.set(url));
  };
  const empty = () => services().find(s => s.status === "Empty");
  const candidates = () => services().flatMap(s => s.models.map(name => ({ service: s.service, model: name })));
  const studio = () => empty()?.service === "lmstudio";
  void find();
  return <Scroll class="flex-1 bg-background" scrollbar>
    <View class="items-center px-4 py-10">
      <View class="w-full max-w-xl gap-4 p-5">
        <Text class="text-3xl text-primary">א</Text>
        <Text role="header" class="text-2xl font-semibold text-foreground">{t("Welcome to Aleph", "欢迎使用 Aleph")}</Text>
        <Text class="text-muted-foreground">{t("Connect one AI. Then tell it what you want to do in your own words.", "先接入一个 AI，以后就可以直接告诉它你想做什么。")}</Text>
        <If when={busy()} else={<>
          <If when={page() === "find"}>
            <Text class="text-foreground">{scanning() ? t("Looking for AI on this computer…", "正在查找这台电脑上的 AI…") : candidates().length ? t("Choose a model to test on this computer.", "找到本机 AI 了。选一个模型，试试它能不能帮你做事。") : empty() ? t("The local service needs a model.", "本机服务已经启动，还需要下载或加载一个模型。") : t("No running AI found. You can connect online or run one here.", "暂时没找到正在运行的 AI。你可以使用在线服务，或在电脑上运行 AI。")}</Text>
            <Each of={candidates()} key={c => `${c.service}/${c.model}`}>{c => <PanelAction label={`${c().service === "ollama" ? "Ollama" : "LM Studio"} · ${c().model}`} onPress={() => void connect({ ...c(), auth: "local" })} />}</Each>
            <PanelAction label={t("Use an online AI", "使用在线 AI")} onPress={() => void online()} />
            <PanelRow><PanelAction tone="quiet" label={t("Run AI on this computer", "在电脑上运行 AI")} onPress={() => move("install")} />
              <PanelAction tone="quiet" label={t("Search again", "重新查找")} disabled={scanning()} onPress={() => void find()} /></PanelRow>
          </If>
          <If when={page() === "install"}>
            <Text class="text-foreground">{studio() ? t("In LM Studio, download and load a model. Start the local server in Developer, then return here.", "在 LM Studio 中下载并加载模型，在开发者页面启动本地服务，然后回到这里。") : t("Install Ollama, choose and download a model that fits your computer, then send it a greeting. Leave Ollama open and come back here.", "安装并打开 Ollama，选择适合这台电脑的模型下载。试着发一句“你好”，收到回复后保持软件打开，回到这里。")}</Text>
            <PanelAction label={studio() ? "LM Studio ↗" : "Ollama ↗"} onPress={() => link(studio() ? "https://lmstudio.ai/download" : "https://ollama.com/download")} />
          </If>
          <If when={page() === "catalog"}>
            <Text class="text-foreground">{scanning() ? t("Loading services…", "正在获取在线服务…") : t("Choose a service. It will receive your messages and may charge for the test and later use.", "选择在线服务。测试和后续对话会发送给该服务，可能产生费用。")}</Text>
            <Each of={presets()} key={p => p.id}>{p => <PanelAction label={p().display_name} onPress={() => { selected.set(p()); model.set(p().default_model); move("key"); }} />}</Each>
          </If>
          <If when={page() === "key" ? selected() : null}>{p => <>
            <Text class="text-lg text-foreground">{p().display_name}</Text>
            <If when={p().auth_kind !== "oauth"} else={<Text class="text-muted-foreground">{t("Sign in with your browser. Your account will stay signed in.", "请在浏览器登录。登录后将保留账号连接。")}</Text>}>
              <ModelSettingsField masked title={t("Access key (API key)", "访问密钥（API Key）")} value={key()} onChange={({ value }) => key.set(value)} hint={t("Create a key on your service’s website. Keep it private, like a password.", "在服务商网站创建密钥。它像密码一样，请只粘贴在这里。")}/>
              <If when={p().signup_url || p().homepage}>{url => <PanelAction tone="quiet" label={t("Get an access key ↗", "获取访问密钥 ↗")} onPress={() => link(url())} />}</If>
            </If>
            <ModelSettingsField title={t("Model name", "模型名称")} hint={t("You can keep the suggested model.", "可以直接使用推荐的模型。 ")} value={model()} onChange={({ value }) => model.set(value)} />
            <PanelAction label={p().auth_kind === "oauth" ? t("Sign in and connect", "登录并连接") : t("Test and connect", "测试并连接")} disabled={!model().trim() || (p().auth_kind !== "oauth" && !key().trim())} onPress={() => void connect({ service: p().id, model: model().trim(), auth: p().auth_kind === "oauth" ? "oauth" : "apiKey" })} />
          </>}</If>
          <If when={page() === "confirm" ? chatOnly() : null}>{choice => <>
            <Text class="text-foreground">{t("This AI answered, but we could not verify that it can change settings.", "这个 AI 能回答问题，但还没确认它能帮你修改设置。")}</Text>
            <PanelAction label={t("Start chatting anyway", "先开始聊天")} onPress={() => void connect(choice(), true)} />
          </>}</If>
          <If when={page() !== "find"}><PanelAction tone="quiet" label={t("Back to search", "返回并重新查找")} onPress={() => void find()} /></If>
        </>}><Text class="text-foreground">{t("Checking the connection and saving your choice…", "正在测试连接并保存你的选择…")}</Text></If>
        <If when={error()}>{message => <PanelStatus error message={message()} />}</If>
      </View>
    </View>
  </Scroll>;
}
