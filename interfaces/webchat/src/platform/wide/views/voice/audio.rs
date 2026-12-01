//! Wasm audio glue for the immersive voice mode. No business logic here —
//! VAD/splitting/phase decisions live in the pure modules.
//!
//! Capture is a *continuous* PCM tap, not a per-utterance `MediaRecorder`. A
//! `MediaRecorder` can only start capturing at the moment VAD declares speech —
//! by then the first syllable is already gone (RMS must cross the threshold
//! first, then the recorder spins up), which is exactly the "hello -> lo"
//! leading-clip bug. With a continuous tap we keep a rolling pre-roll ring and
//! seed each segment with it, so the onset is always present. Raw PCM is
//! sliceable (webm chunks are not), so the pre-roll is free; the segment is
//! WAV-encoded for the STT round-trip.
//!
//! The tap has two implementations behind one ingest path ([`ingest_pcm`]):
//!
//! 1. **`AudioWorklet` (primary)** — sample copying runs on the audio render
//!    thread; ~4096-sample batches arrive on the main thread as transferable
//!    `Float32Array` messages (zero-copy hand-off, ~12 msgs/s at 48 kHz).
//!    Mirrors FluidVoice's 4096-frame `AVAudioEngine` tap.
//! 2. **`ScriptProcessorNode` (fallback)** — the deprecated main-thread tap,
//!    kept for webviews whose `AudioContext` lacks `audioWorklet`. Same buffer
//!    size, same ingest, strictly worse scheduling (main-thread jank can drop
//!    audio callbacks).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use leptos::task::spawn_local;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::wav;
use crate::context::DashboardState;
use crate::i18n::{t_string, I18nCtx};

/// Pre-roll lead-in retained ahead of every segment so the first syllable is
/// never clipped.
const PREROLL_MS: f32 = shared_ui_logic::voice::CAPTURE_PREROLL_MS as f32;
/// Hard cap on a single utterance so a stuck VAD can't grow an unbounded buffer.
const MAX_SEGMENT_SECS: f32 = 30.0;
/// `ScriptProcessorNode` buffer size (frames). 4096 ≈ 85 ms at 48 kHz — small
/// enough for a tight pre-roll, large enough to avoid callback churn.
const SCRIPT_BUF: u32 = 4096;
const WORKLET_LOAD_TIMEOUT_MS: u32 = 1500;
/// Streaming frames held while the backend stream is still opening (~200 ms
/// each, so ≈5 s). Bounded because a stream that never opens must not grow a
/// buffer forever; the oldest frame is dropped on overflow.
pub(super) const PENDING_FRAME_CAP: usize = 25;

/// Rolling capture state, shared between the audio-thread callback (writer) and
/// the VAD tick (which arms/disarms a segment).
struct Capture {
    preroll: VecDeque<f32>,
    preroll_cap: usize,
    segment: Option<Vec<f32>>,
    max_segment: usize,
    /// Streaming-ASR tap (independent of the batch WAV segment). When `true`,
    /// the audio callback accumulates device-rate samples and, once a chunk is
    /// full, resamples → 16 kHz s16le → base64 and hands it to `on_frame`.
    streaming: bool,
    /// Device-rate mono accumulator flushed once it holds ~200 ms of audio.
    frame_accum: Vec<f32>,
    /// Upward sink for one base64 s16le-16k frame. Single-threaded wasm, so `Rc`
    /// (no `Send`/`Sync`). `None` until `set_frame_sink` is called.
    on_frame: Option<Rc<dyn Fn(String)>>,
    /// Frames produced while `streaming` is on but no sink is installed yet —
    /// i.e. the backend stream is still opening. Drained into the sink the
    /// moment it arrives, so the utterance onset survives an open that outlasts
    /// the pre-roll ring (a cloud TLS handshake or a busy self-hosted server can
    /// take far longer than [`PREROLL_MS`]). Bounded by [`PENDING_FRAME_CAP`].
    pending: VecDeque<String>,
    pending_lost: bool,
}

/// Sample rate every streaming ASR backend is fed at (matches `StreamConfig`).
const STREAM_RATE: usize = 16_000;

/// Downsample device-rate mono PCM to 16 kHz by averaging each output bin's
/// source window. Pure — host-testable, no web_sys.
///
/// The previous nearest-neighbour pick was plain decimation: at 48 kHz it kept
/// 1 sample in 3 with no low-pass, so every component above 8 kHz folded back
/// into the speech band as aliasing noise — worst exactly on the sibilants and
/// fricatives an ASR model leans on. A box average over the same window is a
/// crude but real anti-alias filter for the same single pass and allocation.
///
/// A rate at or below the target passes through untouched (nothing to fold).
pub(crate) fn downsample_to_16k(input: &[f32], sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as usize;
    if input.is_empty() || sr == 0 {
        return Vec::new();
    }
    if sr <= STREAM_RATE {
        return input.to_vec();
    }
    // Floor division, so every bin's window start stays inside `input`.
    let out_len = input.len() * STREAM_RATE / sr;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let start = i * sr / STREAM_RATE;
        // `max(start + 1)` keeps the window non-empty for any ratio; `min` keeps
        // the tail bin inside the slice.
        let end = (((i + 1) * sr / STREAM_RATE).max(start + 1)).min(input.len());
        let window = &input[start..end];
        out.push(window.iter().sum::<f32>() / window.len() as f32);
    }
    out
}

/// Convert mono f32 [-1,1] PCM to little-endian s16 bytes (clamped). Scales by
/// 32768 so the full negative bound is reachable (`-1.0 → -32768`); the positive
/// side saturates at the i16 max (`1.0 → 32767`) via the clamp.
pub(crate) fn f32_to_s16le(pcm: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pcm.len() * 2);
    for &s in pcm {
        let v = (s.clamp(-1.0, 1.0) * 32768.0).round() as i32;
        out.extend_from_slice(&(v.clamp(-32768, 32767) as i16).to_le_bytes());
    }
    out
}

/// The live PCM tap — worklet (audio-thread) or script-processor (fallback).
/// Both feed [`ingest_pcm`]; only wiring and teardown differ.
enum CaptureTap {
    Worklet {
        node: web_sys::AudioWorkletNode,
        _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    },
    Script {
        node: web_sys::ScriptProcessorNode,
        _on_audio: Closure<dyn FnMut(web_sys::AudioProcessingEvent)>,
    },
}

/// Microphone session: one getUserMedia stream feeding two taps — an
/// `AnalyserNode` (RMS level, polled on an interval) and a continuous PCM
/// [`CaptureTap`] (pre-roll ring + the active segment + streaming frames).
pub(crate) struct MicSession {
    tracks: Vec<web_sys::MediaStreamTrack>,
    ctx: web_sys::AudioContext,
    analyser: web_sys::AnalyserNode,
    tap: CaptureTap,
    _source: web_sys::MediaStreamAudioSourceNode,
    track_end_handlers: RefCell<
        Vec<(
            web_sys::MediaStreamTrack,
            Closure<dyn FnMut(web_sys::Event)>,
        )>,
    >,
    rms_buf: RefCell<Vec<u8>>,
    sample_rate: u32,
    cap: Rc<RefCell<Capture>>,
}

