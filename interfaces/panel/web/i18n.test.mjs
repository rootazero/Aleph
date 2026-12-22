import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createTranslator, resolveLocale } from './i18n.generated.js';
import { readCatalog } from '../../../tools/i18n/catalog.mjs';
import { fixtureCatalog, generateJavascript } from '../../../tools/i18n/javascript.mjs';

const fixtures = JSON.parse(readFileSync('tools/i18n/fixtures.json', 'utf8'));
test('catalog_contract', async () => {
  let locale = 'en';
  const t = createTranslator(() => locale);
  assert.equal(t('chat.message_count', {count: 2}), '2 messages');
  locale = resolveLocale('ZH_cn');
  assert.equal(t('chat.send'), '发送');
  assert.throws(() => t('chat.unknown'));
  assert.throws(() => t('chat.message_count'));
  for (const count of [-1, 1.5, '2', Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => t('chat.message_count', {count}));
  }
  const source = generateJavascript(fixtureCatalog(readCatalog('.'), fixtures));
  const synthetic = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
  for (const f of fixtures) {
    const translate = (f.templates || f.missing ? synthetic.createTranslator : createTranslator)(() => resolveLocale(f.locale));
    const result = translate(f.key, ...Object.keys(f.args).length ? [f.args] : []);
    assert.equal(result, f.expected);
    if (f.key === 'fixture.controls') assert.deepEqual(Array.from(result, c => c.codePointAt(0)), [65,8,66,12,67,92,98,92,102]);
    if (f.key === 'fixture.separators') assert.deepEqual(Array.from(result, c => c.codePointAt(0)), [65,8232,66,8233,67]);
  }
  assert.equal(synthetic.createTranslator(() => 'en')('fixture.repeat', {name:'{count}<b>王</b>'}), '{count}<b>王</b> / {count}<b>王</b>');
});
