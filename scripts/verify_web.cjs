// SPDX-License-Identifier: MPL-2.0
// From the repository root. Only disposable containers and synthetic files are used.
const { chromium } = require('playwright-core');
const { execFileSync } = require('node:child_process');
const { randomBytes } = require('node:crypto');
const { strict: assert } = require('node:assert');
const { setTimeout: delay } = require('node:timers/promises');

const containers = [];
const token = randomBytes(32).toString('hex');
function podman(...args) {
  return execFileSync('podman', args, {
    encoding: 'utf8',
    env: { ...process.env, ADMIN_TOKEN: token },
  }).trim();
}

async function start(image, port, health, ...options) {
  const id = podman(
    'run',
    '-d',
    '--pull=never',
    '--cap-drop=all',
    '--security-opt=no-new-privileges',
    '--pids-limit=256',
    '-p',
    `127.0.0.1::${port}`,
    ...options,
    `localhost/vnp2-${image}`,
  );
  containers.push(id);
  const origin = 'http://' + podman('port', id, String(port));
  for (let i = 0; i < 100; ++i) {
    try {
      const response = await fetch(origin + health, { signal: AbortSignal.timeout(1000) });
      await response.body?.cancel();
      if (response.ok) return origin;
    } catch {
      /* Wait for container startup. */
    }
    await delay(100);
  }
  throw new Error(`${image} did not start`);
}

async function verify() {
  const api = await start('backend', 8080, '/api/health', '-e', 'ADMIN_TOKEN');
  const web = await start('web', 3000, '/admin/artifacts');
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM, headless: true });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(20000);
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('dialog', async (dialog) => {
      errors.push('untrusted HTML executed');
      await dialog.dismiss();
    });
    // Emulate the same-origin /api reverse proxy without any external network requests.
    await page.route('**/*', async (route) => {
      const u = new URL(route.request().url());
      if (u.origin !== web) return route.abort();
      if (!u.pathname.startsWith('/api/')) return route.continue();
      const response = await route.fetch({ url: api + u.pathname + u.search, maxRedirects: 0 });
      if (!response.ok()) errors.push(`${u.pathname} ${response.status()}`);
      await route.fulfill({ response });
    });
    await page.addInitScript((t) => sessionStorage.setItem('vnpatch.admin_token', t), token);
    await Promise.all([
      page.waitForResponse((r) => r.url().includes('/api/artifacts') && r.ok()),
      page.goto(web + '/admin/artifacts'),
    ]);
    const click = (name) => page.getByRole('button', { name, exact: true }).first().click();
    const data = execFileSync('python3', [
      '-c',
      `import sys
from scripts.verify_phase2 import archive
sys.stdout.buffer.write(archive([('目录/README.txt','需要原版 <img src=x onerror=alert(1)>'),('patch.xp3',b'data')]))`,
    ]);
    const part = (name, buffer) => ({ name, mimeType: 'application/octet-stream', buffer });
    await page
      .locator('input[type=file]')
      .setInputFiles([part('测试.zip.002', data.subarray(70)), part('测试.zip.001', data.subarray(0, 70))]);
    await click('开始接收');
    await page.getByLabel('选择 测试.zip.002').check();
    await page.getByLabel('选择 测试.zip.001').check();
    await page.getByText('1. 测试.zip.001').waitFor();
    await click('静态分析');
    await click('目录树');
    await click('目录/README.txt');
    await page.getByText('不可信文本预览').waitFor();
    await page.getByText('需要原版 <img src=x onerror=alert(1)>').waitFor();
    await page.getByLabel('操作依据').fill('offline review');
    assert(await page.getByRole('button', { name: '仅授权哈希查询' }).isDisabled());
    await click('标记为待调查');
    await page.getByText(/已记录操作/).waitFor();
    await click('查看父文件');
    await page.getByText(/原件 2 份 · 内部 2 个文件/).waitFor();
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 850 });
      const scrollWidth = await page.evaluate(() => document.documentElement.scrollWidth);
      assert(scrollWidth <= width, `overflow: ${scrollWidth} > ${width}`);
      console.log(`viewport ${width}, scroll width ${scrollWidth}`);
    }
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}
verify()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(() => {
    if (containers.length) podman('rm', '-f', '-v', ...containers);
  });
