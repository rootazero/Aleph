import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { readCatalog } from './catalog.mjs';
import { mirror } from './test-mirror.mjs';

function change(root, path, mutate) {
  const file = join(root, 'locales', path);
  const data = JSON.parse(readFileSync(file, 'utf8'));
  mutate(data);
  writeFileSync(file, JSON.stringify(data));
}

test('rejects_invalid_catalog', t => {
  const chat = 'zh-Hans/chat.json';
  const locale = mutate => root => change(root, 'manifest.json', m => mutate(m.locales[1]));
  const translation = mutate => root => change(root, chat, mutate);
  const cases = [
    root => {
      const file = join(root, 'locales', chat);
      writeFileSync(file, readFileSync(file, 'utf8').replace('{', String.raw`{"s\u0065nd":"a",`));
    },
    translation(c => { c['send.label'] = 'x'; }),
    locale(l => { l.tag = 'bad/tag'; }),
    locale(l => { l.tag = 'en'; }),
    locale(l => { l.aliases.push('EN'); }),
    locale(l => { l.pluralRule = 'unknown'; }),
    translation(c => { c.send = '{name}'; }),
    translation(c => { c.message_count = '{count}'; }),
    translation(c => { c.send = '  '; }),
    translation(c => { delete c.send; }),
    translation(c => { c.extra = 'x'; }),
    translation(c => { delete c.message_count.other; }),
    translation(c => { c.send = '{oops'; }),
    translation(c => { c.send = 'oops}'; }),
  ];
  for (const mutate of cases) {
    const root = mirror(t);
    mutate(root);
    assert.throws(() => readCatalog(root), /duplicate|collision|alias|placeholder|plural|missing|empty|extra/);
  }
});

for (const pluralRule of [['zh'], '', '  ', null]) {
  test(`rejects invalid pluralRule ${JSON.stringify(pluralRule)}`, t => {
    const root = mirror(t);
    change(root, 'manifest.json', m => { m.locales[1].pluralRule = pluralRule; });
    assert.throws(() => readCatalog(root), /plural/);
  });
}

test('unpublished locales may omit keys for English fallback', t => {
  const root = mirror(t);
  change(root, 'manifest.json', m => { m.locales[1].published = false; });
  change(root, 'zh-Hans/chat.json', c => { delete c.message_count; });
  writeFileSync(join(root, 'locales/zh-Hans/common.json'), '{}');
  const { templates, rules } = readCatalog(root);
  assert.equal(templates['zh-Hans']['common.cancel'], undefined);
  assert.equal(templates['zh-Hans']['chat.message_count'], undefined);
  assert.ok(templates.en['chat.message_count']);
  assert.deepEqual(Object.keys(rules), ['en', 'zh']);
});

test('compiles escaped braces and reordered placeholders', t => {
  const root = mirror(t);
  change(root, 'en/chat.json', c => { c.send = '{{{name}}} {text}'; });
  change(root, 'zh-Hans/chat.json', c => { c.send = '{text} {name}'; });
  assert.deepEqual(readCatalog(root).templates.en['chat.send'], ['{', { arg: 'name' }, '} ', { arg: 'text' }]);
});

test('generation is deterministic and check is read-only', t => {
  const root = mirror(t);
  const file = join(root, 'tools/i18n/catalog.generated.json');
  function run(expected, ...flags) {
    const result = spawnSync(process.execPath, ['tools/i18n/generate.mjs', '--root', root, ...flags]);
    assert.equal(result.status, expected, result.stderr.toString());
  }
  run(1, '--check');
  run(0);
  const first = readFileSync(file, 'utf8');
  assert.ok(first.includes('chat.send') && !first.includes('发送'));
  run(0);
  assert.equal(readFileSync(file, 'utf8'), first);
  run(0, '--check');
  writeFileSync(file, 'stale');
  run(1, '--check');
  assert.equal(readFileSync(file, 'utf8'), 'stale');
});

test('channel compatibility metadata is generated from static English entries', t => {
  const root = mirror(t);
  change(root, 'en/channels.json', value => { value.panel.field_telegram_bot_token = 'Token "A"'; });
  const result = spawnSync(process.execPath, ['tools/i18n/generate.mjs', '--root', root]);
  assert.equal(result.status, 0, result.stderr.toString());
  const rust = readFileSync(join(root, 'shared/i18n/src/generated.rs'), 'utf8');
  assert.ok(rust.includes('pub const FIELD_TELEGRAM_BOT_TOKEN: &str = "Token \\"A\\"";'));
  assert.ok(!rust.includes('pub const EDITOR_'));
});

test('config aliases must round-trip through runtime normalization', t => {
  const root = mirror(t);
  change(root, 'manifest.json', m => m.locales.push({
    tag: 'he', aliases: [], configValue: 'iw', nativeName: 'עברית', pluralRule: 'he', published: false,
  }));
  assert.throws(() => readCatalog(root), /unknown config alias iw/);
});
