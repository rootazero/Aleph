import { expect, test } from 'nsh/test';
import { createTranslator, resolveLocale, type Locale, type MessageRef } from './index';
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
