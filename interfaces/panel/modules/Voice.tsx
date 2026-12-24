import type { Translator } from "../i18n";
import { cleanup, effect, host, signal, Text, View } from "nsh";
import type { PanelSdk } from "../shell/sdk";
import { PanelAction } from "../ui";
import { bindVoiceHostAudio, type VoiceCaptureTransport } from "./voiceHostAudio";
import { createVoiceTurn, type ComposerVoiceScope, type VoiceCaption, type VoiceTurnStatus } from "./voiceTurn";

const PHASE_LABEL = {
  idle: (t: Translator) => t("conversations.panel.ready_to_start"),
  opening: (t: Translator) => t("conversations.panel.waiting_for_microphone"),
  listening: (t: Translator) => t("conversations.panel.listening"),
  finishing: (t: Translator) => t("conversations.panel.finishing_capture"),
  thinking: (t: Translator) => t("conversations.panel.waiting_for_reply"),
  playing: (t: Translator) => t("conversations.panel.reply_playback"),
  stopping: (t: Translator) => t("conversations.panel.stopping_voice_turn"),
} as const;

const ERROR_LABEL: Record<Extract<VoiceTurnStatus, { phase: "error" }>["reason"], (t: Translator) => string> = {
  audio: (t: Translator) => t("conversations.panel.microphone_capture_failed"),
  transcription: (t: Translator) => t("conversations.panel.transcription_failed"),
  send: (t: Translator) => t("conversations.panel.could_not_send_voice_turn"),
  reply: (t: Translator) => t("conversations.panel.no_usable_reply"),
  synthesis: (t: Translator) => t("conversations.panel.speech_synthesis_failed"),
  playback: (t: Translator) => t("conversations.panel.reply_playback_failed"),
  connection: (t: Translator) => t("conversations.panel.voice_turn_stopped_connection_lost"),
};

export type ComposerVoiceHold = {
  released: Promise<boolean>;
  phase: () => "held" | "released";
};

