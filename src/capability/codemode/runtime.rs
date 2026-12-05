use rquickjs::{function::Func, Context, Ctx, Error, Function, Promise, Runtime};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    io::{self, Write},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc as async_mpsc, oneshot, Semaphore};

const MAX_BYTES: usize = 64 * 1024;
const MAX_CALLS: usize = 32;
const MAX_HEAP: usize = 32 * 1024 * 1024;
const MAX_STACK: usize = 512 * 1024;
const MAX_DURATION: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    Busy,
    InputTooLarge,
    OutputTooLarge,
    CallLimit,
    Cancelled,
    Deadline,
    Vm(String),
    HostDisconnected,
    Spawn(String),
}

#[derive(Debug)]
pub enum HostOperation {
    Describe { id: Option<String> },
    Call { capability_id: String, input: Value },
    Emit { value: Value },
}

#[derive(Debug)]
pub enum HostReply {
    Value(Value),
    Error { kind: String, message: String },
}

#[derive(Debug)]
pub struct HostRequest {
    pub operation: HostOperation,
    // The original turn replies to this request; Emit does not require a reply.
    pub reply: Option<HostResponder>,
}

#[derive(Debug)]
pub struct HostResponder {
    sender: SyncSender<HostReply>,
    vm: thread::Thread,
}

impl HostResponder {
    pub fn send(self, reply: HostReply) -> Result<(), mpsc::SendError<HostReply>> {
        self.sender.send(reply)?;
        self.vm.unpark();
        Ok(())
    }
}

pub struct CodeModeSession {
    pub requests: async_mpsc::Receiver<HostRequest>,
    pub result: oneshot::Receiver<Result<Vec<Value>, RuntimeError>>,
}

#[derive(Clone)]
pub struct CodeModeRuntime {
    slots: Arc<Semaphore>,
}

impl Default for CodeModeRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl CodeModeRuntime {
    pub fn new() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(2)),
        }
    }

    pub fn start(
        &self,
        script: String,
        cancelled: Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<CodeModeSession, RuntimeError> {
        if script.len() > MAX_BYTES {
            return Err(RuntimeError::InputTooLarge);
        }
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| RuntimeError::Busy)?;
        let (requests, receiver) = async_mpsc::channel(4);
        let (result, completion) = oneshot::channel();
        let deadline = deadline.min(Instant::now() + MAX_DURATION);
        thread::Builder::new()
            .name("codemode-quickjs".into())
            .spawn(move || {
                let _permit = permit;
                let outcome = run(script, cancelled, deadline, requests);
                let _ = result.send(outcome);
            })
            .map_err(|err| RuntimeError::Spawn(err.to_string()))?;
        Ok(CodeModeSession {
            requests: receiver,
            result: completion,
        })
    }
}

struct VmState {
    requests: async_mpsc::Sender<HostRequest>,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
    calls: usize,
    output_bytes: usize,
    outputs: Vec<Value>,
    failure: Option<RuntimeError>,
}

impl VmState {
    fn stop_reason(&self) -> Option<RuntimeError> {
        if self.cancelled.load(Ordering::Relaxed) {
            Some(RuntimeError::Cancelled)
        } else if Instant::now() >= self.deadline {
            Some(RuntimeError::Deadline)
        } else {
            None
        }
    }

    fn fail(&mut self, reason: RuntimeError) -> Error {
        self.failure = Some(reason);
        Error::new_from_js_message("host", "JavaScript", "code mode limit or host error")
    }

    fn send(
        &mut self,
        operation: HostOperation,
        reply: Option<HostResponder>,
    ) -> rquickjs::Result<()> {
        let mut request = HostRequest { operation, reply };
        loop {
            if let Some(reason) = self.stop_reason() {
                return Err(self.fail(reason));
            }
            match self.requests.try_send(request) {
                Ok(()) => return Ok(()),
                Err(async_mpsc::error::TrySendError::Closed(_)) => {
                    return Err(self.fail(RuntimeError::HostDisconnected));
                }
                Err(async_mpsc::error::TrySendError::Full(pending)) => {
                    request = pending;
                    thread::sleep(POLL_INTERVAL);
                }
            }
        }
    }
}