/// Why [`MicSession::open`] failed, mapped from the getUserMedia DOMException so
/// the immersive view shows an honest, actionable caption instead of always
/// blaming microphone permission (the old behaviour collapsed every failure —
/// busy device, insecure context, missing hardware — into "grant permission").
#[derive(Clone)]
pub(crate) enum MicError {
    /// `NotAllowedError` / `SecurityError`: the user or OS refused capture.
    Denied,
    /// `NotFoundError` / `OverconstrainedError`: no usable mic device.
    NotFound,
    /// `NotReadableError` / `AbortError`: device present but unreadable (busy,
    /// held by another app).
    NotReadable,
    /// `mediaDevices` / getUserMedia unavailable — non-secure context or a
    /// webview that doesn't expose the API.
    Unsupported,
    /// AudioContext or graph wiring failed.
    AudioContext,
    /// Any other DOMException, carrying its `name: message` verbatim so the
    /// real cause is never hidden.
    Other(String),
    /// The exact input track ended while the immersive session was active.
    DeviceEnded,
}

/// Is the Panel running inside the native desktop shell? The shell injects
/// `data-shell` on `<html>` for every document it loads, including the
/// remote-served Panel: `"aleph-nsh"` from
/// `desktop/nsh-shell/src/panel_bridge.js`.
///
/// Prefer it over runtime globals because it is *our* marker: one writer per
/// host, one spelling. The distinction matters for a mic *denial*: the shell
/// grants the WebView's capture request itself (NSH through the
/// `webview.media` capability), so a denial is an OS-level (macOS TCC)
/// refusal a deep-link can fix. In a plain browser the denial is a
/// *per-origin* browser permission: the macOS Settings pane is the wrong
/// place to send the user (the browser app is already allowed there); they
/// must re-grant the site itself.
pub(crate) fn is_native_shell() -> bool {
    let marker = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
        .and_then(|e| e.get_attribute("data-shell"));
    native_shell_marker(marker.as_deref())
}

/// Whether a `data-shell` value names one of Aleph's desktop hosts.
fn native_shell_marker(data_shell: Option<&str>) -> bool {
    data_shell == Some("aleph-nsh")
}

impl MicError {
    /// Map a getUserMedia rejection (a DOMException) to a variant by `.name`.
    fn from_get_user_media(err: JsValue) -> Self {
        let field = |k: &str| {
            js_sys::Reflect::get(&err, &k.into())
                .ok()
                .and_then(|v| v.as_string())
        };
        match field("name").unwrap_or_default().as_str() {
            "NotAllowedError" | "SecurityError" | "PermissionDeniedError" => Self::Denied,
            "NotFoundError" | "OverconstrainedError" => Self::NotFound,
            "NotReadableError" | "AbortError" | "TrackStartError" => Self::NotReadable,
            "" => Self::Other("getUserMedia rejected without an error name".to_string()),
            other => Self::Other(format!("{other}: {}", field("message").unwrap_or_default())),
        }
    }

    /// Human-facing caption for the immersive view. `native` selects the right
    /// remediation for a denial (OS TCC vs. browser per-site permission).
    pub(crate) fn caption(&self, native: bool, i18n: I18nCtx) -> String {
        match self {
            Self::Denied if native => t_string!(i18n, voice.mic_denied_native).to_string(),
            // Browser: the block is the site permission, not the OS — sending the
            // user to macOS Settings (where the browser is already allowed) is the
            // dead end they reported.
            Self::Denied => t_string!(i18n, voice.mic_denied_browser).to_string(),
            Self::NotFound => t_string!(i18n, voice.mic_not_found).to_string(),
            Self::NotReadable => t_string!(i18n, voice.mic_not_readable).to_string(),
            Self::Unsupported => t_string!(i18n, voice.mic_unsupported).to_string(),
            Self::AudioContext => t_string!(i18n, voice.mic_audio_context).to_string(),
            Self::DeviceEnded => t_string!(i18n, voice.mic_ended).to_string(),
            Self::Other(s) => t_string!(i18n, voice.mic_other, error = s.clone()).to_string(),
        }
    }

    /// macOS deep-link to the Microphone privacy pane — offered only for a
    /// denial *inside the native shell*, where wry auto-grants the webview and
    /// the real gate is OS TCC. In a browser the denial is per-site, so there is
    /// no OS pane to jump to and we return `None`.
    pub(crate) fn settings_url(&self, native: bool) -> Option<&'static str> {
        match self {
            Self::Denied if native => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            }
            _ => None,
        }
    }
}

pub(super) struct CapturedUtterance {
    samples: Vec<f32>,
    sample_rate: u32,
}

impl CapturedUtterance {
    pub fn encode_wav(mut self) -> String {
        // whisper.cpp requires at least one second of samples.
        let min_len = (self.sample_rate as f32 * 1.1) as usize;
        if self.samples.len() < min_len {
            self.samples.resize(min_len, 0.0);
        }
        wav::base64_encode(&wav::encode_wav_mono(&self.samples, self.sample_rate))
    }
}

impl MicSession {
    /// Open the mic with system AEC on (spec decision: system AEC).
    pub(crate) async fn open(current: impl Fn() -> bool) -> Result<Option<Rc<Self>>, MicError> {
        let window = web_sys::window().ok_or(MicError::Unsupported)?;
        // `mediaDevices` is undefined outside a secure context (and in some
        // webviews over plain http) — surface that distinctly from a denial.
        let devices = window
            .navigator()
            .media_devices()
            .map_err(|_| MicError::Unsupported)?;
        let constraints = web_sys::MediaStreamConstraints::new();
        let audio = js_sys::Object::new();
        js_sys::Reflect::set(&audio, &"echoCancellation".into(), &true.into())
            .map_err(|_| MicError::Unsupported)?;
        js_sys::Reflect::set(&audio, &"noiseSuppression".into(), &true.into())
            .map_err(|_| MicError::Unsupported)?;
        constraints.set_audio(&audio.into());
        let promise = devices
            .get_user_media_with_constraints(&constraints)
            .map_err(|_| MicError::Unsupported)?;
        // The getUserMedia promise rejects with a DOMException whose `name`
        // pinpoints the cause — switch on it instead of blaming permission.
        let stream: web_sys::MediaStream = JsFuture::from(promise)
            .await
            .map_err(MicError::from_get_user_media)?
            .dyn_into()
            .map_err(|_| MicError::Unsupported)?;

        if !current() {
            stop_tracks(&stream);
            return Ok(None);
        }
        let ctx = web_sys::AudioContext::new().map_err(|_| {
            stop_tracks(&stream);
            MicError::AudioContext
        })?;
        match Self::connect_capture(&stream, &ctx).await {
            Ok(mic) if current() => Ok(Some(Rc::new(mic))),
            Ok(mic) => {
                mic.close();
                Ok(None)
            }
            Err(error) => {
                stop_tracks(&stream);
                let _ = ctx.close();
                Err(error)
            }
        }
    }

