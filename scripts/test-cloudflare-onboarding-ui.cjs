// Actual React pages in an isolated Chrome context, with synthetic IPC only.
// This proves UI behavior, not Cloudflare authorization, billing, resources, or native persistence.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { randomUUID } = require('node:crypto');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || path.join(process.env.LOCALAPPDATA, 'GitKeymasterDev/design-tools/node_modules/playwright-core'));

const root = path.resolve(__dirname, '..');
const app = path.join(root, 'app');
const out = path.resolve(process.env.GKM_CF_UI_OUT || path.join(root, 'docs/evidence/cloudflare-onboarding/ui'));
const work = path.join(root, '.xiaojiu', 'cloudflare-ui', String(process.pid));
const entry = path.join(app, `.cloudflare-onboarding-ui-${process.pid}.tsx`);
const results = [];
const diagnostics = [];
let lastPage;
const ACCOUNT = '00000000000000000000000000000001';
const OTHER_ACCOUNT = '00000000000000000000000000000002';
const now = '2026-12-04T18:00:00Z';

const config = bucket => ({ endpoint: `https://${ACCOUNT}.r2.cloudflarestorage.com`, bucket, region: 'auto', prefix: 'qa-prefix/', accessKeyId: 'synthetic-access-key', secretAccessKey: 'synthetic-secret-not-a-real-credential' });
const redactConfig = value => value ? { ...value, secretAccessKey: '' } : null;
function fixture(options = {}) {
  const syncConfig = options.syncConfig === undefined ? config('synthetic-sync-bucket') : options.syncConfig;
  return {
    calls: [], unexpected: [], errors: [], failures: [], task: options.task || null,
    beginPhase: options.beginPhase || 'awaiting_r2_activation', activated: false,
    holdResult: null, holdRead: null,
    entries: options.entries || [], listError: options.listError || null,
    syncConfig, syncSaves: 0,
    storage: {
      config: options.configured ? redactConfig(config('synthetic-locker-bucket')) : null,
      hasSecret: !!options.configured, source: options.configured ? 'independent' : 'none', revision: 'revision-0',
      canSwitch: true, blockedReason: null,
      reusableSync: syncConfig ? { endpoint: syncConfig.endpoint, bucket: syncConfig.bucket, region: syncConfig.region, prefix: syncConfig.prefix, accountId: ACCOUNT, jurisdiction: 'default', hasSecret: true } : null,
    },
    worker: { baseUrl: options.configured ? 'https://synthetic-locker.example.invalid' : '', workersDevUrl: '', hasSecret: !!options.configured, hasApiToken: false, tokenLast4: '', lastMethod: '' },
    connection: { storageConfigured: !!options.configured, serviceConfigured: !!options.configured, protocolVersion: options.configured ? 2 : null, serviceReady: !!options.configured, storageVerified: !!options.configured, serviceVerified: !!options.configured, checkedAt: now, error: null },
  };
}

function snapshot(data, request) {
  return {
    taskId: randomUUID(), target: request.target, storageMode: request.storageMode,
    phase: data.beginPhase, running: false, accounts: [{ id: ACCOUNT, name: 'Synthetic QA account' }, { id: OTHER_ACCOUNT, name: 'Other synthetic account' }],
    accountId: data.beginPhase === 'selecting_account' ? null : ACCOUNT,
    bucketName: request.storageMode === 'reuseSync' ? data.syncConfig.bucket : request.bucketName,
    message: 'Synthetic IPC fixture. No Cloudflare request was sent.', errorCode: null, error: null,
    activationUrl: `https://dash.cloudflare.com/${ACCOUNT}/r2/overview`, canResume: true,
  };
}

