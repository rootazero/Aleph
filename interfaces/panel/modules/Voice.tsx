import { cleanup, effect, host, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../shell/sdk";
import { bindVoiceHostAudio, type VoiceCaptureTransport } from "./voiceHostAudio";
import { createVoiceTurn, type ComposerVoiceScope, type VoiceCaption, type VoiceTurnStatus } from "./voiceTurn";

const PHASE_LABEL = {
  idle: "Ready to start",
  opening: "Waiting for microphone",
  listening: "Listening",
  finishing: "Finishing capture",
  thinking: "Waiting for reply",
  playing: "Reply playback",
  stopping: "Stopping voice turn",
} as const;

const ERROR_LABEL: Record<Extract<VoiceTurnStatus, { phase: "error" }>["reason"], string> = {
  audio: "Microphone capture failed",
  transcription: "Transcription failed",
  send: "Could not send voice turn",
  reply: "No usable reply",
  synthesis: "Speech synthesis failed",
  playback: "Reply playback failed",
  connection: "Voice turn stopped: connection lost",
};

export type ComposerVoiceHold = {
  released: Promise<boolean>;
  phase: () => "held" | "released";
};

export function Voice(props: {
  sdk: PanelSdk;
  compact?: boolean;
  composerScope?: () => ComposerVoiceScope;
  chinese?: boolean;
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
  const copy = (zh: string, en: string) => props.chinese ? zh : en;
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
    return next.phase === "error" ? ERROR_LABEL[next.reason] : PHASE_LABEL[next.phase];
  };

  return (
    <View class={props.compact ? "gap-2" : "flex-1 gap-4 p-6"}>
      <Text class={props.compact ? "text-sm font-semibold text-foreground" : "text-xl font-semibold text-foreground"}>{copy("语音", "Voice")}</Text>
      <If when={props.composerScope && canAct() && inactive()}>
        <Text class="text-xs text-muted-foreground">{copy("开始连续语音对话，或录制一条语音消息。", "Start a voice conversation or record a single voice message.")}</Text>
      </If>
      <If when={transport() === null}>
        <Text class="text-muted-foreground">
          {availability() === "checking" ? "Checking microphone and playback availability" : "Microphone and playback are not available in this host"}
        </Text>
      </If>
      <If when={serviceAvailable() !== true}>
        <Text class="text-muted-foreground">
          {serviceAvailable() === null ? "Checking voice service availability" : "Voice service is unavailable"}
        </Text>
      </If>
      <If when={transport() !== null && serviceAvailable() === true}>
        <Text class="text-foreground">{label()}</Text>
      </If>
      <If when={visible() && captions() ? currentCaption() : null}>{(caption) => <View class="gap-1">
        <Text class="text-sm text-muted-foreground">{caption().speaker === "user" ? "You" : "Assistant"}</Text>
        <Text class="text-foreground" accessibilityLiveRegion="polite">{caption().text}</Text>
      </View>}</If>
      <If when={status().limitReached}>
        <Text class="text-muted-foreground">Capture limit reached</Text>
      </If>
      <If when={canAct()}>
        <View class="flex-row flex-wrap gap-2">
          <Button onPress={() => captions.set(!captions())}>
            <Text>{captions() ? "Hide captions" : "Show captions"}</Text>
          </Button>
          <If when={inactive()}>
            <Button
              class="rounded-(--radius) bg-primary px-4 py-2"
              accessibilityLabel={copy("开始语音对话", "Start voice conversation")}
              onPress={() => start("conversation")}
            >
              <Text class="text-primary-foreground">{copy("开始对话", "Start")}</Text>
            </Button>
            <If when={props.composerScope}>
              <Button class="rounded-(--radius) border border-input px-4 py-2" onPress={() => start("dictation")}>
                <Text class="text-foreground">{copy("录制语音消息", "Record voice message")}</Text>
              </Button>
            </If>
          </If>
          <If when={status().phase === "listening"}>
            <Button class="rounded-(--radius) border border-input px-4 py-2" accessibilityLabel={copy("结束录音并发送", "Finish speaking")} onPress={() => { if (canAct()) turn.finish(); }}>
              <Text class="text-foreground">{dictating() ? copy("录制完成", "Finish recording") : copy("说完了", "Finish speaking")}</Text>
            </Button>
          </If>
          <If when={status().phase === "playing" && !dictating()}>
            <Button
              class="rounded-(--radius) border border-input px-4 py-2"
              accessibilityLabel="Interrupt reply and listen again"
              onPress={() => { if (canAct()) turn.interrupt(); }}
            >
              <Text class="text-foreground">Interrupt</Text>
            </Button>
          </If>
          <If when={!inactive() && status().phase !== "stopping"}>
            <Button class="rounded-(--radius) border border-input px-4 py-2" accessibilityLabel="Stop voice conversation" onPress={() => turn.cancel()}>
              <Text class="text-foreground">Stop</Text>
            </Button>
          </If>
        </View>
      </If>
    </View>
  );
}