    async fn connect_capture(
        stream: &web_sys::MediaStream,
        ctx: &web_sys::AudioContext,
    ) -> Result<Self, MicError> {
        let sample_rate = ctx.sample_rate() as u32;
        let source = ctx
            .create_media_stream_source(stream)
            .map_err(|_| MicError::AudioContext)?;
        let analyser = ctx.create_analyser().map_err(|_| MicError::AudioContext)?;
        analyser.set_fft_size(1024);
        source
            .connect_with_audio_node(&analyser)
            .map_err(|_| MicError::AudioContext)?;

        let preroll_cap = (sample_rate as f32 * PREROLL_MS / 1000.0) as usize;
        let max_segment = (sample_rate as f32 * MAX_SEGMENT_SECS) as usize;
        let cap = Rc::new(RefCell::new(Capture {
            preroll: VecDeque::with_capacity(preroll_cap + SCRIPT_BUF as usize),
            preroll_cap,
            segment: None,
            max_segment,
            streaming: false,
            frame_accum: Vec::new(),
            on_frame: None,
            pending: VecDeque::new(),
            pending_lost: false,
        }));

        // Flush a streaming frame once the accumulator holds ~200 ms of
        // device-rate audio. Kept ≥ 1 so a degenerate rate can't divide to 0.
        let frame_chunk = (sample_rate / 5).max(1) as usize;

        // Primary: AudioWorklet tap (audio-thread copy, batched hand-off).
        // Any failure — no audioWorklet on the context (older WKWebView),
        // module rejection, node construction — falls back to the deprecated
        // ScriptProcessorNode path, which still works everywhere.
        let tap = match open_worklet_tap(ctx, &source, &cap, sample_rate, frame_chunk).await {
            Ok(tap) => tap,
            Err(e) => {
                web_sys::console::debug_1(
                    &format!("voice capture: AudioWorklet unavailable ({e:?}), using ScriptProcessor fallback").into(),
                );
                open_script_tap(ctx, &source, &cap, sample_rate, frame_chunk)?
            }
        };

        let tracks = stream
            .get_audio_tracks()
            .iter()
            .filter_map(|track| track.dyn_into::<web_sys::MediaStreamTrack>().ok())
            .collect();
        Ok(Self {
            tracks,
            ctx: ctx.clone(),
            analyser,
            tap,
            _source: source,
            track_end_handlers: RefCell::new(Vec::new()),
            rms_buf: RefCell::new(vec![0u8; 1024]),
            sample_rate,
            cap,
        })
    }

    /// Current input level as RMS in 0..1 (time-domain bytes centered at 128).
    pub(crate) fn rms(&self) -> f32 {
        let mut buf = self.rms_buf.borrow_mut();
        self.analyser.get_byte_time_domain_data(&mut buf);
        let sum: f32 = buf
            .iter()
            .map(|&b| {
                let v = (f32::from(b) - 128.0) / 128.0;
                v * v
            })
            .sum();
        (sum / buf.len() as f32).sqrt()
    }

    /// Arm a capture segment, seeded with the pre-roll ring so the utterance
    /// onset (already in the ring by the time VAD fires) is preserved.
    pub(crate) fn start_segment(&self) {
        let mut c = self.cap.borrow_mut();
        let pre: Vec<f32> = c.preroll.iter().copied().collect();
        c.segment = Some(pre);
    }

    pub(crate) fn set_ended_handler(&self, callback: impl Fn() + 'static) -> bool {
        let callback: Rc<dyn Fn()> = Rc::new(callback);
        for track in &self.tracks {
            let notify = Rc::clone(&callback);
            let handler = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
                let notify = Rc::clone(&notify);
                // Teardown owns this closure. Let the JS callback return first.
                spawn_local(async move { notify() });
            });
            if track
                .add_event_listener_with_callback("ended", handler.as_ref().unchecked_ref())
                .is_err()
            {
                return false;
            }
            self.track_end_handlers
                .borrow_mut()
                .push((track.clone(), handler));
            if track.ready_state() == web_sys::MediaStreamTrackState::Ended {
                return false;
            }
        }
        !self.tracks.is_empty()
    }

    pub(crate) fn segment_active(&self) -> bool {
        self.cap.borrow().segment.is_some()
    }

    pub(crate) fn segment_limit_reached(&self) -> bool {
        let capture = self.cap.borrow();
        capture
            .segment
            .as_ref()
            .is_some_and(|segment| segment.len() >= capture.max_segment)
    }

    /// Drop the in-flight segment (VAD decided it was a noise blip).
    pub(crate) fn discard_segment(&self) {
        self.cap.borrow_mut().segment = None;
    }

    /// Freeze the batch clip at the same boundary as the streaming input.
    pub(super) fn take_utterance(&self) -> Option<CapturedUtterance> {
        let samples = self.cap.borrow_mut().segment.take()?;
        (!samples.is_empty()).then_some(CapturedUtterance {
            samples,
            sample_rate: self.sample_rate,
        })
    }

    /// Install the upward sink for streaming s16le-16k base64 frames, then flush
    /// whatever the tap buffered while the backend stream was opening — in
    /// arrival order, ahead of any live frame. Stored as `Rc` (single-threaded
    /// wasm; no `Send`/`Sync`).
    pub(crate) fn set_frame_sink(&self, cb: impl Fn(String) + 'static) {
        let sink: Rc<dyn Fn(String)> = Rc::new(cb);
        // Install and take the backlog under one borrow, then RELEASE it before
        // invoking the sink: the callback spawns an RPC upward and must not
        // re-enter `Capture` while it is mutably borrowed (BorrowMutError guard).
        let held: Vec<String> = {
            let mut c = self.cap.borrow_mut();
            c.on_frame = Some(Rc::clone(&sink));
            c.pending.drain(..).collect()
        };
        for b64 in held {
            sink(b64);
        }
    }

    /// Use the retained segment's exact pre-roll, then accept audio alongside it.
    ///
    /// Called *before* `voice.stream.start` resolves, so frames produced during
    /// the open land in `pending` and are flushed by [`Self::set_frame_sink`].
    /// The caller MUST undo a speculative start with [`Self::stop_streaming`]
    /// when the open reports that streaming is off.
    pub(crate) fn start_streaming(&self) {
        let mut c = self.cap.borrow_mut();
        c.streaming = true;
        c.pending_lost = false;
        let pre = c.segment.clone().unwrap_or_default();
        c.frame_accum = pre;
    }

    /// Stop emitting streaming frames; drop the partial accumulator, the pending
    /// backlog, and the sink.
    ///
    /// Clearing the sink is what keeps "no sink outlives its stream" true: it is
    /// keyed to one `stream_id`, so leaving it installed would send the next
    /// listening period's pre-open frames to a stream that is already closed
    /// (and rob `pending` of them).
    pub(crate) fn stop_streaming(&self) {
        let mut c = self.cap.borrow_mut();
        c.streaming = false;
        c.frame_accum.clear();
        c.pending.clear();
        c.pending_lost = false;
        c.on_frame = None;
    }

    /// Seal at the local utterance boundary, including the fractional last frame.
    pub(super) fn seal_streaming(&self) -> bool {
        seal_capture_stream(&self.cap, self.sample_rate)
    }

    pub(crate) fn close(&self) {
        match &self.tap {
            CaptureTap::Worklet { node, .. } => {
                if let Ok(port) = node.port() {
                    port.set_onmessage(None);
                }
                let _ = node.disconnect();
            }
            CaptureTap::Script { node, .. } => {
                node.set_onaudioprocess(None);
                let _ = node.disconnect();
            }
        }
        let _ = self._source.disconnect();
        // Stop the exact handles returned by getUserMedia. Re-querying the
        // stream during teardown can yield different track objects in WKWebView.
        for (track, handler) in self.track_end_handlers.borrow_mut().drain(..) {
            let _ = track
                .remove_event_listener_with_callback("ended", handler.as_ref().unchecked_ref());
        }
        for track in &self.tracks {
            track.stop();
        }
        let _ = self.ctx.close();
    }
}

