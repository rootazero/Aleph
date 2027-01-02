// A fresh Web profile per viewport. The parent writes through Desktop IPC.
const { chromium } = require('playwright');
const fs = require('node:fs');
const { once } = require('node:events');
const assert = require('node:assert/strict');

async function run({ticket, port, width, out, study, samples}) {
  const narrow = width < 500;
  const tr = (en, zh) => narrow ? zh : en;
  const browser = await chromium.launch({executablePath: process.env.CHROME, headless: true, args: ['--disable-dev-shm-usage']});
  const page = await browser.newPage({locale: tr('en-US', 'zh-CN'), viewport: {width, height: 844}, ignoreHTTPSErrors: true});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', error => { console.error(error.message); errors.push(error.message); });
  const shot = name => page.screenshot({path: out + '/' + width + '-' + name + '.png'});
  const aria = label => page.locator('[aria-label="' + label + '"]').first();
  const exact = label => page.getByText(label, {exact: true}).last();
  try {
    // Observe the decoded notification immediately before the Web host hands it to NSH.
    await page.route('**/host.*.js', async route => {
      const response = await route.fetch();
      const script = await response.text();
      const point = 'player.hostEvent("aleph.event", event);';
      assert.equal(script.split(point).length, 2);
      const probe = `if (event.topic === 'research.changed') {
        const {study_id, revision} = event.data;
        (globalThis.arrivals ??= {})[study_id + ':' + revision] = performance.now();
      }`;
      await route.fulfill({response, body: script.replace(point, probe + point)});
    });
    await page.goto('http://127.0.0.1:' + port + '/v1/panel/');
    const pair = page.getByText(/Pair with ticket|使用配对票据|使用票据配对/).first();
    const home = page.getByText(/Gateway services|Gateway 服务|网关服务/).first();
    await home.or(pair).first().waitFor();
    if (await pair.isVisible()) {
      await page.locator('input').first().fill(ticket);
      if (await pair.isVisible()) await pair.click({timeout: 1200}).catch(() => {});
    }
    await home.waitFor();
    await page.evaluate(() => { location.hash = '/chat'; });
    if (narrow) await aria(tr('Back to sessions', '返回会话列表')).click();
    await exact('fixture answer').click();
    if (narrow) await aria('展开工作区').click();
    else await aria('Open workspace').click();
    await exact(tr('Research', '研究')).click();
    await exact(tr('Research history', '研究历史')).waitFor();
    await page.locator('[aria-label="' + study.brief + '"][role="button"]').click();
    await aria(tr('Research sections', '研究分区')).waitFor();
    await shot('detail');
    await exact(tr('Findings', '结论')).click();
    await exact(study.reports[0].title).click();
    if (narrow) {
      await exact('待复核').waitFor();
      assert.equal(await aria('单独导出报告').count(), 0);
    } else await aria('Export report').waitFor();
    await shot('report');
    await exact(tr('Sources', '来源')).click();
    await aria(tr('Filter sources', '筛选来源')).waitFor();
    await shot('sources');
    await exact(tr('Questions', '问题')).click();
    const field = aria(tr('New question', '新问题'));
    await field.fill('Follow-up ' + width);
    await field.press('Enter');
    await exact('Follow-up ' + width).waitFor();
    await exact(tr('Refresh research', '刷新研究')).click();
    await exact('Follow-up ' + width).waitFor();
    const times = [];
    for (let edit = 0; edit < samples; edit++) {
      console.log(JSON.stringify({edit}));
      const measurement = await page.waitForFunction(({text, id, prefix}) => {
        const content = document.body.innerText;
        const revision = content.match(new RegExp(prefix + ' (\\d+)'))?.[1];
        const arrived = window.arrivals?.[id + ':' + revision];
        if (!arrived || !content.split('\n').includes(text)) return false;
        return {elapsed: performance.now() - arrived, revision};
      }, {text: 'IPC ' + width + '/' + edit, id: study.study_id, prefix: tr('Revision', '版本')});
      times.push((await measurement.jsonValue()).elapsed);
      // Pace writes outside the timed interval to respect the normal per-minute RPC limits.
      if (edit + 1 < samples) await page.waitForTimeout(4200);
    }
    fs.writeFileSync(out + '/' + width + '-ms.json', JSON.stringify(times));
    assert.deepEqual(errors, []);
  } finally {
    await shot('last');
    await browser.close();
  }
}

const lines = require('node:readline').createInterface({input: process.stdin});
once(lines, 'line').then(([line]) => {
  lines.close();
  process.stdin.unref();
  return run(JSON.parse(line));
}).catch(e => { console.error(e); process.exitCode = 1; });