export function Voice(props: {
  sdk: PanelSdk;
  compact?: boolean;
  composerScope?: () => ComposerVoiceScope;
  t: Translator;
  hold?: () => ComposerVoiceHold | null;
  onStatus?: (status: VoiceTurnStatus | null) => void;
}) {
  const availability = signal<"checking" | "unavailable" | VoiceCaptureTransport>("checking");
  const transport = () => {
    const state = availability();
    return state === "desktop" || state === "web" ? state : null;
  };
  const sdk = props.sdk;
  const audio = bindVoiceHostAudio(sdk, transport);
  const currentCaption = signal<VoiceCaption | null>(null);
  const turn = createVoiceTurn(sdk, audio, currentCaption.set, props.composerScope);
  const status = signal(turn.status());
  const visible = signal(true);
  const captions = signal(false);
  const dictating = signal(false);
  const serviceAvailable = signal<boolean | null>(null);
  let statusRequest = 0;
  let mounted = true;

  const release = turn.subscribe((next) => {
    status.set(next);
    props.onStatus?.(next);
  });
  const unsubscribeVisibility = host.on<{ visible: boolean }>("aleph.voice.visibility", (event) => {
    if (typeof event?.visible !== "boolean") return;
    visible.set(event.visible);
    if (!event.visible) turn.cancel();
  });
  async function refreshService() {
    const request = ++statusRequest;
    const result = await sdk.invoke("voice.status").catch(() => null) as {
      enabled?: boolean; state?: string;
    } | null;
    if (!mounted || request !== statusRequest || !sdk.active()) return;
    const available = result?.enabled === true &&
      (result.state === "Cold" || result.state === "Starting" || result.state === "Ready");
    if (!available) turn.cancel();
    serviceAvailable.set(available);
  }
  const unsubscribeCapabilities = sdk.on("capabilities.changed", (event) => {
    if (event.topic !== "capabilities.changed") return;
    if ((event.data as { voice_retired?: boolean } | null)?.voice_retired === true) {
      serviceAvailable.set(null);
      turn.cancel();
    }
    void refreshService();
  });
  void refreshService();
  cleanup(() => {
    mounted = false;
    unsubscribeVisibility();
    unsubscribeCapabilities();
    release();
    props.onStatus?.(null);
    turn.dispose();
  });
  void host.call("aleph.voice.availability", null).then((result) => {
    const found = result as { capture?: boolean; playback?: boolean; capture_transport?: VoiceCaptureTransport } | null;
    const source = found?.capture_transport;
    if (mounted) availability.set(found?.capture === true && found.playback === true && (source === "desktop" || source === "web")
      ? source : "unavailable");
  }, () => {
    if (mounted) availability.set("unavailable");
  });

  const canAct = () => visible() && serviceAvailable() === true && transport() !== null;
  const inactive = () => status().phase === "idle" || status().phase === "error";
  const { t } = props;
  const start = (mode: "conversation" | "dictation") => {
    if (!canAct()) return;
    startedHold = null;
    dictating.set(mode === "dictation");
    turn.start(mode);
  };
  let startedHold: ComposerVoiceHold | null = null;
  effect(() => {
    const hold = props.hold?.();
    if (!hold) return;
    const phase = hold.phase();
    if (phase === "held" && startedHold !== hold && canAct() && inactive()) {
      startedHold = hold;
      dictating.set(true);
      turn.start("dictation", hold.released);
    } else if (phase === "released" && startedHold === hold && status().phase !== "opening") {
      startedHold = null;
      if (status().phase === "listening") turn.finish();
    }
  });
  const label = () => {
    const next = status();
    return next.phase === "error" ? ERROR_LABEL[next.reason](t) : PHASE_LABEL[next.phase](t);
  };

  return (
    <View class={props.compact ? "gap-2" : "flex-1 gap-4 p-6"}>
      <Text class={props.compact ? "text-sm font-semibold text-foreground" : "text-xl font-semibold text-foreground"}>{t("conversations.panel.voice")}</Text>
      <If when={props.composerScope && canAct() && inactive()}>
        <Text class="text-xs text-muted-foreground">{t("conversations.panel.start_a_voice_conversation_or_record_a_single_voice_message")}</Text>
      </If>
      <If when={transport() === null}>
        <Text class="text-muted-foreground">
          {availability() === "checking" ? t("conversations.panel.checking_microphone_and_playback_availability") : t("conversations.panel.microphone_and_playback_are_not_available_in_this_host")}
        </Text>
      </If>
      <If when={serviceAvailable() !== true}>
        <Text class="text-muted-foreground">
          {serviceAvailable() === null ? t("conversations.panel.checking_voice_service_availability") : t("conversations.panel.voice_service_is_unavailable")}
        </Text>
      </If>
      <If when={transport() !== null && serviceAvailable() === true}>
        <Text class="text-foreground">{label()}</Text>
      </If>
      <If when={visible() && captions() ? currentCaption() : null}>{(caption) => <View class="gap-1">
        <Text class="text-sm text-muted-foreground">{caption().speaker === "user" ? t("conversations.panel.you") : t("conversations.panel.assistant")}</Text>
        <Text class="text-foreground" accessibilityLiveRegion="polite">{caption().text}</Text>
      </View>}</If>
      <If when={status().limitReached}>
        <Text class="text-muted-foreground">{t("conversations.panel.capture_limit_reached")}</Text>
      </If>
      <If when={canAct()}>
        <View class="flex-row flex-wrap gap-2">
          <PanelAction label={captions() ? t("conversations.panel.hide_captions") : t("conversations.panel.show_captions")} onPress={() => captions.set(!captions())} />
          <If when={inactive()}>
            <PanelAction tone="primary" label={t("conversations.panel.start")}
              accessibilityLabel={t("conversations.panel.start_voice_conversation")}
              onPress={() => start("conversation")} />
            <If when={props.composerScope}>
              <PanelAction label={t("conversations.panel.record_voice_message")} onPress={() => start("dictation")} />
            </If>
          </If>
          <If when={status().phase === "listening"}>
            <PanelAction label={dictating() ? t("conversations.panel.finish_recording") : t("conversations.panel.finish_speaking")}
              accessibilityLabel={t("conversations.panel.finish_speaking_action")}
              onPress={() => { if (canAct()) turn.finish(); }} />
          </If>
          <If when={status().phase === "playing" && !dictating()}>
            <PanelAction label={t("conversations.panel.interrupt")} accessibilityLabel={t("conversations.panel.interrupt_reply_and_listen_again")}
              onPress={() => { if (canAct()) turn.interrupt(); }} />
          </If>
          <If when={!inactive() && status().phase !== "stopping"}>
            <PanelAction label={t("conversations.panel.stop")} accessibilityLabel={t("conversations.panel.stop_voice_conversation")} onPress={() => turn.cancel()} />
          </If>
        </View>
      </If>
    </View>
  );
}