fn stop_tracks(stream: &web_sys::MediaStream) {
    let tracks = stream.get_audio_tracks();
    for index in 0..tracks.length() {
        if let Ok(track) = tracks.get(index).dyn_into::<web_sys::MediaStreamTrack>() {
            track.stop();
        }
    }
}

// ---------------------------------------------------------------------------
// Capture taps — shared ingest + the two wiring paths
// ---------------------------------------------------------------------------

/// Feed one batch of device-rate mono samples into the capture state:
/// pre-roll ring, active segment, and (when streaming) fixed ~200 ms frames
/// resampled to 16 kHz s16le for the backend ASR stream. Single ingest shared
/// by both taps so their behavior cannot drift.
fn ingest_pcm(cap: &Rc<RefCell<Capture>>, data: &[f32], sample_rate: u32, frame_chunk: usize) {
    let mut c = cap.borrow_mut();
    let pc = c.preroll_cap;
    for &s in data {
        if c.preroll.len() >= pc {
            c.preroll.pop_front();
        }
        c.preroll.push_back(s);
    }
    let accepted_len = c.segment.as_ref().map_or(0, |segment| {
        shared_ui_logic::voice::bounded_capture_len(segment.len(), data.len(), c.max_segment)
    });
    if let Some(seg) = c.segment.as_mut() {
        seg.extend_from_slice(&data[..accepted_len]);
    }
    if !c.streaming || accepted_len == 0 {
        return;
    }
    c.frame_accum.extend_from_slice(&data[..accepted_len]);
    // Drain whole chunks; draining in a loop is robust to batch sizes larger
    // than one chunk (the worklet delivers ~85 ms batches, but a stalled main
    // thread can queue several).
    let mut frames: Vec<String> = Vec::new();
    while c.frame_accum.len() >= frame_chunk {
        let chunk: Vec<f32> = c.frame_accum.drain(..frame_chunk).collect();
        // Resample device rate → 16 kHz with a box average per output bin, which
        // low-passes as it decimates. Handles non-integer ratios (44100→16000).
        let bytes = f32_to_s16le(&downsample_to_16k(&chunk, sample_rate));
        frames.push(wav::base64_encode(&bytes));
    }
    if frames.is_empty() {
        return;
    }
    // No sink yet = the backend stream is still opening. Hold the frames instead
    // of dropping them on the floor, so the utterance onset survives an open
    // slower than the pre-roll ring. Bounded: oldest goes first.
    let Some(sink) = c.on_frame.clone() else {
        for f in frames {
            if c.pending.len() >= PENDING_FRAME_CAP {
                c.pending.pop_front();
                c.pending_lost = true;
            }
            c.pending.push_back(f);
        }
        return;
    };
    // DROP the borrow before invoking the sink: the callback spawns an RPC
    // upward and must not re-enter `Capture` while it is mutably borrowed
    // (BorrowMutError guard).
    drop(c);
    for b64 in frames {
        sink(b64);
    }
}

/// Detach the stream sink and emit any fractional frame once.
fn seal_capture_stream(cap: &RefCell<Capture>, sample_rate: u32) -> bool {
    let (tail, sink, lost) = {
        let mut capture = cap.borrow_mut();
        if !capture.streaming {
            return false;
        }
        capture.streaming = false;
        let tail = std::mem::take(&mut capture.frame_accum);
        let sink = capture.on_frame.take();
        let lost = std::mem::take(&mut capture.pending_lost)
            || !capture.pending.is_empty()
            || (sink.is_none() && !tail.is_empty());
        capture.pending.clear();
        (tail, sink, lost)
    };
    if let Some(sink) = sink {
        let bytes = f32_to_s16le(&downsample_to_16k(&tail, sample_rate));
        if !bytes.is_empty() {
            sink(wav::base64_encode(&bytes));
        }
    }
    lost
}

// The worklet transfers 4096-sample batches and contributes silence to its output.
const CAPTURE_WORKLET_JS: &str = r"
class AlephCapture extends AudioWorkletProcessor {
  constructor() { super(); this.buf = new Float32Array(4096); this.n = 0; }
  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (ch) {
      let i = 0;
      while (i < ch.length) {
        const take = Math.min(ch.length - i, 4096 - this.n);
        this.buf.set(ch.subarray(i, i + take), this.n);
        this.n += take; i += take;
        if (this.n === 4096) {
          const out = this.buf;
          this.port.postMessage(out, [out.buffer]);
          this.buf = new Float32Array(4096); this.n = 0;
        }
      }
    }
    return true;
  }
}
registerProcessor('aleph-capture', AlephCapture);
";

/// Wire the primary AudioWorklet tap: register the processor module from a
/// blob URL, build the node, pump its port messages into [`ingest_pcm`].
async fn open_worklet_tap(
    ctx: &web_sys::AudioContext,
    source: &web_sys::MediaStreamAudioSourceNode,
    cap: &Rc<RefCell<Capture>>,
    sample_rate: u32,
    frame_chunk: usize,
) -> Result<CaptureTap, JsValue> {
    // audioWorklet is undefined on some older webviews → Err → fallback.
    let worklet = ctx.audio_worklet()?;

    // Processor module via blob URL (no separate asset to serve; works under
    // the panel's `script-src 'self'` CSP because worklet modules are fetched
    // as same-origin blobs... revoked immediately after registration).
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(CAPTURE_WORKLET_JS));
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("application/javascript");
    let blob = web_sys::Blob::new_with_str_sequence_and_options(parts.as_ref(), &bag)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let loaded = match worklet.add_module(&url) {
        Ok(promise) => match futures::future::select(
            JsFuture::from(promise),
            gloo_timers::future::TimeoutFuture::new(WORKLET_LOAD_TIMEOUT_MS),
        )
        .await
        {
            futures::future::Either::Left((result, _)) => result.map(|_| ()),
            futures::future::Either::Right(_) => {
                Err(JsValue::from_str("AudioWorklet module timed out"))
            }
        },
        Err(error) => Err(error),
    };
    let _ = web_sys::Url::revoke_object_url(&url);
    loaded?;

    let node = web_sys::AudioWorkletNode::new(ctx, "aleph-capture")?;
    let cap_w = Rc::clone(cap);
    let on_message = Closure::<dyn FnMut(_)>::new(move |ev: web_sys::MessageEvent| {
        let data = ev.data();
        let Ok(arr) = data.dyn_into::<js_sys::Float32Array>() else {
            return;
        };
        ingest_pcm(&cap_w, &arr.to_vec(), sample_rate, frame_chunk);
    });
    let port = node.port()?;
    // The destination pulls the worklet. Its output contributes silence.
    node.connect_with_audio_node(&ctx.destination())?;
    if let Err(error) = source.connect_with_audio_node(&node) {
        let _ = node.disconnect();
        return Err(error);
    }
    port.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

    Ok(CaptureTap::Worklet {
        node,
        _on_message: on_message,
    })
}