struct PendingReply<'js> {
    receiver: Receiver<HostReply>,
    resolve: Function<'js>,
    reject: Function<'js>,
    is_call: bool,
}

fn enqueue<'js>(
    ctx: &Ctx<'js>,
    state: &mut VmState,
    pending: &mut Vec<PendingReply<'js>>,
    operation: HostOperation,
) -> rquickjs::Result<Promise<'js>> {
    if state.calls >= MAX_CALLS {
        return Err(state.fail(RuntimeError::CallLimit));
    }
    state.calls += 1;
    let is_call = matches!(operation, HostOperation::Call { .. });
    let (promise, resolve, reject) = Promise::new(ctx)?;
    let (reply, receiver) = mpsc::sync_channel(1);
    state.send(
        operation,
        Some(HostResponder {
            sender: reply,
            vm: thread::current(),
        }),
    )?;
    pending.push(PendingReply {
        receiver,
        resolve,
        reject,
        is_call,
    });
    Ok(promise)
}

fn settle_replies(
    state: &mut VmState,
    pending: &mut Vec<PendingReply<'_>>,
) -> rquickjs::Result<bool> {
    let mut settled = false;
    let mut index = 0;
    while index < pending.len() {
        let reply = match pending[index].receiver.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => {
                index += 1;
                continue;
            }
            Err(TryRecvError::Disconnected) => {
                return Err(state.fail(RuntimeError::HostDisconnected));
            }
        };
        let PendingReply {
            resolve,
            reject,
            is_call,
            ..
        } = pending.remove(index);
        let value = match reply {
            HostReply::Value(output) if is_call => json!({"ok": true, "output": output}),
            HostReply::Value(output) => output,
            HostReply::Error { kind, message } if is_call => {
                json!({"ok": false, "error": {"kind": kind, "message": message}})
            }
            HostReply::Error { kind, message } => {
                reject.call::<_, ()>((format!("{kind}: {message}"),))?;
                settled = true;
                continue;
            }
        };
        let text = serialize_reply(&value).map_err(|reason| state.fail(reason))?;
        resolve.call::<_, ()>((text,))?;
        settled = true;
    }
    Ok(settled)
}

fn serialize_reply(value: &Value) -> Result<String, RuntimeError> {
    struct Limited(Vec<u8>);
    impl Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.len() + bytes.len() > MAX_BYTES {
                return Err(io::Error::other("serialized reply exceeds 64 KiB"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut buffer = Limited(Vec::new());
    serde_json::to_writer(&mut buffer, value).map_err(|_| RuntimeError::OutputTooLarge)?;
    String::from_utf8(buffer.0).map_err(|err| RuntimeError::Vm(err.to_string()))
}

fn vm_error(ctx: &Ctx<'_>, err: Error) -> RuntimeError {
    if matches!(err, Error::Exception) {
        let exception = ctx.catch();
        let message = exception
            .as_object()
            .and_then(|object| object.get::<_, String>("message").ok())
            .unwrap_or_else(|| format!("{exception:?}"));
        RuntimeError::Vm(message)
    } else {
        RuntimeError::Vm(err.to_string())
    }
}

fn run(
    script: String,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
    requests: async_mpsc::Sender<HostRequest>,
) -> Result<Vec<Value>, RuntimeError> {
    let runtime = Runtime::new().map_err(|err| RuntimeError::Vm(err.to_string()))?;
    runtime.set_memory_limit(MAX_HEAP);
    runtime.set_max_stack_size(MAX_STACK);
    let stop = cancelled.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        stop.load(Ordering::Relaxed) || Instant::now() >= deadline
    })));
    let context = Context::full(&runtime).map_err(|err| RuntimeError::Vm(err.to_string()))?;
    let state = Rc::new(RefCell::new(VmState {
        requests,
        cancelled,
        deadline,
        calls: 0,
        output_bytes: 0,
        outputs: Vec::new(),
        failure: None,
    }));
    context.with(|ctx| run_in_context(ctx, &state, &script))
}

