const { performance } = require('node:perf_hooks');

async function openChatViewPicker(page) {
  await page.getByRole('button', { name: 'Open workspace', exact: true }).click();
  const picker = page.getByLabel('Workspace views', { exact: true });
  const title = page.getByTestId('workspace-title');
  await title.waitFor();
  if (!await picker.isVisible()) await title.click();
  return picker;
}

async function openChatView(page, name) {
  const picker = await openChatViewPicker(page);
  await picker.getByRole('button', { name, exact: true }).click();
  await picker.waitFor({ state: 'hidden' });
}

async function measureFiles(page, artifactFrames, fixture) {
  const preview = page.getByRole('button', { name: `Preview ${fixture.name}`, exact: true });
  const content = page.getByText(fixture.text.trim(), { exact: true }).first();
  const close = page.getByRole('button', { name: 'Back to Chat', exact: true });
  const samples = [];
  const warmup = 3;
  for (let iteration = 0; iteration < warmup + 25; iteration += 1) {
    const start = performance.now();
    const before = artifactFrames.length;
    await openChatView(page, 'Files');
    await preview.waitFor();
    const listed = performance.now();
    await preview.click();
    await content.waitFor();
    const finished = performance.now();
    if (iteration >= warmup) {
      samples.push({ openMs: listed - start, previewMs: finished - listed,
        rpc: artifactFrames.slice(before).map(({ request }) => request.method) });
    }
    await close.click();
    await preview.waitFor({ state: 'hidden' });
    await page.getByTestId('panel-workspace-pane').waitFor({ state: 'hidden' });
  }
  return { viewport: page.viewportSize(), warmup, samples };
}

module.exports = { measureFiles, openChatView, openChatViewPicker };