/// Wire the legacy ScriptProcessorNode tap (deprecated API, main-thread
/// callbacks). Only used when [`open_worklet_tap`] fails.
fn open_script_tap(
    ctx: &web_sys::AudioContext,
    source: &web_sys::MediaStreamAudioSourceNode,
    cap: &Rc<RefCell<Capture>>,
    sample_rate: u32,
    frame_chunk: usize,
) -> Result<CaptureTap, MicError> {
    let node = ctx
        .create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(
            SCRIPT_BUF, 1, 1,
        )
        .map_err(|_| MicError::AudioContext)?;
    let cap_w = Rc::clone(cap);
    let on_audio = Closure::<dyn FnMut(_)>::new(move |ev: web_sys::AudioProcessingEvent| {
        let Ok(input) = ev.input_buffer() else { return };
        let Ok(data) = input.get_channel_data(0) else {
            return;
        };
        ingest_pcm(&cap_w, &data, sample_rate, frame_chunk);
    });
    node.set_onaudioprocess(Some(on_audio.as_ref().unchecked_ref()));
    // Tap the source into the processor and pin the processor to the
    // destination so its `onaudioprocess` fires (WebKit/Chrome require a
    // live downstream). The output buffer is left untouched (silent), so
    // routing through the destination causes no mic feedback.
    source
        .connect_with_audio_node(&node)
        .map_err(|_| MicError::AudioContext)?;
    node.connect_with_audio_node(&ctx.destination())
        .map_err(|_| MicError::AudioContext)?;
    Ok(CaptureTap::Script {
        node,
        _on_audio: on_audio,
    })
}

/// Decode a base64 payload (atob) into bytes. `atob` yields a Latin-1 string
/// whose code points are 0..=255 — `c as u8` is exact, unlike iterating the
/// Rust `String`'s UTF-8 bytes (which would split code points ≥ 0x80).
/// `pub(crate)`: shared with the dictation playback path (`voice_playback`).
pub(crate) fn base64_to_bytes(b64: &str) -> Option<Vec<u8>> {
    let bin = web_sys::window()?.atob(b64).ok()?;
    Some(bin.chars().map(|c| c as u8).collect())
}

/// Wrap raw audio bytes in a `blob:` object URL. WKWebView is unreliable playing
/// a large `data:` URL through `<audio>` (the no-sound bug); a blob URL loads
/// reliably. Caller revokes the URL when playback ends.
/// `pub(crate)`: shared with the dictation playback path (`voice_playback`).
pub(crate) fn bytes_to_object_url(bytes: &[u8], mime: &str) -> Option<String> {
    let arr = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
    arr.copy_from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&arr);
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(parts.as_ref(), &bag).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

/// Synthesized audio for one sentence: inline bytes (the common 302 path) or a
/// remote URL fallback.
enum Audio {
    Bytes(Vec<u8>, String),
    Url(String),
}

/// What is currently producing sound. The primary path decodes the TTS bytes
/// into the output graph as a buffer source (audible in WKWebView, and feeds the
/// analyser so the orb pulses to the reply). The element variant is the degraded
/// fallback (no output graph, decode failure, or a remote URL).
enum Playing {
    /// Buffer source on the output context — `stop()` to interrupt.
    Buffer {
        node: web_sys::AudioBufferSourceNode,
        _on_ended: Closure<dyn FnMut()>,
    },
    /// Detached `<audio>` element; `url` is its object URL to revoke on teardown.
    Element {
        el: web_sys::HtmlAudioElement,
        url: Option<String>,
        _on_ended: Closure<dyn FnMut()>,
        _on_playing: Closure<dyn FnMut(web_sys::Event)>,
        _on_error: Closure<dyn FnMut(web_sys::Event)>,
    },
}

impl Playing {
    fn release(self, interrupt: bool) {
        match self {
            Self::Buffer { ref node, .. } => {
                let sched: &web_sys::AudioScheduledSourceNode = node.unchecked_ref();
                sched.set_onended(None);
                if interrupt {
                    let _ = sched.stop();
                }
                let _ = node.disconnect();
            }
            Self::Element {
                ref el, ref url, ..
            } => {
                el.set_onended(None);
                el.set_onplaying(None);
                el.set_onerror(None);
                let _ = el.pause();
                el.set_src("");
                if let Some(url) = url {
                    let _ = web_sys::Url::revoke_object_url(url);
                }
            }
        }
    }
}

/// Output graph for playback: an `AudioContext` whose analyser sits between the
/// playing element and the speakers, so the orb can pulse to the *reply* (the
/// mic hears ~nothing during playback thanks to AEC).
struct OutGraph {
    ctx: web_sys::AudioContext,
    analyser: web_sys::AnalyserNode,
}

/// Sequential TTS sentence player with interrupt support.
pub(crate) struct TtsPlayer {
    queue: Rc<RefCell<VecDeque<String>>>,
    current: Rc<RefCell<Option<Playing>>>,
    /// True once the run is complete AND the splitter flushed — drain means done.
    finalized: Rc<RefCell<bool>>,
    playing: Rc<RefCell<bool>>,
    /// Monotonic run epoch. `stop_all` (barge-in / reset / teardown) bumps it to
    /// invalidate every in-flight synthesize/decode: a continuation captures the
    /// epoch at pump time and aborts when it no longer matches, so an interrupted
    /// run cannot play stale audio, set a stale caption, or wedge the pump for the
    /// run that follows. This is what makes a mid-reply barge-in not corrupt the
    /// next turn.
    epoch: Rc<RefCell<u64>>,
    /// Component callbacks.
    on_first_audio: Rc<dyn Fn()>,
    on_drained: Rc<dyn Fn()>,
    on_sentence: Rc<dyn Fn(String)>,
    started_any: Rc<RefCell<bool>>,
    connection_epoch: u64,
    context_is_current: Box<dyn Fn() -> bool>,
    graph: Option<OutGraph>,
    level_buf: RefCell<Vec<u8>>,
}

