// Real shared sync page + synthetic IPC, with no access to a native vault or cloud.
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || path.join(process.env.LOCALAPPDATA, 'GitKeymasterDev/design-tools/node_modules/playwright-core'));
const origin = process.env.GKM_SYNC_TEST_URL || 'http://127.0.0.1:15278';
const out = path.resolve(process.env.GKM_UI_OUT || 'docs/evidence/sync-conflicts');
fs.mkdirSync(out, { recursive: true });
const entry = (issuer, at) => ({ id: issuer, issuer, account: 'demo@example.test', algorithm: 'SHA1', digits: 6, period: 30, sortOrder: 0, createdAt: at, updatedAt: at });
const fixture = () => [
  { id: 'a', local: { entry: entry('GitHub', '2026-11-01T00:00:00Z'), version: 'local-a' }, remote: { entry: { ...entry('GitHub cloud', '2026-11-02T00:00:00Z'), digits: 8 }, version: 'remote-a' }, newer: 'remote' },
  { id: 'b', local: { entry: entry('GitLab', '2026-11-03T00:00:00Z'), version: 'local-b' }, remote: { entry: entry('GitLab', '2026-11-03T00:00:00Z'), version: 'remote-b' }, newer: null },
];

async function main() {
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true });
  const results = [];
  try {
    for (const width of [980, 390]) {
      const context = await browser.newContext({ viewport: { width, height: 900 }, locale: 'zh-CN' });
      const page = await context.newPage();
      const errors = [], calls = [];
      let conflicts = fixture(), resolved = false, submitCount = 0;
      const settings = { minutes: 30, defaultMinutes: 30, syncAttachmentsWifiOnly: true, syncAttachmentsManualOnly: false,
        lastAutoSyncMessage: '同一 2FA 条目存在不同种子，已保留两端数据并停止自动合并', lastAutoSyncAt: '2026-11-30T14:10:00Z' };
      const status = { localIdentityCount: 3, localKeyCount: 11, localRepoCount: 0, status: 'checking', remoteExists: true, headerReady: true };
      page.on('pageerror', e => { errors.push(e.message); console.error(e.message); });
      page.on('response', r => { if (r.status() >= 400) console.error(r.status(), r.url()); });
      await page.exposeFunction('__syncInvoke', async (cmd, args) => {
        calls.push({ cmd, args });
        if (cmd.startsWith('plugin:event|')) return 1;
        if (cmd === 'get_cloud_sync_page') return { config: { endpoint: 'https://synthetic.example.test', bucket: 'test', region: 'auto', accessKeyId: 'synthetic', secretAccessKey: '', prefix: 'test/' }, autoSync: settings, status, snapshots: [], remoteFresh: true };
        if (cmd === 'get_auto_sync_settings') return settings;
        if (cmd === 'get_cloud_sync_status') return { ...status, status: resolved ? 'synced' : 'checking' };
        if (cmd === 'list_cloud_snapshots') return [];
        if (cmd === 'run_auto_sync_now') {
          if (resolved) return { syncedAt: '2026-11-30T14:30:00Z', objectsTransferred: 2, identityCount: 3, keyCount: 11, repoCount: 0, message: '合成数据冲突已解决并同步' };
          return { __error: { code: 'SYNC_CONFLICT', message: '发现 2FA 同步冲突，请选择', conflicts } };
        }
        if (cmd === 'resolve_cloud_sync_conflicts') {
          submitCount++;
          assert.equal(args.resolutions.length, 2);
          if (submitCount === 1) {
            assert.equal(args.resolutions[0].choice, 'remote');
            assert.equal(args.resolutions[1].choice, 'both');
            conflicts = fixture(); conflicts[0].local.version = 'local-a-changed'; conflicts[0].local.entry.note = '另一设备在选择期间修改了条目';
            return { __error: { code: 'SYNC_CONFLICT_STALE', message: '冲突内容已变化，请重新选择', conflicts } };
          }
          assert.ok(args.resolutions.every(r => r.choice === 'both'));
          assert.equal(args.resolutions[0].localVersion, 'local-a-changed');
          if (submitCount === 2) return { __error: { code: 'BUSY', message: '正在同步，请稍后再试' } };
          resolved = true; settings.lastAutoSyncMessage = '同步成功';
          return { __error: { code: 'SYNC_UPLOAD_PENDING', message: '冲突选择已保存到本机，但云端同步未完成，请重试同步' } };
        }
        throw Error(`Unexpected IPC ${cmd}`);
      });
      await page.addInitScript(() => {
        localStorage.setItem('gam.uiLocale', 'zh');
        window.__TAURI_INTERNALS__ = {
          invoke: async (cmd, args) => { const result = await window.__syncInvoke(cmd, args); if (result?.__error) throw result.__error; return result; },
          transformCallback: () => 1, unregisterCallback: () => {},
        };
        window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      });
      await page.route('**/__sync-harness', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/src/index.css"></head><body><main id="root" style="max-width:1100px;margin:12px auto;padding:12px"></main><script type="module">
import RefreshRuntime from '/@react-refresh'; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$=()=>{}; window.$RefreshSig$=()=>type=>type; window.__vite_plugin_react_preamble_installed__=true;
await import('/src/ui/syncConflictsHarness.tsx');
</script></body></html>` }));
      await page.goto(origin + '/__sync-harness');
      await page.getByRole('button', { name: '查看并解决冲突', exact: true }).click();
      const panel = page.getByRole('region', { name: '解决 2FA 同步冲突' });
      await panel.waitFor();
      const apply = panel.getByRole('button', { name: '应用选择并继续同步', exact: true });
      assert.equal(await apply.isDisabled(), true);
      await panel.getByRole('button', { name: '按较新时间选择', exact: true }).click();
      assert.equal(await panel.locator('input[name="conflict-a"][value="remote"]').isChecked(), true);
      assert.equal(await panel.locator('input[name="conflict-b"]:checked').count(), 0);
      assert.equal(await apply.isDisabled(), true);
      await panel.locator('input[name="conflict-b"][value="both"]').check();
      await apply.click();
      await panel.getByText('另一设备在选择期间修改了条目', { exact: true }).waitFor();
      assert.equal(await panel.locator('input:checked').count(), 0, 'stale versions must clear choices');
      assert.equal(await apply.isDisabled(), true);
      await panel.getByRole('button', { name: '全部保留两份', exact: true }).click();
      await panel.screenshot({ path: path.join(out, `conflicts-${width}.png`) });
      assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth), 'conflict panel overflows horizontally');
      await apply.click();
      await page.getByText('❌ 正在同步，请稍后再试', { exact: true }).waitFor();
      assert.equal(await panel.locator('input:checked').count(), 2, 'busy response must preserve selections');
      await apply.click();
      await panel.waitFor({ state: 'detached' });
      await page.getByText('❌ 冲突选择已保存到本机，但云端同步未完成，请重试同步', { exact: true }).waitFor();
      await page.getByRole('button', { name: '立即同步', exact: true }).click();
      await page.getByText('✅ 合成数据冲突已解决并同步', { exact: true }).waitFor();
      assert.equal(await page.getByText('正在读取云端清单', { exact: true }).count(), 0);
      assert.deepEqual(errors, []);
      results.push({ width, passed: true, submissions: submitCount, syncRequests: calls.filter(c => c.cmd === 'run_auto_sync_now').length });
      await context.close();
    }
  } finally { await browser.close(); }
  fs.writeFileSync(path.join(out, 'ui-results.json'), JSON.stringify(results, null, 2) + '\n');
  console.log(JSON.stringify(results, null, 2));
}
main().catch(error => { console.error(error); process.exitCode = 1; });
