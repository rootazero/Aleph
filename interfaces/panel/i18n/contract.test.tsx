import { channelFieldHelp } from "../shell/channelFieldHelp";
import { expect, test } from 'nsh/test';
import { receiptMessage, createTranslator, resolveLocale, type Locale, type MessageRef } from './index';
import { createTranslator as fixtureTranslator, checkFixtures } from './fixtures.generated';

test('catalog_contract', () => {
  let locale: Locale = 'en';
  const t = createTranslator(() => locale);
  const send: MessageRef = {key: 'chat.send', args: undefined};
  expect(t('chat.message_count', {count: 2})).toBe('2 messages');
  locale = resolveLocale('ZH_cn');
  expect(t(send)).toBe('发送');
  const translate = fixtureTranslator(() => 'en');
  expect(translate('fixture.repeat', {name: '{count}<b>王</b>'})).toBe('{count}<b>王</b> / {count}<b>王</b>');
  expect(translate('fixture.controls')).toBe(String.fromCodePoint(65,8,66,12,67,92,98,92,102));
  expect(translate('fixture.separators')).toBe(String.fromCodePoint(65,8232,66,8233,67));
  checkFixtures((actual, expected) => expect(actual).toBe(expected));
});

test('i18n_chat_switch resolves the same saved notice for the current locale', () => {
  let locale: Locale = 'en';
  const t = createTranslator(() => locale);
  const error = '<b>{error}</b>';
  const notice: MessageRef = { key: 'chat.panel.the_reply_failed_error', args: { error } };
  expect(t(notice)).toBe('The reply failed: <b>{error}</b>');
  locale = 'zh-Hans';
  expect(t(notice)).toBe('回复失败：<b>{error}</b>');
  locale = 'en';
  expect(t(notice)).toBe('The reply failed: <b>{error}</b>');
});

test('i18n_review_switch selects singular and plural character, event and tool counts', () => {
  let locale: Locale = 'en';
  const t = createTranslator(() => locale);
  for (const count of [1, 2]) {
    const suffix = count === 1 ? '' : 's';
    locale = 'en';
    expect(t('memory.panel.entry_size', { count })).toBe(`${count} character${suffix}`);
    expect(t('agents.panel.trace_event_count_events', { event_count: count })).toBe(`${count} event${suffix}`);
    expect(t('agents.panel.trace_trace_task_task_id_status_event', { task_id: 'a', status: 'ok', event_count: count })).toBe(`Trace task a, ok, ${count} event${suffix}`);
    expect(t('agents.panel.lifecycle_calls', { state: 'ok', count })).toBe(`ok · ${count} tool call${suffix}`);
    expect(t('agents.panel.subagent_tool_count_tool_calls', { tool_count: count })).toBe(`${count} tool call${suffix}`);
    locale = 'zh-Hans';
    expect(t('memory.panel.entry_size', { count })).toBe(`${count} 个字符`);
    expect(t('agents.panel.trace_event_count_events', { event_count: count })).toBe(`${count} 个事件`);
    expect(t('agents.panel.lifecycle_calls', { state: 'ok', count })).toBe(`ok · ${count} 次工具调用`);
  }
});

test('i18n_channel_help_switch preserves quoted Feishu choices', () => {
  let locale: Locale = 'en';
  const t = createTranslator(() => locale);
  const help = (field: string) => channelFieldHelp('feishu', field, '', t);
  const english = () => {
    expect(help('domain')).toBe('"feishu" for China, "lark" for international, or custom URL');
    expect(help('render_mode')).toBe('"auto" (card for rich content), "card" (always card), "raw" (plain text)');
  };
  english();
  locale = 'zh-Hans';
  expect(help('domain')).toBe('中国版使用 feishu，国际版使用 lark，也可指定自定义 URL。');
  expect(help('render_mode')).toBe('自动模式为富文本使用卡片。也可始终使用卡片或纯文本。');
  locale = 'en';
  english();
});

test('i18n_delivery_preserves_unknown_and_reacts_to_locale', () => {
  let locale: Locale = 'en';
  const t = createTranslator(() => locale);
  const ref = receiptMessage({ error_code: 'FAILED', message_id: 'errors.receipt_delivery_unconfirmed' });
  if (!ref) throw new Error('missing delivery receipt');
  expect(t(ref)).toBe(t('errors.receipt_delivery_unconfirmed'));
  locale = 'zh-Hans';
  expect(t(ref)).toBe('无法确认消息是否送达，请先检查会话。');
  expect(receiptMessage({ error_code: 'FAILED' })).toBe(undefined);
  expect(receiptMessage({ error_code: 'OTHER' })).toBe(undefined);
  expect(receiptMessage({ error_code: 'TIMEOUT', message_id: 'unknown' })).toBe(undefined);
  expect(receiptMessage({ error_code: 'SPEND_EXHAUSTED', message_id: 'errors.receipt_per_user' })).toBe(undefined);
  expect(receiptMessage({ error_code: 'TIMEOUT' })?.key).toBe('errors.receipt_timeout');
});