async function invoke(data, command, args = {}) {
  data.calls.push({ command, args: structuredClone(args) });
  if (command.startsWith('plugin:event|')) return 1;
  if (command === 'open_url') return null;
  if (command === 'get_ui_locale') return 'zh';
  if (command === 'get_cloud_sync_page') return {
    config: redactConfig(data.syncConfig),
    autoSync: { minutes: 0, defaultMinutes: 30, syncAttachmentsWifiOnly: true, syncAttachmentsManualOnly: false, lastAutoSyncAt: null, lastAutoSyncMessage: null },
    status: { localIdentityCount: 0, localKeyCount: 0, localRepoCount: 0, remoteExists: false, status: 'unconfigured', headerReady: false },
    snapshots: [], remoteFresh: false,
  };
  if (command === 'get_cloud_sync_status') return { localIdentityCount: 0, localKeyCount: 0, localRepoCount: 0, remoteExists: false, status: data.syncSaves ? 'synced' : 'unconfigured', headerReady: !!data.syncSaves };
  if (command === 'list_cloud_snapshots') return [];
  if (command === 'save_cloud_sync_config') { data.syncConfig = structuredClone(args.syncConfig); data.syncSaves++; return null; }
  if (command === 'test_cloud_sync_config') return 16;
  if (command === 'locker_list') return data.listError ? { __error: { code: 'IO', message: data.listError } } : { entries: structuredClone(data.entries) };
  if (command === 'locker_operations_list') return { operations: [] };
  if (command === 'locker_connection_status') {
    if (args.verify) { data.connection.storageVerified = !!data.storage.config; data.connection.serviceVerified = data.worker.hasSecret && !!data.worker.baseUrl; }
    return structuredClone(data.connection);
  }
  if (command === 'locker_get_worker_config') return structuredClone(data.worker);
  if (command === 'locker_storage_get') { if (data.holdRead) await data.holdRead; return structuredClone(data.storage); }
  if (command === 'locker_storage_save') {
    if (args.expectedRevision !== data.storage.revision) return { __error: { code: 'CONFLICT', message: '配置已变化，请重新检查。' } };
    const chosen = args.mode === 'reuseSync' ? data.syncConfig : args.config;
    if (!chosen?.endpoint || !chosen.bucket || !chosen.accessKeyId || (!chosen.secretAccessKey && !data.storage.hasSecret)) return { __error: { code: 'INVALID', message: '请填写完整的存储端点、桶名和访问凭据。' } };
    data.storage.config = redactConfig(chosen);
    data.storage.hasSecret = true;
    data.storage.source = args.mode === 'reuseSync' ? 'sync' : 'independent';
    data.storage.revision = `revision-${Number(data.storage.revision.split('-')[1]) + 1}`;
    data.connection.storageConfigured = true;
    if (args.worker) { data.worker.baseUrl = args.worker.baseUrl; data.worker.hasSecret = !!args.worker.sharedSecret; data.connection.serviceConfigured = true; data.connection.serviceReady = true; data.connection.protocolVersion = 2; }
    return structuredClone(data.storage);
  }
  if (command === 'locker_storage_test') return { ok: true, elapsedMs: 18, checkedAt: now, revision: data.storage.revision, savedConfig: false };
  if (command === 'locker_save_worker_config') {
    if (!args.baseUrl.startsWith('https://') || (!args.secret && !data.worker.hasSecret)) return { __error: { code: 'INVALID', message: '请填写 HTTPS 服务地址与共享密钥。' } };
    data.worker.baseUrl = args.baseUrl; data.worker.hasSecret = !!args.secret || data.worker.hasSecret;
    data.connection.serviceConfigured = true; data.connection.serviceReady = true; data.connection.protocolVersion = 2;
    return structuredClone(data.worker);
  }
  if (command === 'locker_probe_worker') return { ok: true, url: args.url, checks: [{ id: 'health', ok: true, status: 200, detail: 'Synthetic protocol v2 response' }], hint: null };
  if (command === 'cloudflare_setup_status') return structuredClone(data.task);
  if (command === 'cloudflare_setup_start') { data.request = structuredClone(args.request); data.task = snapshot(data, args.request); return structuredClone(data.task); }
  if (command === 'cloudflare_setup_continue') {
    assert.equal(args.taskId, data.task.taskId, 'continue must retain the original task');
    if (data.task.phase === 'cancelled') { data.task.phase = data.phaseBeforeCancel || 'awaiting_r2_activation'; data.task.canResume = true; }
    if (data.task.phase === 'selecting_account') { assert([ACCOUNT, OTHER_ACCOUNT].includes(args.accountId)); data.task.accountId = args.accountId; data.task.phase = 'awaiting_r2_activation'; }
    else if (data.activated) { data.task.phase = 'ready'; data.task.canResume = false; }
    return structuredClone(data.task);
  }
  if (command === 'cloudflare_setup_cancel') { data.phaseBeforeCancel = data.task.phase; data.task.phase = 'cancelled'; data.task.running = false; data.task.canResume = true; return structuredClone(data.task); }
  if (command === 'cloudflare_setup_result') {
    assert.equal(args.taskId, data.task.taskId);
    assert.equal(data.task.phase, 'ready');
    if (data.holdResult) await data.holdResult;
    return { taskId: data.task.taskId, target: data.task.target, storageMode: data.task.storageMode, config: config(data.task.bucketName), worker: data.task.target === 'locker' ? { baseUrl: 'https://synthetic-new-locker.example.invalid', sharedSecret: 'synthetic-worker-secret-not-real' } : null };
  }
  data.unexpected.push(command);
  return { __error: { code: 'UNEXPECTED_TEST_IPC', message: `Unexpected IPC in synthetic browser: ${command}` } };
}

function count(data, command) { return data.calls.filter(call => call.command === command).length; }
async function until(check, description) {
  const deadline = Date.now() + 15000;
  while (!check()) {
    if (Date.now() >= deadline) throw new Error(`Timed out: ${description}`);
    await new Promise(resolve => setTimeout(resolve, 35));
  }
}