fn run_in_context<'js>(
    ctx: Ctx<'js>,
    state: &Rc<RefCell<VmState>>,
    script: &str,
) -> Result<Vec<Value>, RuntimeError> {
    let pending = Rc::new(RefCell::new(Vec::new()));
    let outcome = (|| -> rquickjs::Result<()> {
        let describe_state = state.clone();
        let describe_pending = pending.clone();
        ctx.globals().set(
            "__describe",
            Func::from(move |ctx: Ctx<'js>, id: Option<String>| {
                let mut state = describe_state.borrow_mut();
                if id.as_ref().is_some_and(|id| id.len() > MAX_BYTES) {
                    return Err(state.fail(RuntimeError::InputTooLarge));
                }
                enqueue(
                    &ctx,
                    &mut state,
                    &mut describe_pending.borrow_mut(),
                    HostOperation::Describe { id },
                )
            }),
        )?;
        let call_state = state.clone();
        let call_pending = pending.clone();
        ctx.globals().set(
            "__call",
            Func::from(move |ctx: Ctx<'js>, id: String, input: String| {
                let mut state = call_state.borrow_mut();
                if id.len() > MAX_BYTES || input.len() > MAX_BYTES {
                    return Err(state.fail(RuntimeError::InputTooLarge));
                }
                let input: Value = serde_json::from_str(&input).map_err(|err| {
                    Error::new_from_js_message("JavaScript", "JSON", err.to_string())
                })?;
                enqueue(
                    &ctx,
                    &mut state,
                    &mut call_pending.borrow_mut(),
                    HostOperation::Call {
                        capability_id: id,
                        input,
                    },
                )
            }),
        )?;
        let emit_state = state.clone();
        ctx.globals().set(
            "__emit",
            Func::from(move |text: String| -> rquickjs::Result<()> {
                let mut state = emit_state.borrow_mut();
                if text.len() > MAX_BYTES {
                    return Err(state.fail(RuntimeError::OutputTooLarge));
                }
                let value: Value = serde_json::from_str(&text).map_err(|err| {
                    Error::new_from_js_message("JavaScript", "JSON", err.to_string())
                })?;
                let bytes = text.len();
                if state.output_bytes + bytes > MAX_BYTES {
                    return Err(state.fail(RuntimeError::OutputTooLarge));
                }
                state.output_bytes += bytes;
                state.send(
                    HostOperation::Emit {
                        value: value.clone(),
                    },
                    None,
                )?;
                state.outputs.push(value);
                Ok(())
            }),
        )?;
        ctx.eval::<(), _>(
            r#"
                const __json = value => JSON.stringify(value, (_, item) => {
                    if (item === undefined || typeof item === 'function' ||
                        typeof item === 'symbol' || typeof item === 'bigint' ||
                        (typeof item === 'number' && !Number.isFinite(item))) {
                        throw new TypeError('value must be JSON');
                    }
                    return item;
                });
                globalThis.describe = id => __describe(id).then(JSON.parse);
                globalThis.call = (id, input) => __call(id, __json(input)).then(JSON.parse);
                globalThis.emit = value => __emit(__json(value));
            "#,
        )?;
        let promise: Promise<'_> = ctx.eval(format!("(async () => {{\n{script}\n}})()"))?;
        loop {
            let stopped = state.borrow().stop_reason();
            if let Some(reason) = stopped {
                return Err(state.borrow_mut().fail(reason));
            }
            match promise.finish::<()>() {
                Err(Error::WouldBlock) if !pending.borrow().is_empty() => {
                    if !settle_replies(&mut state.borrow_mut(), &mut pending.borrow_mut())? {
                        thread::park_timeout(POLL_INTERVAL);
                    }
                }
                result => return result,
            }
        }
    })();
    pending.borrow_mut().clear();
    let mut state = state.borrow_mut();
    if let Some(reason) = state.failure.take().or_else(|| state.stop_reason()) {
        return Err(reason);
    }
    outcome.map_err(|err| vm_error(&ctx, err))?;
    Ok(std::mem::take(&mut state.outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(script: &str) -> CodeModeSession {
        CodeModeRuntime::new()
            .start(
                script.to_owned(),
                Arc::new(AtomicBool::new(false)),
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap()
    }

    fn finish(mut session: CodeModeSession) -> Result<Vec<Value>, RuntimeError> {
        while let Some(request) = session.requests.blocking_recv() {
            match request.operation {
                HostOperation::Describe { .. } => request
                    .reply
                    .unwrap()
                    .send(HostReply::Value(json!({"tools": []})))
                    .unwrap(),
                HostOperation::Call { .. } => request
                    .reply
                    .unwrap()
                    .send(HostReply::Value(json!({"done": true})))
                    .unwrap(),
                HostOperation::Emit { .. } => {}
            }
        }
        session.result.blocking_recv().unwrap()
    }

    #[test]
    fn isolated_globals_and_no_ambient_bindings() {
        assert_eq!(
            finish(start(
                "emit([typeof process, typeof require, typeof fetch, typeof WebAssembly, typeof Deno, typeof Bun, typeof module, typeof importScripts]); globalThis.marker = 1;"
            )),
            Ok(vec![json!([
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined"
            ])])
        );
        assert_eq!(
            finish(start("emit(typeof marker)")),
            Ok(vec![json!("undefined")])
        );
        assert!(matches!(
            finish(start("await import('fs')")),
            Err(RuntimeError::Vm(_))
        ));
    }

    #[test]
    fn heap_stack_deadline_and_cancellation() {
        assert!(matches!(
            finish(start("new Uint8Array(64 * 1024 * 1024)")),
            Err(RuntimeError::Vm(_))
        ));
        assert!(matches!(
            finish(start("function recurse() { return recurse(); } recurse();")),
            Err(RuntimeError::Vm(_))
        ));
        let runtime = CodeModeRuntime::new();
        let timed = runtime
            .start(
                "while(true) {}".into(),
                Arc::new(AtomicBool::new(false)),
                Instant::now() + Duration::from_millis(40),
            )
            .unwrap();
        assert_eq!(finish(timed), Err(RuntimeError::Deadline));
        let cancelled = Arc::new(AtomicBool::new(false));
        let session = runtime
            .start(
                "while(true) {}".into(),
                cancelled.clone(),
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(finish(session), Err(RuntimeError::Cancelled));
    }

    #[test]
    fn independent_calls_reach_host_before_either_reply() {
        let mut session = start(
            "const out = await Promise.all([call('left', {}), call('right', {})]); emit(out);",
        );
        let left = session.requests.blocking_recv().unwrap();
        let right = session.requests.blocking_recv().unwrap();
        assert!(
            matches!(left.operation, HostOperation::Call { ref capability_id, .. } if capability_id == "left")
        );
        assert!(
            matches!(right.operation, HostOperation::Call { ref capability_id, .. } if capability_id == "right")
        );
        right
            .reply
            .unwrap()
            .send(HostReply::Value(json!(2)))
            .unwrap();
        left.reply
            .unwrap()
            .send(HostReply::Value(json!(1)))
            .unwrap();
        assert!(matches!(
            session.requests.blocking_recv().unwrap().operation,
            HostOperation::Emit { .. }
        ));
        assert_eq!(
            session.result.blocking_recv().unwrap().unwrap(),
            vec![json!([
                {"ok": true, "output": 1}, {"ok": true, "output": 2}
            ])]
        );
    }

    #[test]
    fn call_limit_and_host_reply_shape() {
        assert_eq!(
            finish(start("const x = await call('allowed', {x: 1}); emit(x);")),
            Ok(vec![json!({"ok":true,"output":{"done":true}})])
        );
        assert_eq!(
            finish(start(
                "for (let n = 0; n < 33; n++) await call('allowed', {});"
            )),
            Err(RuntimeError::CallLimit)
        );
        let mut session = start("emit(await call('denied', {}))");
        let request = session.requests.blocking_recv().unwrap();
        request
            .reply
            .unwrap()
            .send(HostReply::Error {
                kind: "denied".into(),
                message: "not allowed".into(),
            })
            .unwrap();
        assert_eq!(
            finish(session),
            Ok(vec![
                json!({"ok":false,"error":{"kind":"denied","message":"not allowed"}})
            ])
        );
    }

    #[test]
    fn serialized_byte_limits_and_busy_slots() {
        let runtime = CodeModeRuntime::new();
        assert!(matches!(
            runtime.start(
                "x".repeat(MAX_BYTES + 1),
                Arc::new(AtomicBool::new(false)),
                Instant::now() + MAX_DURATION
            ),
            Err(RuntimeError::InputTooLarge)
        ));
        assert_eq!(
            finish(start("emit('x'.repeat(65535))")),
            Err(RuntimeError::OutputTooLarge)
        );
        assert_eq!(
            finish(start("emit('x'.repeat(32000)); emit('x'.repeat(34000))")),
            Err(RuntimeError::OutputTooLarge)
        );
        assert_eq!(
            finish(start("emit('\\n'.repeat(32768))")),
            Err(RuntimeError::OutputTooLarge)
        );
        assert_eq!(
            finish(start("emit('é'.repeat(32768))")),
            Err(RuntimeError::OutputTooLarge)
        );
        assert_eq!(
            finish(start("emit('🦀'.repeat(16384))")),
            Err(RuntimeError::OutputTooLarge)
        );
        assert_eq!(
            finish(start("emit('x'.repeat(65534))")),
            Ok(vec![json!("x".repeat(65534))])
        );
        let mut session = start("emit(await describe())");
        let request = session.requests.blocking_recv().unwrap();
        request
            .reply
            .unwrap()
            .send(HostReply::Value(json!({"x":"é".repeat(32768)})))
            .unwrap();
        assert_eq!(finish(session), Err(RuntimeError::OutputTooLarge));
        let cancel = Arc::new(AtomicBool::new(false));
        let first = runtime
            .start(
                "while(true) {}".into(),
                cancel.clone(),
                Instant::now() + MAX_DURATION,
            )
            .unwrap();
        let second = runtime
            .start(
                "while(true) {}".into(),
                cancel.clone(),
                Instant::now() + MAX_DURATION,
            )
            .unwrap();
        assert!(matches!(
            runtime.start(
                "emit(1)".into(),
                cancel.clone(),
                Instant::now() + MAX_DURATION
            ),
            Err(RuntimeError::Busy)
        ));
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(finish(first), Err(RuntimeError::Cancelled));
        assert_eq!(finish(second), Err(RuntimeError::Cancelled));
    }

    #[test]
    fn host_calls_resume_on_the_original_session_and_reject_non_json() {
        let mut session =
            start("emit(await describe('allowed')); emit(await call('allowed', {x: 1}));");
        let request = session.requests.blocking_recv().unwrap();
        assert!(
            matches!(request.operation, HostOperation::Describe { id: Some(ref id) } if id == "allowed")
        );
        request
            .reply
            .unwrap()
            .send(HostReply::Value(json!(["allowed"])))
            .unwrap();
        let request = session.requests.blocking_recv().unwrap();
        assert!(matches!(request.operation, HostOperation::Emit { .. }));
        let request = session.requests.blocking_recv().unwrap();
        assert!(
            matches!(request.operation, HostOperation::Call { ref capability_id, .. } if capability_id == "allowed")
        );
        request
            .reply
            .unwrap()
            .send(HostReply::Value(json!(42)))
            .unwrap();
        assert_eq!(
            finish(session),
            Ok(vec![json!(["allowed"]), json!({"ok":true,"output":42})])
        );
        assert!(matches!(
            finish(start("emit({bad: undefined})")),
            Err(RuntimeError::Vm(_))
        ));
        assert!(matches!(
            finish(start("emit(NaN)")),
            Err(RuntimeError::Vm(_))
        ));
    }
}
