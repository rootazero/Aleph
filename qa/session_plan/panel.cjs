const { chromium, expect } = require('@playwright/test');
const fs = require('node:fs');
const { origin, out, observe } = JSON.parse(process.argv[2]);

async function verify() {
  const browser = await chromium.launch({ channel: 'chrome' });
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1280, height: 800 } });
  page.on('pageerror', error => console.error(error.message));
  const text = name => page.getByText(name, { exact: true }).last();
  const capture = name => page.screenshot({ path: out + '/' + name + '.png' });
  async function ordered(count) {
    const body = await page.locator('body').innerText();
    const rows = Array.from(body.matchAll(/([✓◐○]) #(\d+)\s+Check (\d+)\b/g), m => m.slice(1));
    expect(rows).toEqual(Array.from({length: count}, (_, i) => [i === 0 ? '✓' : i === 1 ? '◐' : '○', String(i+1), String(i+1)]));
  }
  try {
    await page.goto(origin + '/v1/panel/#/chat');
    const chat = page.getByText(/S3 scripted/).first();
    await expect(chat).toBeVisible({ timeout: 15000 });
    await chat.click();
    if (observe) {
      const input = page.getByPlaceholder('发送消息…', { exact: true });
      await expect(input).toBeVisible();
      for await (const line of require('node:readline').createInterface({ input: process.stdin })) {
        const [op, value] = JSON.parse(line);
        let result = true;
        if (op === 'draft') await input.fill(value);
        else if (op === 'capture') await capture(value);
        else if (op === 'labels') result = await input.evaluate(el => [
          ...Array.from(document.querySelectorAll('body *')).filter(node => {
            if (node.childElementCount || !node.checkVisibility({ visibilityProperty: true })) return false;
            const r = node.getBoundingClientRect();
            return r.width && r.height && r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth;
          }).map(node => node.innerText?.trim()).filter(Boolean), el.value
        ]);
        else if (op !== 'open') throw Error(op);
        console.log(JSON.stringify(result));
      }
      return;
    }
    for (const label of ['1/6', '◐ #2 Check 2', '5 more']) await expect(text(label)).toBeVisible();
    await expect(text('Check 1')).toHaveCount(0);
    const composer = page.getByPlaceholder('发送消息…', { exact: true });
    const draft = '检查草稿 #2';
    await composer.fill(draft);
    await capture('web-closed');
    await text('5 more').click();
    await expect(text('Check 6')).toBeAttached();
    await ordered(6);
    await capture('web-open');
    fs.writeFileSync(out + '/web-ready', '6');
    await expect(text('1/7')).toBeVisible({ timeout: 50000 });
    await ordered(7);
    await expect(composer).toHaveValue(draft);
    const collapse = page.getByRole('button', { name: '收起任务', exact: true });
    await collapse.press('Enter');
    await expect(text('6 more')).toBeVisible();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(text('◐ #2 Check 2')).toBeVisible();
    await text('◐ #2 Check 2').click();
    await expect(text('Check 1')).toBeVisible();
    await expect(composer).toHaveValue(draft);
    await capture('web-narrow');
    fs.writeFileSync(out + '/web-appended', '7');
    await expect(text('1/7')).toHaveCount(0, { timeout: 30000 });
    await expect(composer).toHaveValue(draft);
    await capture('web-cleared');
  } finally {
    fs.writeFileSync(out + '/panel.txt', await page.locator('body').innerText());
    await capture('panel');
    await browser.close();
  }
}
verify().catch(error => { console.error(error); process.exitCode = 1; });