async function open(browser, origin, screen, data, { width = 980, theme = 'light' } = {}) {
  const context = await browser.newContext({ viewport: { width, height: 900 }, locale: 'zh-CN', colorScheme: theme === 'light' ? 'light' : 'dark' });
  const page = await context.newPage();
  lastPage = page;
  diagnostics.push({ screen, width, theme, data });
  page.setDefaultTimeout(12000);
  page.on('pageerror', error => data.errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') data.errors.push(message.text()); });
  page.on('requestfailed', request => { if (!request.failure()?.errorText.includes('ERR_ABORTED')) data.failures.push({ url: request.url(), error: request.failure()?.errorText }); });
  await page.exposeFunction('__cfTestInvoke', (command, args) => invoke(data, command, args));
  await page.addInitScript(({ theme }) => {
    localStorage.setItem('gam.uiLocale', 'zh'); localStorage.setItem('gam.theme', theme);
    window.__TAURI_INTERNALS__ = { invoke: async (command, args) => { const result = await window.__cfTestInvoke(command, args); if (result?.__error) throw result.__error; return result; }, transformCallback: () => 1, unregisterCallback: () => {}, convertFileSrc: value => value, metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  }, { theme });
  await page.route('**/*', route => {
    const url = route.request().url();
    if (!url.startsWith(origin + '/')) { data.failures.push({ url, error: 'Blocked unexpected external request' }); return route.abort(); }
    if (new URL(url).pathname === '/__cloudflare_onboarding_ui') return route.fulfill({ contentType: 'text/html', body: `<!doctype html><html data-platform="desktop" data-theme="${theme}"><head><meta name="viewport" content="width=device-width,initial-scale=1"></head><body><main id="root" style="max-width:1100px;margin:0 auto;padding:14px;min-width:0"></main><script type="module">import RefreshRuntime from '/@react-refresh';RefreshRuntime.injectIntoGlobalHook(window);window.$RefreshReg$=()=>{};window.$RefreshSig$=()=>type=>type;window.__vite_plugin_react_preamble_installed__=true;await import('/${path.basename(entry)}');</script></body></html>` });
    return route.continue();
  });
  await page.goto(`${origin}/__cloudflare_onboarding_ui?screen=${screen}`);
  await page.waitForFunction(() => typeof window.__cfUiSession === 'function', null, { timeout: 90000 });
  if (screen === 'sync') await page.getByRole('button', { name: '连接 Cloudflare', exact: true }).waitFor();
  else await page.getByRole('button', { name: data.connection.storageConfigured ? '连接设置' : '手动填写配置', exact: true }).waitFor();
  return { page, context, data, width, theme };
}

async function validate(f, name, locator = f.page.locator('#root')) {
  assert.equal(await f.page.evaluate(() => document.documentElement.dataset.theme), f.theme, `${name}: expected theme must actually be applied`);
  assert.deepEqual(f.data.errors, [], `${name}: page or console errors`);
  assert.deepEqual(f.data.unexpected, [], `${name}: unexpected IPC`);
  assert.deepEqual(f.data.failures, [], `${name}: failed/external requests`);
  const overflow = await locator.evaluate(element => ({ scroll: element.scrollWidth, client: element.clientWidth, viewport: innerWidth, left: element.getBoundingClientRect().left, right: element.getBoundingClientRect().right }));
  assert(overflow.scroll <= overflow.client + 1 && overflow.left >= -1 && overflow.right <= overflow.viewport + 1, `${name}: horizontal overflow ${JSON.stringify(overflow)}`);
  await locator.screenshot({ path: path.join(out, `${name}-${f.width}-${f.theme}.png`) });
  results.push({ scenario: name, width: f.width, theme: f.theme, passed: true, evidence: 'Actual React with synthetic IPC; no real cloud or native persistence' });
}

const syncCard = page => page.locator('.card').filter({ has: page.getByText('S3 / Cloudflare R2 存储配置', { exact: true }) });
const syncField = (page, field) => {
  const placeholders = { endpoint: 'https://<account_id>.r2.cloudflarestorage.com', bucket: 'my-git-vault-backup', region: 'auto', prefix: 'gam-sync/' };
  return syncCard(page).getByPlaceholder(placeholders[field], { exact: true });
};

async function activationFlow(browser, origin, width, theme) {
  console.log(`Scenario activation: ${width} ${theme}`);
  const data = fixture(), f = await open(browser, origin, 'sync', data, { width, theme }), p = f.page;
  const connect = p.getByRole('button', { name: '连接 Cloudflare', exact: true });
  await connect.click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill('INVALID_bucket');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByRole('alert').filter({ hasText: '有效的存储桶名称' }).waitFor();
  assert.equal(count(data, 'cloudflare_setup_start'), 0, 'invalid names must not start provisioning');
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill('synthetic-new-sync');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  const taskId = data.task.taskId;
  await dialog.getByRole('button', { name: '前往开通 R2', exact: true }).click();
  await until(() => count(data, 'open_url') === 1, 'activation URL dispatched');
  const activationUrl = data.calls.find(call => call.command === 'open_url').args.url;
  assert.equal(new URL(activationUrl).hostname, 'dash.cloudflare.com');
  assert(activationUrl.includes('/r2/overview'));
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).click();
  await until(() => count(data, 'cloudflare_setup_continue') === 1, 'first activation check');
  assert.equal(data.task.phase, 'awaiting_r2_activation');
  assert.equal(count(data, 'cloudflare_setup_result'), 0, 'a click is not proof R2 was enabled');
  await validate(f, 'r2-awaiting-activation', dialog);
  await dialog.getByRole('button', { name: '稍后继续', exact: true }).last().click();
  assert.equal(count(data, 'cloudflare_setup_cancel'), 0, 'continue later is not cancellation');
  await connect.click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  assert.equal(data.task.taskId, taskId);
  data.activated = true;
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  assert.equal(await syncField(p, 'bucket').inputValue(), 'synthetic-new-sync');
  assert.equal(await syncField(p, 'prefix').inputValue(), 'qa-prefix/');
  assert.equal(count(data, 'cloudflare_setup_start'), 1);
  assert(data.calls.filter(call => call.command === 'cloudflare_setup_continue').every(call => call.args.taskId === taskId));
  assert.equal(count(data, 'save_cloud_sync_config'), 0, 'auto fill must not start cloud sync');
  await validate(f, 'sync-draft-filled-not-saved', syncCard(p));
  await syncCard(p).getByRole('button', { name: '保存并开始同步', exact: true }).click();
  await until(() => count(data, 'save_cloud_sync_config') === 1, 'explicit config save');
  assert.equal(data.syncConfig.bucket, 'synthetic-new-sync');
  assert.equal(data.syncConfig.prefix, 'qa-prefix/');
  assert.deepEqual(data.errors, []);
  await f.context.close();
}

async function manualFlow(browser, origin, width, theme) {
  console.log(`Scenario manual: ${width} ${theme}`);
  const data = fixture({ syncConfig: null }), f = await open(browser, origin, 'locker', data, { width, theme }), p = f.page;
  assert.equal(await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).count(), 1);
  assert.equal(await p.getByRole('button', { name: '手动填写配置', exact: true }).count(), 1);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 0);
  assert.equal(await p.getByRole('button', { name: '寄存文件', exact: true }).count(), 0);
  assert.equal(await p.getByRole('button', { name: '取件', exact: true }).count(), 1);
  await validate(f, 'locker-first-connection');
  await p.getByRole('button', { name: '手动填写配置', exact: true }).click();
  await p.getByRole('button', { name: '保存存储配置', exact: true }).click();
  await p.getByRole('alert').filter({ hasText: '请填写完整' }).waitFor();
  const fields = { '存储端点 (Endpoint)': config('manual').endpoint, '存储桶名称 (Bucket)': 'synthetic-manual-locker', '区域 (Region)': 'auto', '路径前缀 (Prefix)': 'manual-prefix/', 'Access Key ID': 'synthetic-manual-access', 'Secret Access Key': 'synthetic-manual-secret' };
  for (const [label, value] of Object.entries(fields)) await p.getByLabel(label, { exact: true }).fill(value);
  await p.getByRole('button', { name: '测试存储连接', exact: true }).click();
  await p.getByText('存储读写与测试对象清理已通过。', { exact: true }).waitFor();
  await p.getByRole('button', { name: '保存存储配置', exact: true }).click();
  await p.getByText('寄存柜存储配置已保存。', { exact: true }).waitFor();
  await p.getByLabel('取件服务地址', { exact: true }).fill('https://synthetic-manual-worker.example.invalid');
  await p.getByLabel('共享密钥', { exact: true }).fill('synthetic-manual-worker-secret');
  await p.getByRole('button', { name: '检测服务协议', exact: true }).click();
  await p.getByText('服务协议检测通过；保存后可继续检测密钥和存储绑定。', { exact: true }).waitFor();
  await p.getByRole('button', { name: '保存取件服务', exact: true }).click();
  await p.getByText('取件服务已保存，请检测完整连接。', { exact: true }).waitFor();
  await p.getByRole('button', { name: '检测连接', exact: true }).click();
  await p.getByText('存储、服务协议、共享密钥与桶绑定已验证。', { exact: true }).waitFor();
  assert.equal(data.storage.config.bucket, 'synthetic-manual-locker');
  assert.equal(data.storage.source, 'independent');
  assert.equal(data.syncConfig, null);
  assert.equal(data.calls.some(call => call.command.startsWith('cloudflare_') || call.command.startsWith('locker_deploy_')), false, 'manual setup cannot depend on CLI/OAuth');
  assert.equal(count(data, 'save_cloud_sync_config'), 0);
  assert.equal(await p.getByLabel('Secret Access Key', { exact: true }).inputValue(), '');
  assert.equal(await p.getByLabel('共享密钥', { exact: true }).inputValue(), '');
  await validate(f, 'locker-manual-complete', p.locator('.locker-connection'));
  await p.getByRole('button', { name: '返回寄存柜', exact: true }).click();
  await p.getByRole('button', { name: '连接设置', exact: true }).waitFor();
  assert.equal(await p.locator('.locker-v2-statusbar').count(), 1);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 1);
  assert.equal(await p.getByRole('button', { name: '寄存文件', exact: true }).count(), 1);
  await validate(f, 'locker-connected-workbench');
  await f.context.close();
}