impl TtsPlayer {
    pub(crate) fn new(
        connection_epoch: u64,
        context_is_current: impl Fn() -> bool + 'static,
        on_first_audio: impl Fn() + 'static,
        on_drained: impl Fn() + 'static,
        on_sentence: impl Fn(String) + 'static,
    ) -> Rc<Self> {
        // Build the output graph (analyser → destination) once. Constructed
        // within the entry gesture (the overlay mounts from the mic-button tap),
        // so resuming the context here satisfies the autoplay gate — later
        // programmatic playback then flows without a fresh gesture.
        let graph = web_sys::AudioContext::new().ok().and_then(|ctx| {
            let analyser = ctx.create_analyser().ok()?;
            analyser.set_fft_size(1024);
            analyser.connect_with_audio_node(&ctx.destination()).ok()?;
            let _ = ctx.resume();
            Some(OutGraph { ctx, analyser })
        });
        Rc::new(Self {
            queue: Rc::new(RefCell::new(VecDeque::new())),
            current: Rc::new(RefCell::new(None)),
            finalized: Rc::new(RefCell::new(false)),
            playing: Rc::new(RefCell::new(false)),
            epoch: Rc::new(RefCell::new(0)),
            on_first_audio: Rc::new(on_first_audio),
            on_drained: Rc::new(on_drained),
            on_sentence: Rc::new(on_sentence),
            started_any: Rc::new(RefCell::new(false)),
            connection_epoch,
            context_is_current: Box::new(context_is_current),
            graph,
            level_buf: RefCell::new(vec![0u8; 1024]),
        })
    }

    pub(crate) fn reset(&self) {
        self.stop_all();
        *self.finalized.borrow_mut() = false;
        *self.started_any.borrow_mut() = false;
    }

    pub(crate) fn enqueue(self: &Rc<Self>, dash: DashboardState, sentence: String) {
        self.queue.borrow_mut().push_back(sentence);
        self.pump(dash);
    }

    /// Mark that no more sentences will arrive; drain fires when queue empties.
    pub(crate) fn finalize(self: &Rc<Self>, dash: DashboardState) {
        *self.finalized.borrow_mut() = true;
        self.pump(dash);
    }

    pub(crate) fn stop_all(&self) {
        // Bump the epoch first so any synthesize/decode already in flight aborts
        // instead of playing into the run that replaces this one.
        *self.epoch.borrow_mut() += 1;
        self.queue.borrow_mut().clear();
        if let Some(playing) = self.current.borrow_mut().take() {
            playing.release(true);
        }
        *self.playing.borrow_mut() = false;
    }

    /// Full teardown for overlay close: stop playback AND close the output
    /// `AudioContext`. `stop_all` alone leaves `graph.ctx` running, and a running
    /// context keeps Core Audio's IO thread alive — leaking one context per
    /// voice-mode exit is what pinned `coreaudiod` at high CPU after a day of
    /// entering/leaving voice mode. The session's player is single-use (a fresh
    /// one is built on the next overlay mount), so closing here is safe.
    pub(crate) fn close(&self) {
        self.stop_all();
        if let Some(g) = &self.graph {
            let _ = g.ctx.close();
        }
    }

    /// Output level 0..1 from the playback analyser — drives the orb while the
    /// reply is speaking. Zero when no output graph (degraded) or silence.
    pub(crate) fn output_level(&self) -> f32 {
        let Some(g) = &self.graph else { return 0.0 };
        let mut buf = self.level_buf.borrow_mut();
        g.analyser.get_byte_time_domain_data(&mut buf);
        let sum: f32 = buf
            .iter()
            .map(|&b| {
                let v = (f32::from(b) - 128.0) / 128.0;
                v * v
            })
            .sum();
        (sum / buf.len() as f32).sqrt()
    }

    /// Resume the output context. Called at a strong user-activation point (the
    /// mic grant) so the gesture-gated autoplay unlock is already in place before
    /// the first reply's audio arrives — a buffer source only plays on a running
    /// context. Harmless no-op if already running.
    pub(crate) fn resume_output(&self) {
        if let Some(g) = &self.graph {
            let _ = g.ctx.resume();
        }
    }

    fn on_clip_ended(self: &Rc<Self>, dash: DashboardState, epoch: u64) -> Closure<dyn FnMut()> {
        let player = Rc::downgrade(self);
        Closure::new(move || {
            let player = player.clone();
            // Drop the owned closure after its JS callback has returned.
            spawn_local(async move {
                if let Some(player) = player.upgrade() {
                    player.finish_clip(dash, epoch);
                }
            });
        })
    }

    fn finish_clip(self: &Rc<Self>, dash: DashboardState, epoch: u64) {
        if !self.is_current(epoch) || !*self.playing.borrow() {
            return;
        }
        if let Some(clip) = self.current.borrow_mut().take() {
            clip.release(false);
        }
        *self.playing.borrow_mut() = false;
        self.pump(dash);
    }

    fn notify_first_audio(&self) {
        if !*self.started_any.borrow() {
            *self.started_any.borrow_mut() = true;
            (self.on_first_audio)();
        }
    }

    fn is_current(&self, playback_epoch: u64) -> bool {
        *self.epoch.borrow() == playback_epoch && (self.context_is_current)()
    }

    fn pump(self: &Rc<Self>, dash: DashboardState) {
        if *self.playing.borrow() || !(self.context_is_current)() {
            return;
        }
        // Pop in its own statement so the queue borrow is released before the
        // drained callback runs (let-else holds scrutinee temporaries through
        // the else block).
        let next = self.queue.borrow_mut().pop_front();
        let Some(sentence) = next else {
            if *self.finalized.borrow() {
                (self.on_drained)();
            }
            return;
        };
        *self.playing.borrow_mut() = true;
        let my_epoch = {
            let mut epoch = self.epoch.borrow_mut();
            *epoch += 1;
            *epoch
        };
        let this = Rc::clone(self);
        spawn_local(async move {
            // Single attempt — NO same-provider retry. A serial retry only
            // doubles the dead time on a slow chunk (the orb sits at "thinking"
            // twice as long) without improving the odds against a flaky endpoint;
            // openclaw's lesson is provider *fallback*, never a blocking retry.
            // Robustness comes instead from coarser chunking upstream (the
            // splitter merges short sentences → fewer, larger requests).
            if !this.is_current(my_epoch) {
                return;
            }
            let audio = synthesize(&dash, this.connection_epoch, &sentence).await;
            if !this.is_current(my_epoch) {
                return;
            }
            // Captions are independent of playback and remain available on failure.
            (this.on_sentence)(sentence);
            match audio {
                Some(audio) => this.play_then_pump(dash, audio, my_epoch),
                None => {
                    // TTS failed: caption-only for this chunk, keep going (P7).
                    *this.playing.borrow_mut() = false;
                    this.pump(dash);
                }
            }
        });
    }

    /// Play one synthesized clip, then pump the next when it ends.
    ///
    /// Primary path (inline bytes + an output graph): decode the bytes and play
    /// them through the gesture-unlocked output context as a buffer source. This
    /// is the only path reliably audible inside WKWebView — playing an `<audio>`
    /// element is gated by the autoplay policy (the reply arrives long after the
    /// entry gesture), and routing one through `createMediaElementSource` hits a
    /// WebKit silent-bridge bug. A buffer source on a running context is governed
    /// only by the context state, so it just plays — and it still feeds the
    /// analyser, so the orb pulses to the reply.
    ///
    /// Fallbacks (no output graph, decode failure, or a remote URL) play a
    /// detached `<audio>` element; sound there depends on the autoplay policy,
    /// but these paths are rare — the core returns inline bytes.
    fn play_then_pump(self: &Rc<Self>, dash: DashboardState, audio: Audio, my_epoch: u64) {
        match audio {
            Audio::Bytes(bytes, mime) if self.graph.is_some() => {
                let this = Rc::clone(self);
                spawn_local(async move {
                    if !this.play_buffer(dash, &bytes, my_epoch).await {
                        // Decode/setup failed — fall back to an <audio> element.
                        this.play_element(dash, bytes_to_object_url(&bytes, &mime), true, my_epoch);
                    }
                });
            }
            Audio::Bytes(bytes, mime) => {
                self.play_element(dash, bytes_to_object_url(&bytes, &mime), true, my_epoch);
            }
            Audio::Url(u) => self.play_element(dash, Some(u), false, my_epoch),
        }
    }

