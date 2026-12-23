import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import ts from 'typescript';
import { mirror } from './test-mirror.mjs';

// Run the production settings controller without a renderer or live Gateway.
function loadPanel(read) {
  const modules = {
    nsh: {
      batch: fn => fn(),
      signal(value) {
        const get = () => value;
        get.set = next => { value = next; };
        return get;
      },
    },
    '../ui': {}, './sdk': {},
  };
  function load(path) {
    const { outputText } = ts.transpileModule(read(`interfaces/panel/${path}`), {
      fileName: path, compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React },
    });
    const exports = {};
    new Function('require', 'exports', outputText)(id => {
      assert.ok(Object.hasOwn(modules, id), id);
      return modules[id];
    }, exports);
    return exports;
  }
  modules['./generated'] = load('i18n/generated.ts');
  modules['../i18n'] = load('i18n/index.ts');
  modules['../modules/chatIdempotency'] = load('modules/chatIdempotency.ts');
  return { ...modules['../i18n'], ...load('shell/GatewayGeneral.tsx') };
}

// Compile the actual protocol renderer and delivery selection without linking Core.
function checkReceipt(root, read, saved) {
  const probe = join(root, 'probe');
  mkdirSync(probe);
  cpSync('Cargo.lock', join(probe, 'Cargo.lock'));
  writeFileSync(join(probe, 'Cargo.toml'), `[workspace]
[package]
name = "receipt-probe"
version = "0.0.0"
edition = "2021"
[lib]
name = "aleph_i18n"
path = "../shared/i18n/src/lib.rs"
[[bin]]
name = "receipt-probe"
path = "main.rs"
[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
`);
  const selection = read('src/gateway/i18n.rs').match(/pub struct Locale\([^;]+;[\s\S]*?pub fn resolve_delivery_locale\([\s\S]*?\n}/)?.[0];
  assert.ok(selection);
  assert.match(read('interfaces/tui/src/tui/app/events.rs'), /receipt\.render\(error_code\.as_deref\(\), aleph_i18n::Locale::En\)/);
  writeFileSync(join(probe, 'main.rs'), `#[path = "../shared/protocol/src/receipt.rs"] mod receipt;
${selection}
fn main() {
    let saved = std::env::args().nth(1).unwrap();
    let locale = resolve_delivery_locale(None, Some(&saved)).0;
    assert_eq!(locale.tag(), "fr");
    let receipt = receipt::ReceiptDisplay { message_id: Some("errors.receipt_failed".into()), message_args: None };
    assert_eq!(receipt.render(Some("FAILED"), locale).unwrap(), "Échec");
    assert_eq!(receipt.render(Some("FAILED"), aleph_i18n::Locale::En).unwrap(), "The task failed. Please try again.");
}`);
  execFileSync('cargo', ['run', '--quiet', '--manifest-path', join(probe, 'Cargo.toml'), '--target-dir', join(probe, 'target'), '--', saved]);
}

test('the expansion baseline excludes an existing French catalog', context => {
  const source = join(mirror(context), 'locales');
  const file = join(source, 'manifest.json');
  const manifest = JSON.parse(readFileSync(file, 'utf8'));
  manifest.locales.push({tag:'fr', aliases:[], configValue:'fr', nativeName:'Français', pluralRule:'fr', published:false});
  writeFileSync(file, JSON.stringify(manifest));
  mkdirSync(join(source, 'fr'), {recursive:true});
  writeFileSync(join(source, 'fr/chat.json'), JSON.stringify({send:'Envoyer'}));
  const root = mirror(context, source);
  const baseline = JSON.parse(readFileSync(join(root, 'locales/manifest.json'), 'utf8'));
  assert.deepEqual(baseline.locales.map(locale => locale.tag), ['en', 'zh-Hans']);
  assert.doesNotThrow(() => mkdirSync(join(root, 'locales/fr')));
  assert.deepEqual(JSON.parse(readFileSync(file, 'utf8')), manifest);
});

test('third_language_round_trip', async context => {
  const root = mirror(context);
  const read = path => readFileSync(join(root, path), 'utf8');
  const write = (path, data) => writeFileSync(join(root, path), JSON.stringify(data));
  for (const path of ['interfaces/panel/web/host.js', 'interfaces/panel/i18n/index.ts',
    'interfaces/panel/modules/chatIdempotency.ts', 'interfaces/panel/shell/GatewayGeneral.tsx', 'shared/i18n/src/lib.rs',
    'src/gateway/i18n.rs', 'shared/protocol/src/receipt.rs', 'interfaces/tui/src/tui/app/events.rs']) {
    cpSync(path, join(root, path), { recursive: true });
  }
  const generate = (...args) => execFileSync(process.execPath, ['tools/i18n/generate.mjs', '--root', root, ...args]);
  generate();
  const snapshot = () => new Map(readdirSync(root, { recursive: true }).filter(path => statSync(join(root, path)).isFile())
    .map(path => [path.replaceAll('\\', '/'), read(path)]));
  const before = snapshot();
  const manifest = JSON.parse(read('locales/manifest.json'));
  const fr = {tag:'fr', aliases:[], configValue:'fr', nativeName:'Français', pluralRule:'fr', published:false};
  manifest.locales.push(fr);
  write('locales/manifest.json', manifest);
  mkdirSync(join(root, 'locales/fr'));
  write('locales/fr/chat.json', {send:'Envoyer'});
  write('locales/fr/errors.json', {receipt_failed:'Échec'});
  generate();
  generate('--check');
  const after = snapshot();
  const changed = [...new Set([...before.keys(), ...after.keys()])].filter(path => before.get(path) !== after.get(path));
  const allowed = new Set([
    'locales/manifest.json', 'locales/fr/chat.json', 'locales/fr/errors.json',
    'interfaces/panel/i18n/generated.ts', 'interfaces/panel/i18n/fixtures.generated.ts',
    'interfaces/panel/web/host.generated.js', 'interfaces/panel/web/i18n.generated.js',
    'shared/i18n/src/generated.rs', 'tools/i18n/catalog.generated.json',
  ]);
  assert.deepEqual(changed.filter(path => !allowed.has(path)), []);

  write('settings.json', {language:'en'});
  const saved = () => JSON.parse(read('settings.json'));
  async function restart() {
    const { createPanelI18n, createGatewayGeneral, localeOptions } = loadPanel(read);
    const panel = createPanelI18n(() => 'zh');
    const settings = createGatewayGeneral(panel);
    settings.connect({ active: () => true, async invoke(method, params) {
      if (method === 'general_config.get') return saved();
      assert.equal(method, 'general_config.update');
      assert.ok(params.idempotency_key);
      write('settings.json', {language:params.language});
    }});
    await new Promise(setImmediate);
    assert.equal(settings.error(), null);
    return { ...panel, settings, localeOptions };
  }
  const { t, settings, localeOptions } = await restart();
  assert.equal(t('chat.send'), 'Send');
  settings.choose({language:localeOptions.find(option => option.tag === 'fr').configValue});
  await new Promise(setImmediate);
  assert.equal(settings.notice(), 'settings.saved');
  assert.equal(saved().language, 'fr');
  assert.equal(t("chat.send"), "Envoyer");
  assert.equal(t('chat.message_count', {count:0}), '0 messages');
  assert.equal((await restart()).t('chat.send'), 'Envoyer');
  checkReceipt(root, read, saved().language);
  fr.published = true;
  write('locales/manifest.json', manifest);
  const result = spawnSync(process.execPath, ['tools/i18n/generate.mjs', '--root', root, '--check'], {encoding:'utf8'});
  assert.equal(result.status, 1);
  assert.match(result.stderr, /fr: missing key/);
});