async function lockerChoice(browser, origin, reuse) {
  const data = fixture({ beginPhase: 'ready' }), f = await open(browser, origin, 'locker', data), p = f.page;
  const originalSync = structuredClone(data.syncConfig);
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  await p.getByRole('radio', { name: /沿用云同步存储/ }).waitFor();
  await p.getByRole('radio', { name: reuse ? /沿用云同步存储/ : /新建寄存柜专用桶/ }).check();
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接文件寄存柜', exact: true });
  if (!reuse) await dialog.getByLabel('新存储桶名称', { exact: true }).fill('synthetic-separate-locker');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  await p.getByText('寄存柜连接已配置。', { exact: true }).waitFor();
  assert.equal(data.request.storageMode, reuse ? 'reuseSync' : 'new');
  assert.equal(data.storage.source, reuse ? 'sync' : 'independent');
  assert.deepEqual(data.syncConfig, originalSync);
  assert.equal(count(data, 'save_cloud_sync_config'), 0);
  assert.equal(count(data, 'locker_storage_save'), 1);
  await validate(f, reuse ? 'locker-reuse-sync' : 'locker-new-dedicated-bucket', p.locator('.locker-connection'));
  await f.context.close();
}

async function lateResult(browser, origin, lock) {
  const data = fixture({ beginPhase: 'ready' });
  let release; data.holdResult = new Promise(resolve => { release = resolve; });
  const f = await open(browser, origin, 'sync', data), p = f.page;
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill('synthetic-delayed-result');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await until(() => count(data, 'cloudflare_setup_result') === 1, 'held result request');
  if (lock) {
    await p.evaluate(() => window.__cfUiSession(false, 'qa-other-workspace'));
  } else {
    await dialog.getByRole('button', { name: '关闭', exact: true }).last().click();
    await syncField(p, 'bucket').fill('user-edited-bucket');
    await syncField(p, 'prefix').fill('user-edited-prefix/');
  }
  release();
  await dialog.waitFor({ state: 'detached' });
  await p.waitForTimeout(120);
  if (lock) assert.equal(await syncField(p, 'bucket').inputValue(), '');
  else { assert.equal(await syncField(p, 'bucket').inputValue(), 'user-edited-bucket'); assert.equal(await syncField(p, 'prefix').inputValue(), 'user-edited-prefix/'); }
  assert.equal(count(data, 'save_cloud_sync_config'), 0);
  assert.deepEqual(data.errors, []);
  results.push({ scenario: lock ? 'late-result-after-vault-switch-is-dropped' : 'late-result-after-close-preserves-edited-draft', passed: true, evidence: 'Actual React with delayed synthetic IPC result' });
  await f.context.close();
}