    /// Decode `bytes` and play them as a buffer source on the output graph.
    /// Returns `true` once playback is armed (the source's `ended` handler pumps
    /// the next clip); `false` if decode/setup failed so the caller can fall
    /// back. Leaves `playing` set on success.
    async fn play_buffer(
        self: &Rc<Self>,
        dash: DashboardState,
        bytes: &[u8],
        my_epoch: u64,
    ) -> bool {
        let Some(g) = self.graph.as_ref() else {
            return false;
        };
        // A context resumed in the entry gesture stays running; re-issuing
        // resume() here is a harmless no-op but covers a missed unlock.
        let _ = g.ctx.resume();
        let array = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
        array.copy_from(bytes);
        // decodeAudioData detaches the ArrayBuffer; `array` is freshly allocated.
        let Ok(promise) = g.ctx.decode_audio_data(&array.buffer()) else {
            return false;
        };
        let buffer = match JsFuture::from(promise).await {
            Ok(v) => match v.dyn_into::<web_sys::AudioBuffer>() {
                Ok(b) => b,
                Err(_) => return false,
            },
            Err(e) => {
                web_sys::console::warn_1(&format!("voice decode failed: {e:?}").into());
                return false;
            }
        };
        // Decode is async. If a barge-in invalidated this run while we decoded,
        // do NOT arm the source — it would play over the next run and clobber
        // `current`. Report handled (true) so the caller skips the element
        // fallback instead of playing the stale clip there.
        if !self.is_current(my_epoch) {
            return true;
        }
        if g.ctx.state() != web_sys::AudioContextState::Running {
            return false;
        }
        let Ok(node) = g.ctx.create_buffer_source() else {
            return false;
        };
        node.set_buffer(Some(&buffer));
        if node.connect_with_audio_node(&g.analyser).is_err() {
            return false;
        }
        let on_ended = self.on_clip_ended(dash, my_epoch);
        let sched: &web_sys::AudioScheduledSourceNode = node.unchecked_ref();
        sched.set_onended(Some(on_ended.as_ref().unchecked_ref()));
        // Start ~50ms ahead instead of "now": a context that was just resume()d
        // can still be ramping its output, and starting a buffer at `currentTime`
        // then drops the leading samples (WKWebView especially) — the reply loses
        // its opening syllables. A small lead-in lets the context settle so the
        // first words are fully audible. 50ms is imperceptible as latency.
        let when = g.ctx.current_time() + 0.05;
        let clip = Playing::Buffer {
            node: node.clone(),
            _on_ended: on_ended,
        };
        if sched.start_with_when(when).is_err() {
            clip.release(false);
            return false;
        }
        *self.current.borrow_mut() = Some(clip);
        self.notify_first_audio();
        true
    }

    /// Degraded fallback: play through a detached `<audio>` element. `src` is the
    /// blob URL (when `revoke`) or a remote URL; `None` means URL creation failed
    /// and we skip to the next clip. `my_epoch` guards every continuation the
    /// same way the buffer path does — a barge-in/reset mid-flight must not let
    /// this clip mutate the run that replaced it.
    fn play_element(
        self: &Rc<Self>,
        dash: DashboardState,
        src: Option<String>,
        revoke: bool,
        my_epoch: u64,
    ) {
        if !self.is_current(my_epoch) {
            if let Some(url) = src.filter(|_| revoke) {
                let _ = web_sys::Url::revoke_object_url(&url);
            }
            return;
        }
        let Some(src) = src else {
            *self.playing.borrow_mut() = false;
            self.pump(dash);
            return;
        };
        let url = revoke.then(|| src.clone());
        let Ok(audio_el) = web_sys::HtmlAudioElement::new_with_src(&src) else {
            if let Some(u) = url {
                let _ = web_sys::Url::revoke_object_url(&u);
            }
            *self.playing.borrow_mut() = false;
            self.pump(dash);
            return;
        };
        let on_ended = self.on_clip_ended(dash, my_epoch);
        let player = Rc::downgrade(self);
        let on_playing = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if let Some(player) = player.upgrade() {
                if player.is_current(my_epoch) {
                    player.notify_first_audio();
                }
            }
        });
        let player = Rc::downgrade(self);
        let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            let player = player.clone();
            spawn_local(async move {
                if let Some(player) = player.upgrade() {
                    player.finish_clip(dash, my_epoch);
                }
            });
        });
        audio_el.set_onended(Some(on_ended.as_ref().unchecked_ref()));
        audio_el.set_onplaying(Some(on_playing.as_ref().unchecked_ref()));
        audio_el.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        let playback = audio_el.play();
        *self.current.borrow_mut() = Some(Playing::Element {
            el: audio_el,
            url,
            _on_ended: on_ended,
            _on_playing: on_playing,
            _on_error: on_error,
        });
        let this = Rc::clone(self);
        match playback {
            Ok(promise) => spawn_local(async move {
                if let Err(error) = JsFuture::from(promise).await {
                    web_sys::console::warn_1(
                        &format!("voice element playback rejected: {error:?}").into(),
                    );
                    this.finish_clip(dash, my_epoch);
                }
            }),
            Err(error) => {
                web_sys::console::warn_1(&format!("voice element play() failed: {error:?}").into());
                self.finish_clip(dash, my_epoch);
            }
        }
    }
}

