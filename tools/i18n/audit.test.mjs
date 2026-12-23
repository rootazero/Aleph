import assert from 'node:assert/strict';
import test from 'node:test';
import { scan, additions, checkCalls, auditSources } from './audit.mjs';

const panel = 'interfaces/panel/modules/chat/Chat.tsx';
test('audit_detects_copy', () => {
  const findings = [
    ...scan(panel, `label("重试", "Retry"); <Button>Send</Button>
      <Icon aria-label="关闭" />; console.log("debug");`),
    ...scan('src/tasks/notify.rs', `notify("Job done"); tracing::info!("finished");`),
    ...scan('interfaces/panel/fixtures/Chat.tsx', '<Button>Fixture</Button>'),
    ...scan('src/tasks/tests.rs', 'notify("fixture");'),
  ];
  assert.equal(findings.length, 4);
  assert.deepEqual(findings.map(f => f.domain), ['chat', 'chat', 'chat', 'tasks']);
  assert.ok(findings.every(f => f.path && f.position && f.line && f.fingerprint && f.copy));
});

test('inventory survives line shifts but rejects duplicate and edited copy', () => {
  const button = '<Button>Send</Button>';
  const baseline = scan(panel, button);
  assert.equal(additions(scan(panel, '\n' + button), baseline).length, 0);
  assert.equal(additions(scan(panel, button + button), baseline).length, 1);
  assert.equal(additions(scan(panel, '<Button>Save</Button>'), baseline).length, 1);
});

test('web calls are checked before execution', () => {
  const keys = { 'chat.send': {}, 'chat.message_count': { count: 'integer' } };
  assert.doesNotThrow(() => checkCalls(`const translate = createTranslator(current);
    translate('chat.send'); translate("chat.message_count", {count: 2})`, keys));
  for (const call of [`t('chat.unknown')`, `t('chat.message_count')`, `t('chat.message_count', {count:'2'})`, `t('chat.send', {})`]) {
    assert.throws(() => checkCalls(call, keys), /Invalid translation/);
  }
});

test('audit separates delivery, HTML fallback and production Rust from tests and model input', () => {
  const rows = scan('src/gateway/interfaces/telegram/approval.rs', `
    let message = "⚠️ *Command Approval Required*\\
      for this tool";
    #[cfg(all(test, unix))]
    mod tests {
      notify("Fixture");
    }
    notify("Done");`);
  assert.deepEqual(rows.map(row => row.copy), ['⚠️ *Command Approval Required*for this tool', 'Done']);
  assert.equal(scan('src/gateway/server/connection/web_v1.rs', 'r#"<body><a href="/">Open Panel</a></body>"#').length, 1);
  assert.equal(scan('src/gateway/i18n.rs', `pub fn t() {
    (Msg::TopicGenerationPrompt { conversation }, Locale::En) => format!("Make a title"),
  }`).length, 0);
  assert.equal(scan(panel, 'const x = signal<Result>(null); console.log("hi");').length, 0);
});

test('JSX actions, multiline captions, HTML failures and repeated helper calls', () => {
  const rows = scan(panel, `<Button onPress={() => save()}>Save</Button>
    <Text>
      Connection lost
    </Text>
    <Text>{t("Retry", "重试")}{t("Open", "打开")}</Text>`);
  assert.deepEqual(rows.map(row => row.copy), ['Save', 'Connection lost', 't("Retry", "重试")', 't("Open", "打开")']);
  assert.equal(scan('interfaces/panel/web/host.js', 'document.body.textContent = "Unable to start";').length, 1);
});

test('Shell Unavailable captures static text around dynamic children', () => {
  const rows = scan('interfaces/panel/shell/Shell.tsx', `<Text class="text-foreground">{props.title} is unavailable</Text>
    <Text>Before {name} and {count} after</Text><Text>{props.detail}</Text>`);
  assert.deepEqual(rows.map(row => row.copy), ['is unavailable', 'Before', 'and', 'after']);
});

test('Chat accessibility condition does not classify nested icon attributes as copy', () => {
  const rows = scan(panel, `<PanelAction tone="quiet" icon class={composerToolbarIconClass()}
    accessibilityLabel={chinese() ? "会话操作" : "Conversation actions"}>
    <WorkbenchIcon name="more" color="muted-foreground" />
  </PanelAction>`);
  assert.deepEqual(rows.map(row => row.copy), ['会话操作', 'Conversation actions']);
});

test('Web translator aliases preserve key and argument checks', () => {
  const keys = {'chat.send': {}, 'chat.message_count': {count: 'integer'}};
  const declarations = 'const tr = createTranslator(current); const alias = tr; ';
  assert.throws(() => checkCalls(declarations + 'alias("chat.unknown")', keys), /Invalid translation/);
  assert.throws(() => checkCalls(declarations + 'const next = alias; next("chat.message_count")', keys), /Invalid translation/);
  assert.doesNotThrow(() => checkCalls(declarations + 'alias("chat.send")', keys));
});

test('Web failure diagnostics are marked for manual review', () => {
  const rows = scan('interfaces/panel/web/host.js', 'return failure(HOST_UNAVAILABLE, "Panel export unavailable");');
  assert.equal(rows[0].position, 'mixed-diagnostic');
});

test('nested JSX and continued language choices remain visible', () => {
  const rows = scan(panel, `<If when={safe} else={<Text>Invalid preview</Text>} />;
    const detail = chinese()
      ? "需要重试"
      : "Try again";`);
  assert.deepEqual(rows.map(row => row.copy), ['Invalid preview', '需要重试', 'Try again']);
});