async function accountAndKeyboard(browser, origin) {
  const data = fixture({ beginPhase: 'selecting_account' }), f = await open(browser, origin, 'sync', data), p = f.page;
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  const select = dialog.getByLabel('选择本次使用的账号', { exact: true });
  await select.waitFor();
  assert.equal(await dialog.getByRole('button', { name: '继续', exact: true }).isDisabled(), true);
  await select.selectOption(OTHER_ACCOUNT);
  await dialog.getByRole('button', { name: '继续', exact: true }).click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  assert.equal(data.task.accountId, OTHER_ACCOUNT);
  await dialog.getByRole('button', { name: '稍后继续', exact: true }).last().focus();
  await p.keyboard.press('Tab');
  assert.equal(await dialog.evaluate(element => element.contains(document.activeElement)), true);
  await p.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  assert.equal(count(data, 'cloudflare_setup_cancel'), 0);
  assert.deepEqual(data.errors, []);
  results.push({ scenario: 'explicit-account-choice-and-dialog-keyboard-focus', passed: true, evidence: 'Actual React with synthetic accounts' });
  await f.context.close();
}

async function authorizationScopeHint(browser, origin) {
  const data = fixture({ beginPhase: 'authorizing' }), f = await open(browser, origin, 'sync', data), p = f.page;
  assert.equal(await p.getByText(/Account API Token Provisioning/).count(), 0, 'sensitive-scope help is not permanent page copy');
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByText(/Account API Token Provisioning/).waitFor();
  await validate(f, 'cloudflare-sensitive-scope-guidance', dialog);
  await dialog.getByRole('button', { name: '稍后继续', exact: true }).last().click();
  assert.equal(await p.getByText(/Account API Token Provisioning/).count(), 0);
  await f.context.close();
}