/// voice.synthesize -> decoded audio. None on failure.
async fn synthesize(dash: &DashboardState, epoch: u64, text: &str) -> Option<Audio> {
    let resp = dash
        .rpc_call_at_epoch(
            epoch,
            "voice.synthesize",
            serde_json::json!({ "text": text }),
        )
        .await
        .ok()?;
    let mime = resp
        .get("mime_type")
        .and_then(|v| v.as_str())
        .unwrap_or("audio/mpeg")
        .to_string();
    if let Some(b64) = resp.get("audio_base64").and_then(|v| v.as_str()) {
        let bytes = base64_to_bytes(b64)?;
        return Some(Audio::Bytes(bytes, mime));
    }
    resp.get("audio_url")
        .and_then(|v| v.as_str())
        .map(|u| Audio::Url(u.to_string()))
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    /// A capture already streaming, with no sink installed — i.e. the state
    /// during a `voice.stream.start` that has not resolved yet.
    fn streaming_capture() -> Rc<RefCell<Capture>> {
        Rc::new(RefCell::new(Capture {
            preroll: VecDeque::new(),
            preroll_cap: (16_000.0 * PREROLL_MS / 1000.0) as usize,
            segment: Some(Vec::new()),
            max_segment: 480_000,
            streaming: true,
            frame_accum: Vec::new(),
            on_frame: None,
            pending: VecDeque::new(),
            pending_lost: false,
        }))
    }

    /// The open-latency hole: before the backlog existed, every frame produced
    /// while the backend stream was opening was computed and thrown away, so a
    /// slow open ate the start of the utterance. The held frames must be exactly
    /// the tail of what a live sink would have seen — same order, no duplicates —
    /// and the backlog must stay bounded when the open never completes.
    #[test]
    fn held_frames_match_what_a_live_sink_would_have_seen() {
        let n = PENDING_FRAME_CAP + 5;
        let frame = 3_200usize; // 200 ms at 16 kHz
        let payload = |i: usize| vec![(i as f32 + 1.0) / 1000.0; frame];

        // Sink installed from the start: record every frame it is handed.
        let live = streaming_capture();
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let seen = Rc::clone(&seen);
            live.borrow_mut().on_frame = Some(Rc::new(move |b64| seen.borrow_mut().push(b64)));
        }
        for i in 0..n {
            ingest_pcm(&live, &payload(i), 16_000, frame);
        }

        // No sink: the same input must land in the backlog.
        let held = streaming_capture();
        for i in 0..n {
            ingest_pcm(&held, &payload(i), 16_000, frame);
        }

        let pending: Vec<String> = held.borrow().pending.iter().cloned().collect();
        let all = seen.borrow();
        assert_eq!(all.len(), n, "one frame per full chunk");
        assert_eq!(pending.len(), PENDING_FRAME_CAP, "backlog stays bounded");
        assert!(
            held.borrow().pending_lost,
            "overflow makes the stream ineligible"
        );
        assert_eq!(
            pending,
            all[all.len() - PENDING_FRAME_CAP..],
            "backlog is the tail of the live sequence, in order"
        );
    }

    #[test]
    fn capture_clamps_wav_and_seals_the_fractional_stream_frame_once() {
        let capture = streaming_capture();
        let delivered = Rc::new(RefCell::new(Vec::new()));
        {
            let mut capture = capture.borrow_mut();
            capture.max_segment = 10;
            capture.segment = Some(vec![0.5; 8]);
            let delivered = Rc::clone(&delivered);
            capture.on_frame = Some(Rc::new(move |frame| delivered.borrow_mut().push(frame)));
        }
        ingest_pcm(&capture, &[0.25; 5], 16_000, 3_200);
        assert_eq!(
            capture.borrow().segment.as_deref().unwrap(),
            &[0.5; 8].into_iter().chain([0.25; 2]).collect::<Vec<_>>()
        );
        assert!(!seal_capture_stream(&capture, 16_000));
        assert!(!seal_capture_stream(&capture, 16_000));
        assert_eq!(
            &*delivered.borrow(),
            &[wav::base64_encode(&f32_to_s16le(&[0.25; 2]))]
        );
    }

    #[test]
    fn nothing_is_held_while_not_streaming() {
        let idle = streaming_capture();
        idle.borrow_mut().streaming = false;
        ingest_pcm(&idle, &vec![0.5f32; 3_200], 16_000, 3_200);
        assert!(idle.borrow().pending.is_empty());
        // The pre-roll ring keeps filling regardless — that is what seeds the
        // segment and the streaming tap when either one arms.
        assert!(!idle.borrow().preroll.is_empty());
    }

    #[test]
    fn downsample_48k_produces_one_third_the_samples() {
        // 200 ms at 48 kHz → 200 ms at 16 kHz.
        let input = vec![0.5f32; 9600];
        let out = downsample_to_16k(&input, 48_000);
        assert_eq!(out.len(), 3200);
        assert!(out.iter().all(|s| (*s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn downsample_44k1_handles_the_non_integer_ratio() {
        // 200 ms at 44.1 kHz → 200 ms at 16 kHz, no panic on the ragged windows.
        let input = vec![0.25f32; 8820];
        assert_eq!(downsample_to_16k(&input, 44_100).len(), 3200);
    }

    #[test]
    fn downsample_attenuates_content_above_the_new_nyquist() {
        // A full-scale alternating signal is the worst case: it sits at the
        // source Nyquist, far above 8 kHz, so it MUST NOT survive at full
        // amplitude. Nearest-neighbour decimation just picked the first sample of
        // each window and reproduced it at ±1.0 — that is the aliasing.
        let input = [1.0f32, -1.0, 1.0, -1.0, 1.0, -1.0];

        // Even ratio (32k → 16k): each 2-sample window cancels exactly.
        let even = downsample_to_16k(&input, 32_000);
        assert_eq!(even.len(), 3);
        assert!(even.iter().all(|s| s.abs() < 1e-6), "got {even:?}");

        // Ragged ratio (48k → 16k): 3-sample windows leave a 1/3 residue, still
        // a 9.5 dB cut versus the ±1.0 a nearest-neighbour pick returned.
        let odd = downsample_to_16k(&input, 48_000);
        assert_eq!(odd.len(), 2);
        assert!(
            odd.iter().all(|s| s.abs() <= 1.0 / 3.0 + 1e-6),
            "got {odd:?}"
        );
    }

    #[test]
    fn downsample_preserves_a_constant_signal() {
        // The mirror property: averaging must not attenuate in-band content.
        let out = downsample_to_16k(&[0.4f32; 12], 48_000);
        assert!(out.iter().all(|s| (*s - 0.4).abs() < 1e-6), "got {out:?}");
    }

    #[test]
    fn downsample_passes_through_at_or_below_target_rate() {
        let input = [0.1f32, 0.2, 0.3];
        assert_eq!(downsample_to_16k(&input, 16_000), input.to_vec());
        assert_eq!(downsample_to_16k(&input, 8_000), input.to_vec());
    }

    #[test]
    fn downsample_degenerate_inputs_are_empty_not_panics() {
        assert!(downsample_to_16k(&[], 48_000).is_empty());
        assert!(downsample_to_16k(&[0.1], 0).is_empty());
        // Fewer samples than one output bin → floor(1 * 16000 / 48000) == 0.
        assert!(downsample_to_16k(&[0.1], 48_000).is_empty());
    }

    #[test]
    fn f32_to_s16le_clamps_and_scales() {
        let pcm = [0.0f32, 1.0, -1.0, 2.0, -2.0];
        let bytes = f32_to_s16le(&pcm);
        assert_eq!(bytes.len(), pcm.len() * 2);
        // 0.0 → 0
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 0);
        // 1.0 → 32767 (clamped), -1.0 → -32768, 2.0 → clamped 32767
        assert_eq!(i16::from_le_bytes([bytes[2], bytes[3]]), 32767);
        assert_eq!(i16::from_le_bytes([bytes[4], bytes[5]]), -32768);
        assert_eq!(i16::from_le_bytes([bytes[6], bytes[7]]), 32767);
    }
}

#[cfg(test)]
mod shell_marker_tests {
    use super::native_shell_marker;

    #[test]
    fn nsh_marker_is_native() {
        assert!(native_shell_marker(Some("aleph-nsh")));
    }

    #[test]
    fn missing_or_foreign_marker_is_not_native() {
        assert!(!native_shell_marker(None));
        assert!(!native_shell_marker(Some("other")));
    }
}
