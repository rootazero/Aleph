import { expect, type Page } from '@playwright/test';

export async function expectLiveFrame(page: Page) {
  const frame = page.getByTestId('browser-live-frame');
  await expect(frame).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => frame.evaluate((surface) => {
    const image = surface instanceof HTMLImageElement ? surface : surface.querySelector('img');
    if (!image || image.naturalWidth === 0 || image.naturalHeight === 0) return false;
    // NSH turns image data into same-origin blob URLs before assigning it to the DOM.
    return image.currentSrc.startsWith('data:image/jpeg;base64,') ||
      image.currentSrc.startsWith(`blob:${window.location.origin}/`);
  }), { message: 'Viewer renders a decoded live frame' }).toBe(true);
}