async function cancelledTaskResume(browser, origin) {
  const data = fixture(), f = await open(browser, origin, 'sync', data), p = f.page;
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill('synthetic-cancel-resume');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  const taskId = data.task.taskId;
  await dialog.getByRole('button', { name: '取消任务', exact: true }).click();
  await dialog.getByRole('heading', { name: '任务已取消', exact: true }).waitFor();
  assert.equal(data.task.canResume, true, 'cancel keeps the backend checkpoint resumable');
  assert.equal(await dialog.getByRole('button', { name: '继续', exact: true }).isEnabled(), true);
  assert.equal(await dialog.getByRole('button', { name: '开始新的配置', exact: true }).isEnabled(), true);
  await validate(f, 'cancelled-task-offers-resume-and-new', dialog);
  data.activated = true;
  await dialog.getByRole('button', { name: '继续', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  assert.equal(data.task.taskId, taskId);
  assert.equal(count(data, 'cloudflare_setup_start'), 1, 'resume cannot create a second setup task');
  assert.equal(count(data, 'cloudflare_setup_continue'), 1);
  assert.equal(data.calls.find(call => call.command === 'cloudflare_setup_continue').args.taskId, taskId);
  assert.equal(await syncField(p, 'bucket').inputValue(), 'synthetic-cancel-resume');
  assert.equal(count(data, 'save_cloud_sync_config'), 0);
  assert.deepEqual(data.errors, []);
  results.push({ scenario: 'cancelled-task-resumes-original-checkpoint-and-fills-draft', passed: true, evidence: 'Actual React with backend-compatible cancelled/canResume synthetic state' });
  await f.context.close();
}

async function cancelledTaskNew(browser, origin, canResume) {
  const data = fixture();
  data.task = snapshot(data, { target: 'sync', storageMode: 'new', bucketName: 'synthetic-cancelled-old' });
  data.task.phase = 'cancelled'; data.task.canResume = canResume;
  const oldTaskId = data.task.taskId;
  const f = await open(browser, origin, 'sync', data), p = f.page;
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  const dialog = p.getByRole('dialog', { name: '连接云同步存储', exact: true });
  await dialog.getByRole('heading', { name: '任务已取消', exact: true }).waitFor();
  assert.equal(await dialog.getByRole('button', { name: '继续', exact: true }).count(), canResume ? 1 : 0);
  await dialog.getByRole('button', { name: '开始新的配置', exact: true }).click();
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill('synthetic-replacement-task');
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  assert.notEqual(data.task.taskId, oldTaskId);
  assert.equal(count(data, 'cloudflare_setup_start'), 1);
  assert.equal(count(data, 'cloudflare_setup_continue'), 0, 'start new is not a hidden resume');
  assert.equal(data.task.bucketName, 'synthetic-replacement-task');
  assert.deepEqual(data.errors, []);
  results.push({ scenario: 'cancelled-task-can-start-new-configuration', canResume, passed: true, evidence: 'Actual React with synthetic cancelled task' });
  await f.context.close();
}

async function cancelledForeignTask(browser, origin, target, cancelWhileOpen) {
  const data = fixture();
  const foreign = target === 'sync' ? 'locker' : 'sync';
  data.task = snapshot(data, { target: foreign, storageMode: 'new', bucketName: 'synthetic-other-target' });
  data.task.phase = cancelWhileOpen ? 'authorizing' : 'cancelled';
  data.task.running = cancelWhileOpen;
  data.task.canResume = true;
  const foreignId = data.task.taskId;
  const f = await open(browser, origin, target === 'sync' ? 'sync' : 'locker', data), p = f.page;
  await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  if (target === 'locker') {
    await p.getByRole('radio', { name: /新建寄存柜专用桶/ }).check();
    await p.getByRole('button', { name: '连接 Cloudflare', exact: true }).click();
  }
  const dialog = p.getByRole('dialog', { name: target === 'sync' ? '连接云同步存储' : '连接文件寄存柜', exact: true });
  if (cancelWhileOpen) {
    await dialog.getByText(/另一个 .* 接入任务尚未结束/).waitFor();
    data.task.phase = 'cancelled'; data.task.running = false;
  }
  await dialog.getByLabel('新存储桶名称', { exact: true }).waitFor();
  assert.equal(await dialog.getByText(/另一个 .* 接入任务尚未结束/).count(), 0, 'a cancelled foreign task must release the entry');
  await dialog.getByLabel('新存储桶名称', { exact: true }).fill(`synthetic-${target}-after-cancel`);
  await dialog.getByRole('button', { name: '连接并配置', exact: true }).click();
  await dialog.getByRole('button', { name: '我已开通，继续', exact: true }).waitFor();
  assert.notEqual(data.task.taskId, foreignId);
  assert.equal(data.task.target, target);
  assert.equal(count(data, 'cloudflare_setup_continue'), 0, 'must not resume the other feature task');
  await validate(f, `cancelled-foreign-${foreign}-unblocks-${target}${cancelWhileOpen ? '-live' : ''}`, dialog);
  await f.context.close();
}

function lockerRecord() {
  return { id: '00000000-0000-4000-8000-000000000045', name: '验收项目交接.pdf', originalName: '验收项目交接.pdf', mime: 'application/pdf', size: 24576, createdAt: new Date().toISOString(), expireAt: new Date(Date.now() + 86400000).toISOString(), maxPulls: 3, pullsLeft: 2, share: null, accessStatus: 'active', cleanupStatus: 'none', syncStatus: 'confirmed', legacy: false, endedAt: null, lastError: null };
}

async function partiallyConfiguredLocker(browser, origin) {
  const data = fixture({ configured: true });
  data.worker.baseUrl = ''; data.worker.hasSecret = false;
  Object.assign(data.connection, { serviceConfigured: false, serviceReady: false, serviceVerified: false, protocolVersion: null });
  const f = await open(browser, origin, 'locker', data, { width: 390, theme: 'navy' }), p = f.page;
  await p.getByText(/有限次数领取与网页分享需要新版取件服务/).waitFor();
  assert.equal(await p.getByText(/有限次数领取与网页分享需要新版取件服务/).count(), 1);
  assert.equal(await p.locator('.locker-v2-statusbar').count(), 1);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 1);
  assert.equal(await p.getByRole('button', { name: '寄存文件', exact: true }).count(), 1);
  assert.equal(await p.getByText('云存储与取件服务已验证', { exact: true }).count(), 0);
  assert.equal(await p.locator('.locker-first-connection').count(), 0, 'configured storage must not be presented as first connection');
  assert.equal(count(data, 'cloudflare_setup_start'), 0);
  await validate(f, 'locker-storage-only-partial-connection');
  await f.context.close();
}

async function populatedLocker(browser, origin) {
  const data = fixture({ configured: true, entries: [lockerRecord()] });
  const f = await open(browser, origin, 'locker', data, { width: 390, theme: 'navy' }), p = f.page;
  const row = p.locator('.locker-v2-file-row').filter({ hasText: '验收项目交接.pdf' });
  await row.waitFor();
  assert.equal(await p.locator('.locker-v2-file-row').count(), 1);
  assert.equal(await row.getByText('剩余 2 / 3 次领取', { exact: true }).count(), 1);
  assert.equal(await row.getByRole('button', { name: '查看详情', exact: true }).count(), 1);
  assert.equal(await p.getByText('还没有寄存文件', { exact: true }).count(), 0);
  assert.equal(await p.getByRole('button', { name: '寄存文件', exact: true }).count(), 1);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 1);
  await validate(f, 'locker-populated-workbench');
  await f.context.close();
}

