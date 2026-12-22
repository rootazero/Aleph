import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import ts from 'typescript';
import { readCatalog } from './catalog.mjs';

const excluded = /(?:^|\/)(?:archives?|vendor|third_party|out-[^/]+|generated|tests?|fixtures?|examples?|mocks?|benches|nsh-spike|tui|cli)(?:\/|\.)|(?:\.test|\.spec|\.generated|_tests?|_fixtures?|Fixture)\.|\/generated\./i;
const literal = /"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`/g;
const visible = text => /\p{L}/u.test(text.replace(/\$?\{[^{}]*\}|\\[nrt]/g, '')) && !/^(?:https?:.*|[\w-]+[.:/][\w./-]+$|[a-z]+_[\w_]+$|Aleph(?: Panel)?)$/.test(text);

function domainOf(path) {
  if (/web_v1|panel_entry|\/web\/|^desktop\//.test(path)) return 'host';
  if (/^src\/tasks\//.test(path)) return 'tasks';
  if (/^src\/gateway\/i18n/.test(path)) return 'gateway';
  if (/channel|gateway\/interfaces|reply_emitter|inbound_router|telecom|resume_coordinator|clarification/i.test(path)) return 'channels';
  if (/gateway\/(surface|execution_engine)/.test(path)) return 'notifications';
  const name = path.split('/').pop();
  if (/Provider|Generation|Rerank|GatewaySearch|Model/.test(name)) return 'providers';
  if (/Policy|Policies|Security|Permission|Approval/.test(name)) return 'approval';
  if (/Project|Team|Workspace/.test(name)) return 'workspace';
  if (/Plugin|Extension|Mcp|Skill/.test(name)) return 'extensions';
  if (/Usage|Metrics/.test(name)) return 'usage';
  return /chat|sidebar/i.test(path) ? 'chat' : /agent/i.test(name) ? 'agents'
    : /memory|nebula/i.test(name) ? 'memory' : /setting|prefs/i.test(path) ? 'settings'
    : /dashboard|overview/i.test(name) ? 'dashboard' : /browser|viewer/i.test(path) ? 'browser'
    : /approval|safety/i.test(path) ? 'approval' : /heartbeat|cron|schedule/i.test(path) ? 'tasks'
    : /canvas/i.test(path) ? 'canvas' : /\/ui\//.test(path) ? 'common' : 'shell';
}

// Record literal positions inside language choices, never their JSX siblings.
function localeLiterals(path, source) {
  const positions = new Set();
  if (!/\.[cm]?[jt]sx?$/.test(path)) return positions;
  const file = ts.createSourceFile(path, source, ts.ScriptTarget.Latest);
  function visit(node, inChoice) {
    if (ts.isJsxAttribute(node) && /^(class|style|key|id|name|color)$/.test(node.name.getText(file))) return;
    if (ts.isConditionalExpression(node)) {
      const locale = /chinese|isZh|\bzh\b|\bzhHans\b/i.test(node.condition.getText(file));
      visit(node.whenTrue, inChoice || locale);
      visit(node.whenFalse, inChoice || locale);
      return;
    }
    if (inChoice && (ts.isStringLiteralLike(node) || ts.isTemplateExpression(node))) {
      positions.add(node.getStart(file));
    }
    ts.forEachChild(node, child => visit(child, inChoice));
  }
  visit(file, false);
  return positions;
}

export function scan(path, source) {
  if (excluded.test(path)) return [];
  if (/^#!\[cfg\(test\)\]/m.test(source) || /\/resource_matrix\.rs$/.test(path)) return [];
  const rust = path.endsWith('.rs');
  const domain = domainOf(path);
  const results = [];
  const normalized = source.replaceAll('\r\n', '\n');
  const lines = normalized.split('\n');
  const choices = localeLiterals(path, normalized);
  let nextLine = 0;
  let tests = null;
  let catalog = false;
  let prompt = false;
  let continuation = 0;
  let previous = '';
  let comment = false;
  for (const [index, raw] of lines.entries()) {
    const lineStart = nextLine + raw.search(/\S/);
    nextLine += raw.length + 1;
    if (index < continuation) continue;
    let line = raw.trim();
    if (rust) {
      continuation = index + 1;
      while (line.endsWith('\\') && continuation < lines.length) line = line.slice(0,-1) + lines[continuation++].trim();
      if (path === 'src/gateway/i18n.rs' && /^(?:pub )?fn /.test(line)) catalog = /^pub fn (?:t|render_loop_halt)\(/.test(line);
      if (line.includes('Msg::')) prompt = line.includes('Msg::TopicGenerationPrompt');
    }
    if (comment || line.startsWith('/*')) { comment = !line.includes('*/'); continue; }
    if (!line || line.startsWith('//')) continue;
    if (rust && tests === null && /^#\[(?:cfg\((?:all\()?test\b.*\)|cfg\(feature = "panel-tab-spike"\)|(?:\w+::)?test)\]/.test(line)) tests = raw.search(/\S/);
    if (tests !== null) {
      if (raw.search(/\S/) === tests && (line === '}' || line.endsWith(';') || line.endsWith('}'))) tests = null;
      continue;
    }
    const found = (position, copy, offset) => {
      if (!visible(copy)) return;
      const fingerprint = createHash('sha256').update(JSON.stringify([path, position, copy])).digest('hex').slice(0, 24);
      results.push({path, line:index + 1, column:raw.search(/\S/) + offset + 1, position, domain, copy, fingerprint});
    };
    const prefix = previous + ' ';
    if (!rust && /^<(?:Text|Button|Heading|Label)\b[^>]*>$/.test(previous) && /^[\p{L}][^{}<>]*$/u.test(line)) found('element', line, 0);
    previous = line;
    if (/^(?:(?:tracing|log)::)?(?:debug|trace|error|warn|info|println|eprintln|assert\w*)!\(|^console\./.test(line)) continue;
    const consumed = [];
    if (!rust) {
      for (const m of line.matchAll(/\b(?:t|label|copy|text|tr|l|translate|localized|bi)\(\s*(["'`])(.+?)\1\s*,\s*(["'`])(.+?)\3\s*\)/g)) {
        if (!/\p{Script=Han}/u.test(m[0])) continue;
        found('bilingual', m[0], m.index);
        consumed.push([m.index, m.index + m[0].length]);
      }
    }
    for (const m of line.matchAll(rust ? /"(?:\\.|[^"\\])*"/g : literal)) {
      if (consumed.some(([start,end]) => start <= m.index && m.index < end)) continue;
      const before = prefix + line.slice(0, m.index);
      const copy = m[0].slice(1,-1);
      let position;
      if (!rust && /(?:[!=]==?|\.includes\()\s*$/.test(before)) continue;
      if (rust && /^".*" \| .*=>/.test(line)) continue;
      if (/\b(?:console\.\w+\(|(?:info|debug|warn|trace|error)!\()[^);]*$/.test(before)) continue;
      if (rust && (path === 'src/clarification/render.rs' && /push_str/.test(before) ||
          path.includes('inbound_router') && /SessionResolveOutcome::/.test(prefix))) {
        found('delivery', copy, m.index);
        continue;
      }
      if (rust && !catalog && /(?:inbound_router|resume_coordinator|telecom|scratchpad_progress_sink|goal_continuation|telegram\/approval|coordination\/store\/delivery|cron\/executor)/.test(path)
          && /[\p{Script=Han}📋✅❌⚠🎭]|\*Why:\*|^Group chat /u.test(copy)) {
        found('delivery', copy, m.index);
        continue;
      }
      if (rust && !catalog && /(?:^|\/)(?:handlers|execution_engine|session_store|mcp_face|coordination|formatter|interfaces)\//.test(path) && !/\b(?:notify|show_notification|send_notification|send_text|send_message|send_reply|reply_text|send_to_channel|send_direct|notify_user|OutboundMessage::text)\(/.test(before)) continue;
      if (rust && /\/security\//.test(path) && /description:/.test(line)) continue;
      if (rust && catalog && !prompt) position = 'catalog';
      else if (rust && domain === 'host' && /\p{Script=Han}/u.test(copy)) position = 'native';
      else if (rust && path.includes('/surface/') && /\.to_string\(\)/.test(line)) position = 'notification';
      else if (/\b(?:aria-label|aria-description|accessibilityLabel|accessibilityHint|accessibleName)\s*[:=]\s*\{?\s*$/.test(before)) position = 'accessibility';
      else if (/\b(?:title|body|label|caption|subtitle|placeholder|tooltip|description|hint|alt|textContent|innerText|innerHTML|buttonText|emptyText|confirmText|cancelText)\s*[:=]\s*(?:\{\s*|format!\(\s*|Some\(\s*|&\s*)*$/.test(before)) position = 'display';
      else if (!rust && /\bfailure\([^();]*$/.test(before)) position = 'mixed-diagnostic';
      else if (/\b(?:notify|notification|send_notification|show_notification|show_error|send_text|send_message|toast|alert|confirm|prompt|setError|setStatus|setNotice|setMessage|reply|button|title|body|placeholder|tooltip|heading)\s*!?\([^();]*$/.test(before)) position = 'call';
      else if (choices.has(lineStart + m.index)) position = 'locale-branch';
      else if (!rust && /(?:\b(?:label|copy|t|tr|text|l)\(\s*|<(?:Text|Button|Label|Heading)\b[^>]*>\s*\{[^}]*|\b(?:label|title|placeholder|aria-label)=\{[^}]*)$/.test(before)) position = 'expression';
      else if (rust && ['tasks','channels','approval','host'].includes(domain) && /\b(?:OutboundMessage::text|send_reply|reply_text|send_to_channel|send_direct|send_notification|respond|notify_user|send_proactive|show_message|MessageDialog::new|set_title|set_description)\([^;]*$/.test(before)) position = 'delivery';
      if (position) found(position, copy, m.index);
    }
    if ((!rust && /\.(?:tsx|html)$/.test(path)) || /<\//.test(line)) {
      for (const m of line.matchAll(/(?<![\w.])<(?:Text|Button|Label|Heading|PanelAction|h[1-6]|div|p|span|a|button|label|title|strong|small|body|li|option)\b(?:[^<>{}]|\{(?:[^{}]|\{[^{}]*\})*\})*>/g)) {
        if (m[0].includes('/>')) continue;
        // Skip expression children while retaining every adjacent JSX text segment.
        const children = /\{(?:[^{}]|\{[^{}]*\})*\}|[^<>{}]+/gy;
        children.lastIndex = m.index + m[0].length;
        let child;
        while ((child = children.exec(line))) {
          if (child[0].startsWith('{')) continue;
          const text = child[0].trim();
          if (!/^(?:void |[;)}]|\w+\()/.test(text)) found('element', text, child.index + child[0].search(/\S/));
        }
      }
    }
  }
  return results;
}

export function additions(findings, baseline) {
  const remaining = new Map();
  for (const {fingerprint} of baseline) remaining.set(fingerprint, (remaining.get(fingerprint) ?? 0) + 1);
  return findings.filter(({fingerprint}) => {
    const count = remaining.get(fingerprint) ?? 0;
    if (count) remaining.set(fingerprint, count - 1);
    return !count;
  });
}

// Web host translations use literal keys and plain named argument objects.
export function checkCalls(source, keys) {
  const options = {allowJs: true, noLib: true, noResolve: true, target: ts.ScriptTarget.Latest};
  const file = ts.createSourceFile('host.js', source, options.target, true);
  const host = ts.createCompilerHost(options);
  host.getSourceFile = name => name === file.fileName ? file : undefined;
  const program = ts.createProgram([file.fileName], options, host);
  const checker = program.getTypeChecker();
  const assigned = new Set();

  // Resolve the declaration at each use, so a parameter or local can shadow an alias.
  function isTranslator(expr, seen = new Set()) {
    if (ts.isParenthesizedExpression(expr)) return isTranslator(expr.expression, seen);
    if (ts.isCallExpression(expr)) return ts.isIdentifier(expr.expression) && expr.expression.text === 'createTranslator';
    if (!ts.isIdentifier(expr)) return false;
    const symbol = checker.getSymbolAtLocation(expr);
    if (assigned.has(symbol)) return true;
    const declaration = symbol?.valueDeclaration;
    if (!declaration) return expr.text === 't';
    if (!ts.isVariableDeclaration(declaration) || !declaration.initializer || seen.has(declaration)) return false;
    seen.add(declaration);
    return isTranslator(declaration.initializer, seen);
  }

  function check(call) {
    const invalid = () => { throw new Error('Invalid translation at ' + call.getText(file)); };
    const [key, args] = call.arguments;
    if (!key || !ts.isStringLiteralLike(key) || !Object.hasOwn(keys, key.text)) invalid();
    const params = keys[key.text];
    const required = new Set(Object.keys(params));
    if (call.arguments.length !== (required.size ? 2 : 1)) invalid();
    if (!args) return;
    if (!ts.isObjectLiteralExpression(args)) invalid();
    for (const field of args.properties) {
      if (!ts.isPropertyAssignment(field) && !ts.isShorthandPropertyAssignment(field)) invalid();
      const name = field.name.text;
      if (!required.delete(name)) invalid();
      const value = field.initializer;
      if (!value || ts.isPropertyAccessExpression(value)) continue;
      if (ts.isIdentifier(value) && !/^(undefined|NaN|Infinity)$/.test(value.text)) continue;
      if (params[name] === 'integer' ? !ts.isNumericLiteral(value) || !Number.isSafeInteger(Number(value.text))
        : !ts.isStringLiteralLike(value) && !ts.isTemplateExpression(value)) invalid();
    }
    if (required.size) invalid();
  }
  // A closure can use a translator assigned later in the source file.
  const calls = [];
  function collect(node) {
    if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.EqualsToken && ts.isIdentifier(node.left)) {
      const symbol = checker.getSymbolAtLocation(node.left);
      if (symbol && isTranslator(node.right)) assigned.add(symbol);
    }
    if (ts.isCallExpression(node)) calls.push(node);
    ts.forEachChild(node, collect);
  }
  collect(file);
  for (const call of calls) {
    if (isTranslator(call.expression)) check(call);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const keys = readCatalog('.').keys;
  const paths = execFileSync('git', ['ls-files', '-co', '--exclude-standard', '-z', '--', 'interfaces/panel', 'desktop', 'shared/ui_logic/src', 'src/gateway', 'src/tasks', 'src/approval', 'src/clarification/render.rs'], {encoding:'utf8'}).split('\0');
  const findings = [];
  for (const path of paths.sort()) {
    if (!/\.(?:tsx?|m?js|rs|html)$/.test(path) || excluded.test(path)) continue;
    let source;
    try { source = readFileSync(path, 'utf8'); } catch (e) { if (e.code === 'ENOENT') continue; throw e; }
    if (/\.m?js$/.test(path)) checkCalls(source, keys);
    findings.push(...scan(path, source));
  }
  if (process.argv.includes('--inventory')) console.log(JSON.stringify(findings, null, 2));
  else {
    const baseline = JSON.parse(readFileSync(new URL('./baseline.json', import.meta.url)));
    const registered = Object.entries(baseline).flatMap(([domain, fingerprints]) =>
      fingerprints.map(fingerprint => ({fingerprint: domain + '/' + fingerprint})));
    const current = findings.map(item => ({...item, fingerprint: item.domain + '/' + item.fingerprint}));
    const extra = additions(current, registered);
    const stale = additions(registered, current);
    for (const item of extra) console.error(JSON.stringify({...item, fingerprint: item.fingerprint.split('/')[1]}));
    console.log(`${findings.length} findings, ${extra.length} unregistered`);
    for (const item of stale) console.error(`Migrated: ${item.fingerprint}`);
    if (stale.length) console.error(`Remove ${stale.length} migrated fingerprints from baseline.json`);
    if (extra.length || stale.length) process.exitCode = 1;
  }
}