test('same-line JSX locale branches end at their attribute boundary', () => {
  const rows = scan(panel, '<PanelAction accessibilityLabel={chinese() ? "操作" : "Actions"}><WorkbenchIcon name="more" /></PanelAction>');
  assert.deepEqual(rows.map(row => row.copy), ['操作', 'Actions']);
});

test('translator aliases follow lexical bindings through shadowed parameters and blocks', () => {
  const keys = {'chat.send': {}};
  const source = 'const alias = t; function f(alias){ alias(1) }';
  assert.doesNotThrow(() => checkCalls(source, keys));
  assert.doesNotThrow(() => checkCalls(`${source} { const alias = other; alias(2); } alias("chat.send");`, keys));
  assert.throws(() => checkCalls(`${source} function g(){ alias("chat.unknown"); }`, keys), /Invalid translation/);
});

test('assigned translator retains its binding across a shadowing function', () => {
  const source = 'let tr; tr = createTranslator(current); function f(tr) { tr(1); }';
  assert.doesNotThrow(() => checkCalls(source, {}));
  assert.throws(() => checkCalls(`${source} tr("chat.unknown");`, {}), /Invalid translation/);
});

test('render closures see translator assignments after their declaration', () => {
  const keys = { 'chat.send': {} };
  const source = 'let tr; function render(){ tr("chat.unknown") } tr=createTranslator(current); render()';
  assert.throws(() => checkCalls(source, keys), /Invalid translation/);
  assert.doesNotThrow(() => checkCalls(source.replace('chat.unknown', 'chat.send'), keys));
  assert.doesNotThrow(() => checkCalls(source.replace('render(){', 'render(tr){'), keys));
});

test('orphan keys need a production reference, including dynamic wire tokens', () => {
  const keys = {'chat.send':{}, 'chat.orphan':{}, 'notifications.stream_answer':{}, 'errors.terminate.failed':{}};
  const sources = new Map([
    [panel, `<RiskRules name={t("chat.send")} />; // t("chat.orphan")`],
    ['src/gateway/status.rs', `
      #[cfg(test)]
      Mode::Fixture => true,
      use aleph_i18n::notifications::{stream_answer};
      let statuses = [stream_answer];
      #[cfg(test)]
      mod tests {
          chat::orphan();
      }`],
    ['interfaces/panel/i18n/generated.ts', 't("chat.orphan")'],
    ['src/orchestrator/dispatch.rs', 'pub const fn as_static_str(&self) -> &str { match self { Self::Failed => "failed", } }'],
  ]);
  assert.deepEqual(auditSources(keys, sources).orphan, ['chat.orphan']);
  sources.delete('src/orchestrator/dispatch.rs');
  assert.deepEqual(auditSources(keys, sources).orphan, ['chat.orphan', 'errors.terminate.failed']);
});

test('only one copy of each English TUI context label is exempt', () => {
  const path = 'shared/ui_logic/src/transcript/context.rs';
  const source = 'label: format!("Tools ({} schema{})", count, suffix),\nlabel: "Other".into(),';
  const run = text => auditSources({}, new Map([[path, text]]));
  assert.deepEqual(run(source), {findings:[], stale:[], orphan:[], missing:[]});
  assert.deepEqual(run(`${source}\nlabel: "Other".into(),`).findings.map(item => item.copy), ['Other']);
  const changed = run(source.replace('Other', 'Unclassified'));
  assert.deepEqual(changed.findings.map(item => item.copy), ['Unclassified']);
  assert.deepEqual(changed.stale.map(item => item.copy), ['Other']);
});

test('termination wire tokens and translations must match in both directions', () => {
  const keys = {'errors.terminate.failed': {}, 'errors.terminate.retired': {}};
  const sources = new Map([['src/orchestrator/dispatch.rs', `
    pub const fn as_static_str(&self) -> &'static str {
      match self {
        Self::Failed => "failed",
        Self::NewStop { .. } => "new_stop",
      }
    }`], [panel, 't("errors.terminate.retired")']]);
  const result = auditSources(keys, sources);
  assert.deepEqual(result.missing, ['errors.terminate.new_stop']);
  assert.deepEqual(result.orphan, ['errors.terminate.retired']);
});

test('unrelated string literals cannot keep translations alive', () => {
  const keys = {'chat.orphan': {}, 'chat.send': {}, 'chat.retry': {}};
  const sources = new Map([[panel, `
    const id = "chat.orphan";
    sdk.invoke("chat.orphan");
    const text = props.t("chat.send");
    const message = { key: "chat.retry", args: undefined };
  `]]);
  assert.deepEqual(auditSources(keys, sources).orphan, ['chat.orphan']);
});

test('TUI audit checks English-only production strings including resume and cwd', () => {
  for (const file of ['commands', 'directory']) {
    const path = `interfaces/tui/src/tui/${file}.rs`;
    const findings = scan(path, `// 中文注释
      state.add_system_message("上次运行中断");
      return "Cancelled / 已取消".into();
      let ok = "Retry /cwd";
      #[test]
      fn example() { let user = "用户原文"; }`);
    assert.deepEqual(findings.map(f => f.copy), ['上次运行中断', 'Cancelled / 已取消']);
  }
});

test('GatewayGeneral registers only keys passed to error.set as its first argument', () => {
  const keys = {'chat.orphan': {}, 'chat.send': {}, 'chat.retry': {}};
  const sources = new Map([['interfaces/panel/shell/GatewayGeneral.tsx', `
    const data = {key: "chat.orphan"};
    error.set({key: "chat.send"}, {key: "chat.retry"});
  `]]);
  assert.deepEqual(auditSources(keys, sources).orphan, ['chat.orphan', 'chat.retry']);
});