async function listFailureLocker(browser, origin) {
  const data = fixture({ configured: true, listError: 'Synthetic locker list unavailable' });
  const f = await open(browser, origin, 'locker', data, { width: 980, theme: 'navy' }), p = f.page;
  const alert = p.getByRole('alert').filter({ hasText: 'Synthetic locker list unavailable' });
  await alert.waitFor();
  assert.equal(await p.getByText('还没有寄存文件', { exact: true }).count(), 0, 'failed initial loading is not an empty list');
  assert.equal(await p.locator('.locker-first-connection').count(), 0);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 1);
  await p.locator('#root').screenshot({ path: path.join(out, 'locker-initial-list-failure-980-navy.png') });
  data.listError = null; data.entries = [lockerRecord()];
  await alert.getByRole('button', { name: '刷新', exact: true }).click();
  await p.locator('.locker-v2-file-row').filter({ hasText: '验收项目交接.pdf' }).waitFor();
  assert.equal(await alert.count(), 0);
  data.listError = 'Synthetic locker list unavailable';
  await p.getByRole('button', { name: '刷新', exact: true }).click();
  await alert.waitFor();
  assert.equal(await p.locator('.locker-v2-file-row').filter({ hasText: '验收项目交接.pdf' }).count(), 1, 'failed refresh preserves previously loaded records');
  assert.equal(await p.getByText('还没有寄存文件', { exact: true }).count(), 0);
  assert.equal(await p.locator('.locker-v2-statusbar').count(), 1);
  assert.equal(await p.getByRole('button', { name: '连接设置', exact: true }).count(), 1);
  await validate(f, 'locker-list-failure-keeps-cache-and-never-claims-empty');
  await f.context.close();
}

