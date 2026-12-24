import { batch, signal, Text } from "nsh";
import { localeOptions, type createPanelI18n, type Translator } from "../i18n";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Language = string | null;
type GeneralConfig = { language?: Language; response_language?: Language };
type LanguagePatch = { language: Language } | { response_language: string };
type ConfigReload = { ok: boolean; reloaded: string[]; failed: { subsystem: string }[] };
type Notice = "settings.saved" | "settings.reply_saved" | "settings.reloaded";
type Failure = { key: "settings.unknown" | "settings.reply_not_applied" } | { key: "settings.failed"; names: string } | { message: string };

export function createGatewayGeneral({ t, setGatewayLanguage }: ReturnType<typeof createPanelI18n>) {
  let sdk: PanelSdk | null = null;
  const config = signal<GeneralConfig | null>(null);
  const pending = signal(false);
  const readRequired = signal(false);
  const error = signal<Failure | null>(null);
  const notice = signal<Notice | null>(null);

  async function read(current: PanelSdk) {
    const result = await current.invoke("general_config.get") as GeneralConfig;
    if (!current.active()) return;
    batch(() => {
      config.set(result);
      setGatewayLanguage(result.language ?? null);
      readRequired.set(false);
    });
  }

  async function perform(operation: (current: PanelSdk) => Promise<void>, writing = false) {
    const current = sdk;
    if (!current?.active() || pending() || (writing && readRequired())) return;
    pending.set(true);
    error.set(null);
    notice.set(null);
    try {
      await operation(current);
    } catch (failure) {
      if (!current.active()) return;
      if (writing && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        readRequired.set(true);
        error.set({ key: "settings.unknown" });
      } else {
        error.set({ message: (failure as Error).message });
      }
    } finally {
      if (current.active()) pending.set(false);
    }
  }

  function choose(patch: LanguagePatch) {
    void perform(async (current) => {
      await current.invoke("general_config.update", { ...patch, idempotency_key: newIdempotencyKey() });
      if (!current.active()) return;
      readRequired.set(true);
      await read(current);
      if (!current.active()) return;
      if ("response_language" in patch && config()?.response_language !== patch.response_language) {
        error.set({ key: "settings.reply_not_applied" });
        return;
      }
      notice.set("language" in patch ? "settings.saved" : "settings.reply_saved");
    }, true);
  }

  function reload() {
    void perform(async (current) => {
      const result = await current.invoke("config.reload", { idempotency_key: newIdempotencyKey() }) as ConfigReload;
      if (!current.active()) return;
      readRequired.set(true);
      await read(current);
      if (!current.active()) return;
      if (result.ok) notice.set("settings.reloaded");
      else error.set({ key: "settings.failed", names: result.failed.map(row => row.subsystem).join(", ") });
    }, true);
  }

  function connect(next: PanelSdk | null) {
    sdk?.dispose();
    sdk = next;
    batch(() => {
      config.set(null);
      pending.set(false);
      readRequired.set(false);
      error.set(null);
      notice.set(null);
      setGatewayLanguage(null);
    });
    if (next) void perform(read);
  }

  return { t, connect, config, pending, readRequired, error, notice, choose, reload, refresh: () => void perform(read) };
}

export type GatewayGeneralState = ReturnType<typeof createGatewayGeneral>;

function languageOption(value: Language) {
  const normalized = value?.toLowerCase().replaceAll("_", "-");
  return localeOptions.find(option => [option.tag, ...option.aliases].some(tag => tag.toLowerCase() === normalized));
}

function languageName(t: Translator, option: typeof localeOptions[number]) {
  if (option.tag === "en") return t("settings.english");
  if (option.tag === "zh-Hans") return t("settings.chinese");
  return option.nativeName;
}

function LanguageOptions(props: { model: GatewayGeneralState; reply: boolean }) {
  const { t, config, pending, readRequired, choose } = props.model;
  const value = () => props.reply ? config()?.response_language ?? config()?.language ?? "auto" : config()?.language ?? null;
  const selected = () => languageOption(value())?.configValue ?? value();
  const fallback = () => props.reply ? "auto" : null;
  const label = () => props.reply ? t("settings.automatic") : t("settings.system");
  const disabled = () => pending() || readRequired();
  const select = (language: Language) => choose(props.reply ? { response_language: language ?? "auto" } : { language });
  return <PanelRow>
    <PanelAction accessibilityLabel={label()} label={selected() === fallback() ? `${label()} ✓` : label()}
      selected={selected() === fallback()} disabled={disabled() || selected() === fallback()} onPress={() => select(fallback())} />
    <Each of={localeOptions} key={option => option.tag}>
      {option => {
        const chosen = () => selected() === option().configValue;
        const name = () => languageName(t, option());
        return <PanelAction accessibilityLabel={props.reply ? t("settings.reply_option", { name: name() }) : name()}
          label={chosen() ? `${name()} ✓` : name()} selected={chosen()} class={chosen() ? "border-primary" : ""}
          disabled={disabled() || chosen()} onPress={() => select(option().configValue)} />;
      }}
    </Each>
    <If when={value() !== fallback() && !languageOption(value())}>
      <PanelAction label={`${value()} ✓`} selected disabled />
    </If>
  </PanelRow>;
}

export function GatewayGeneral(props: { model: GatewayGeneralState }) {
  const { t, config, pending, readRequired, error, notice, reload, refresh } = props.model;
  const failureMessage = (failure: Failure) => {
    if ("message" in failure) return failure.message;
    if (failure.key === "settings.failed") return t(failure.key, { names: failure.names });
    return t(failure.key);
  };
  return (
    <PanelSection gap="gap-3">
      <If when={config()}>
        <Text class="text-sm text-muted-foreground">{t("settings.language")}</Text>
        <LanguageOptions model={props.model} reply={false} />
        <Text class="text-sm text-muted-foreground">{t("settings.response_language")}</Text>
        <LanguageOptions model={props.model} reply />
        <Text class="text-sm text-muted-foreground">{t("settings.restart")}</Text>
      </If>
      <PanelRow>
        <If when={config()}>
          <PanelAction label={t("settings.reload")} disabled={pending() || readRequired()} onPress={reload} />
        </If>
        <PanelAction label={t("settings.refresh")} disabled={pending()} onPress={refresh} />
      </PanelRow>
      <If when={notice()}>{key => <PanelStatus message={t(key())} />}</If>
      <If when={error()}>{failure => <PanelStatus error message={failureMessage(failure())} />}</If>
    </PanelSection>
  );
}
