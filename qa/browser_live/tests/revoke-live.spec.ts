// Minimal real revoke-live selector: open viewer with grant URL, wait for real
// JPEG frame, then external driver revokes the grant, viewer must see
// browser.live.closed with reason=revoked. No synthetic resource/grant.
import { expect, test } from '@playwright/test';
import { expectLiveFrame } from './frame';

const URL_ENV = 'ALEPH_BROWSER_LIVE_REVOKE_VIEWER_URL';
const SIG_ENV = 'ALEPH_BROWSER_LIVE_REVOKE_SIGNAL_DIR';

test('revoke-live: real Gateway revoke closes the viewer with reason=revoked', async ({ page }) => {
  const url = process.env[URL_ENV];
  const sigDir = process.env[SIG_ENV];
  if (!url) throw new Error(`missing ${URL_ENV}`);
  if (!sigDir) throw new Error(`missing ${SIG_ENV}`);
  await page.goto(url, { waitUntil: 'domcontentloaded' });
  await expect(page.getByTestId('browser-live-viewer')).toBeVisible();
  await expectLiveFrame(page);
  // Signal the driver that the real frame is up.
  const fs = await import('node:fs');
  fs.writeFileSync(`${sigDir}/revoke-live.ready`, 'ok');
  // Wait for terminal closed status (generic text; reason is verified by driver).
  await expect(page.getByTestId('browser-live-status')).toContainText(/closed|revoked|ended|撤销|关闭|结束/i, { timeout: 30_000 });
  await expect(page.getByTestId('browser-live-frame')).toBeHidden();
});