async function main() {
  fs.mkdirSync(out, { recursive: true }); fs.mkdirSync(work, { recursive: true });
  assert(!fs.existsSync(entry), 'refuse to replace an existing test entry');
  fs.writeFileSync(entry, `import {createElement as h} from 'react';\nimport {createRoot} from 'react-dom/client';\nimport {MemoryRouter} from 'react-router-dom';\nimport {SyncView} from './src/pages/Sync.shared';\nimport {ToolsLockerPage} from './src/pages/tools/ToolsLockerPage';\nimport {useApp} from './src/store';\nimport './src/index.css';\nimport './src/lib/i18n';\nuseApp.setState({writesLocked:false,status:{initialized:true,unlocked:true,workspaceId:'qa-cloudflare-workspace',workspacePath:'synthetic-cloudflare-workspace',autoLockMinutes:0,launchAtLogin:false,graceDays:0,graceActive:false,graceExpiresAt:null,closeAction:null}});\nwindow.__cfUiSession=(unlocked,workspaceId)=>useApp.setState({status:{...useApp.getState().status,unlocked,workspaceId},securityGate:{...useApp.getState().securityGate,generation:useApp.getState().securityGate.generation+1,covered:!unlocked}});\nconst screen=new URLSearchParams(location.search).get('screen');\ncreateRoot(document.getElementById('root')).render(h(MemoryRouter,{initialEntries:[screen==='sync'?'/sync':'/tools/locker']},screen==='sync'?h(SyncView,{variant:'desktop'}):h(ToolsLockerPage)));\n`, { flag: 'wx' });
  const previousCwd = process.cwd();
  process.chdir(app);
  let server, browser;
  try {
    const { createServer } = await import(pathToFileURL(path.join(app, 'node_modules/vite/dist/node/index.js')).href);
    server = await createServer({ root: app, configFile: path.join(app, 'vite.config.ts'), cacheDir: path.join(root, '.xiaojiu/cloudflare-ui/vite-cache'), optimizeDeps: { entries: [], noDiscovery: true, include: ['react', 'react/jsx-runtime', 'react/jsx-dev-runtime', 'react-dom/client', 'react-router-dom', 'react-i18next', 'i18next', 'lucide-react', 'zustand', '@tauri-apps/api/core', '@tauri-apps/api/event', '@tauri-apps/api/webviewWindow', '@tauri-apps/plugin-dialog', 'jsqr', 'qrcode-generator'] }, server: { host: '127.0.0.1', port: 0, strictPort: false, hmr: false, watch: null }, clearScreen: false });
    await server.listen();
    const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
    console.log(`Task-owned UI server: ${origin}`);
    browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true, args: ['--disable-features=LocalNetworkAccessChecks'] });
    for (const width of [980, 390]) for (const theme of ['light', 'dark', 'navy']) {
      await activationFlow(browser, origin, width, theme);
      await manualFlow(browser, origin, width, theme);
    }
    await lockerChoice(browser, origin, true);
    await lockerChoice(browser, origin, false);
    await lateResult(browser, origin, false);
    await lateResult(browser, origin, true);
    await accountAndKeyboard(browser, origin);
    await authorizationScopeHint(browser, origin);
    await cancelledTaskResume(browser, origin);
    await cancelledTaskNew(browser, origin, true);
    await cancelledTaskNew(browser, origin, false);
    await cancelledForeignTask(browser, origin, 'sync', false);
    await cancelledForeignTask(browser, origin, 'locker', true);
    await partiallyConfiguredLocker(browser, origin);
    await populatedLocker(browser, origin);
    await listFailureLocker(browser, origin);
    const report = { date: new Date().toISOString(), kind: 'synthetic-ipc-browser', scope: 'Current React CloudflareSetup, SyncView, and ToolsLockerPage/LockerConnectionSettings. No real Cloudflare, vault, billing, or CLI operations.', browser: await browser.version(), result: 'passed', results };
    fs.writeFileSync(path.join(out, 'ui-results.json'), JSON.stringify(report, null, 2) + '\n');
    console.log(JSON.stringify({ result: report.result, scenarios: results.length, out }, null, 2));
  } catch (error) {
    if (lastPage && !lastPage.isClosed()) {
      await lastPage.screenshot({ path: path.join(out, 'last-failure.png'), fullPage: true }).catch(() => {});
      fs.writeFileSync(path.join(out, 'last-failure-page.txt'), await lastPage.locator('body').innerText().catch(() => 'unavailable'));
    }
    fs.writeFileSync(path.join(out, 'ui-results.json'), JSON.stringify({ date: new Date().toISOString(), kind: 'synthetic-ipc-browser', result: 'failed', error: String(error), results, diagnostics: diagnostics.map(({ screen, width, theme, data }) => ({ screen, width, theme, errors: data.errors, failures: data.failures, unexpected: data.unexpected, calls: data.calls.map(call => call.command) })) }, null, 2) + '\n');
    throw error;
  } finally {
    if (browser) await browser.close();
    if (server) await server.close();
    process.chdir(previousCwd);
    fs.rmSync(entry, { force: true });
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
