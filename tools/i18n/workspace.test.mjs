import assert from 'node:assert/strict';
import test from 'node:test';
import { readCatalog } from './catalog.mjs';
import { generateJavascript } from './javascript.mjs';

const source = generateJavascript(readCatalog('.'));
const { createTranslator } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

for (const locale of ['en', 'zh-Hans']) {
  test(`design choices and application tabs retain labels and exact revisions in ${locale}`, () => {
    const t = createTranslator(() => locale);
    const zh = locale === 'zh-Hans';
    const revision = '9007199254740993';
    assert.equal(t('chat.panel.review_canvas', { id: 'A', revision }), 'A · v9007199254740993');
    assert.equal(t('chat.panel.review_shape_text', { id: 'A', text: 'Banner' }), 'A · Banner');
    assert.equal(t('chat.panel.review_shape_position', { id: 'A', x: '-1', y: '0' }), 'A · (-1, 0)');
    assert.equal(t('chat.panel.review_selected_input', { id: 'A' }), zh ? '✓ 输入 A' : '✓ Input A');
    assert.equal(t('chat.panel.review_selected_result', { id: 'B' }), zh ? '✓ 结果 B' : '✓ Result B');
    const draft = { number: '3', revision, title: '' };
    assert.equal(t('chat.panel.review_draft', draft), '#3 · v9007199254740993 · ');
    assert.equal(t('chat.panel.review_selected_draft', { ...draft, order: '2' }), '✓ 2 · #3 · v9007199254740993 · ');
    assert.equal(t('chat.panel.review_option_version', { revision, title: 'A' }), 'v9007199254740993 · A');
    assert.equal(t('workbench.panel.application_tab', { id: 'A', revision }), zh ? 'A · 版本 9007199254740993' : 'A · Version 9007199254740993');
  });
}
