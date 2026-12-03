// Exercises actual React pages with synthetic IPC in an isolated browser context.
// No native vault, user clipboard, cloud credentials or system settings are used.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || path.join(process.env.LOCALAPPDATA, 'GitKeymasterDev/design-tools/node_modules/playwright-core'));
const origin = process.env.GKM_UI_URL || 'http://127.0.0.1:15329';
const out = path.resolve(process.env.GKM_UI_COPY_OUT || '.xiaojiu/ui-copy/evidence');
fs.mkdirSync(out, { recursive: true });
const harnessFiles = new Set();
const zh = require('../app/src/locales/zh.json');
const en = require('../app/src/locales/en.json');
const screens = {
  settings: ['Settings.shared', 'SettingsView'], mobileSettings: ['Settings.mobile', 'SettingsMobile'],
  overview: ['Overview.desktop', 'OverviewDesktop'], mobileOverview: ['Overview.mobile', 'OverviewMobile'],
  accounts: ['Accounts.desktop', 'AccountsDesktop'], mobileAccounts: ['Accounts.mobile', 'AccountsMobile'],
  totp: ['Totp.desktop', 'TotpDesktop'], mobileTotp: ['Totp.mobile', 'TotpMobile'],
  files: ['Files.desktop', 'FilesDesktop'], mobileFiles: ['Files.mobile', 'FilesMobile'],
  notes: ['Notes.desktop', 'NotesDesktop'], sync: ['Sync.shared', 'SyncView'],
  tools: ['tools/ToolsHub', 'ToolsHub'], password: ['tools/ToolsPasswordPage', 'ToolsPasswordPage'],
  crypto: ['tools/ToolsCryptoPage', 'ToolsCryptoPage'], certs: ['tools/ToolsCertsPage', 'ToolsCertsPage'],
  beam: ['tools/ToolsFileBeamPage', 'ToolsFileBeamPage'], ssh: ['tools/ToolsSshKeyPage', 'ToolsSshKeyPage'],
  identity: ['NewIdentity', 'NewIdentity'], init: ['Init.desktop', 'InitDesktop'], unlock: ['Unlock.desktop', 'UnlockDesktop'],
};
const now = '2026-12-03T00:00:00Z';
const syncSettings = { minutes: 30, defaultMinutes: 30, syncAttachmentsWifiOnly: true, syncAttachmentsManualOnly: false, lastAutoSyncAt: now, lastAutoSyncMessage: null };
const cloudStatus = { localIdentityCount: 0, localKeyCount: 0, localRepoCount: 0, remoteExists: true, headerReady: true, status: 'synced', remoteUpdatedAt: now };
const snapshots = [{ id: 'synthetic-snapshot', createdAt: now, clientName: 'QA', identityCount: 0, keyCount: 0, repoCount: 0, isRecent: true }];

async function open(browser, screen, { width = 980, mobile = false, locale = 'zh', theme = 'light' } = {}) {
  const context = await browser.newContext({ viewport: { width, height: 850 }, hasTouch: mobile, isMobile: mobile, locale: locale === 'zh' ? 'zh-CN' : 'en-US' });
  const page = await context.newPage();
  const errors = [], calls = [], unexpected = [];
  page.setDefaultTimeout(15000);
  page.on('pageerror', e => { errors.push(e.message); console.error('PAGE', screen, e.message); });
  page.on('console', message => { if (message.type() === 'error') { errors.push(message.text()); console.error('CONSOLE', screen, message.text()); } });
  page.on('requestfailed', request => console.error('REQUEST', request.url(), request.failure()?.errorText));
  await page.exposeFunction('__uiCopyInvoke', async (cmd, args) => {
    calls.push({ cmd, args });
    if (cmd.startsWith('plugin:event|')) return 1;
    if (['account_list', 'totp_list', 'note_list', 'file_list'].includes(cmd)) return { entries: [], groups: [], usageBytes: 0 };
    if (['icon_list_builtin', 'list_identities', 'list_keys', 'list_managed_repos'].includes(cmd)) return [];
    if (cmd === 'get_ui_locale') return locale;
    if (cmd === 'get_reveal_settings') return { revealGraceMinutes: 5, clipboardClearSeconds: 20, accountHistoryLimit: 10 };
    if (cmd === 'get_screen_capture_settings') return { allowScreenshots: false, capability: 'exclude' };
    if (cmd === 'biometric_status') return { available: true, enabled: false, kind: 'fingerprint', strong: true, stale: false };
    if (cmd === 'security_checklist') return { checkedAt: now, level: 'safe', items: [] };
    if (cmd === 'git_pat_status') return { configured: false };
    if (cmd === 'gh_cli_status') return { installed: false, loggedIn: false, login: null, host: 'github.com', version: null, compatible: false, supportedVersions: ['2.105.0', '2.106.0'], verification: 'unknown', accounts: [], savedAccounts: [], savedVerification: null, environmentSource: null, configRoot: null, errorClass: 'notInstalled', checkedAt: 1, identityAssurance: 'none' };
    if (cmd === 'gh_cli_login_state') return null;
    if (cmd === 'github_connections_list') return { configured: false, supported: true, connections: [], pendingCleanupCount: 0, recoverableAttempts: 0 };
    if (cmd === 'configuration_migration_inventory') return { state: 'ready', blocking: false, targetPath: 'fixture-config', problem: null, candidates: [], transactions: [], workspaces: [] };
    if (cmd === 'get_clipboard_watch') return false;
    if (cmd === 'get_update_source') return { kind: 'github', repo: null, includePrerelease: false };
    if (cmd === 'get_last_update_check' || cmd === 'get_network_proxy') return null;
    if (cmd === 'get_auto_check_update') return false;
    if (cmd === 'plugin:app|version') return '1.14.0';
    if (cmd === 'get_cloud_sync_page') return { config: { endpoint: 'https://qa.example.invalid', bucket: 'synthetic', region: 'auto', accessKeyId: '', secretAccessKey: '', prefix: 'qa/' }, autoSync: syncSettings, status: cloudStatus, snapshots, remoteFresh: true };
    if (cmd === 'get_auto_sync_settings') return syncSettings;
    if (cmd === 'get_cloud_sync_status') return cloudStatus;
    if (cmd === 'list_cloud_snapshots') return snapshots;
    if (cmd === 'read_ssh_config') return { blocks: [], issues: [], raw: '', path: 'synthetic' };
    if (cmd === 'agent_status') return { running: false, keys: [] };
    if (cmd === 'qr_history_list') return { scanned: [], generated: [] };
    if (cmd === 'plugin:dialog|open') return null;
    unexpected.push(cmd);
    throw Error(`Unexpected synthetic IPC: ${cmd}`);
  });
  await page.addInitScript(({ locale, theme }) => {
    localStorage.setItem('gam.uiLocale', locale);
    localStorage.setItem('gam.theme', theme);
    window.__TAURI_INTERNALS__ = { invoke: (cmd, args) => window.__uiCopyInvoke(cmd, args), transformCallback: () => 1, unregisterCallback: () => {}, convertFileSrc: x => x };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    window.__outerEsc = 0;
    window.addEventListener('keydown', e => { if (e.key === 'Escape') window.__outerEsc++; });
  }, { locale, theme });
  const component = screen === 'help' ? `
    const { PageHead, Card, FieldLabel, InfoTip } = await import('/src/ui/common.tsx');
    const content = h('div', { className: 'stack-lg' },
      h('button', { type: 'button', id: 'outside' }, 'Outside'),
      h(PageHead, { title: 'Help audit' }),
      h(Card, { title: 'Preferences', help: 'Card explanation' },
        h(FieldLabel, { name: 'First', tip: 'First explanation' }),
        h('input', { className: 'input', 'aria-label': 'Value' }),
        h(FieldLabel, { name: 'Second', tip: 'Second explanation' })),
      h('div', { style: { display: 'flex', justifyContent: 'flex-end' } }, h(InfoTip, { label: 'Edge' }, 'An explanation at the right edge that must wrap and stay within the viewport.')));
  ` : `const { ${screens[screen][1]}: Screen } = await import('/src/pages/${screens[screen][0]}.tsx'); const content = h(Screen, {variant: '${mobile ? 'mobile' : 'desktop'}'});`;
  // Let Vite resolve bare imports so the harness and app share the same Router/React instances.
  const harnessName = `.ui-copy-${randomUUID()}.tsx`;
  const harnessPath = path.resolve('app', harnessName);
  fs.writeFileSync(harnessPath, `
    import React from 'react';
    import {createRoot} from 'react-dom/client';
    import {MemoryRouter} from 'react-router-dom';
    await import('/src/lib/i18n.ts');
    document.documentElement.dataset.platform = '${mobile ? 'mobile' : 'desktop'}';
    document.documentElement.dataset.theme = '${theme}';
    if (${mobile}) await import('/src/styles/mobile.css');
    const {useApp} = await import('/src/store.ts');
    useApp.setState({ status: { initialized:true, unlocked:true, workspaceId:'synthetic', workspacePath:'synthetic', autoLockMinutes:5, graceDays:0, launchAtLoginSupported:true, launchAtLogin:false, closeAction:null }, writesLocked:false, loading:false });
    const {LocaleProvider} = await import('/src/lib/locale.tsx');
    const h=React.createElement;
    ${component}
    createRoot(document.getElementById('root')).render(h(MemoryRouter, null, h(LocaleProvider, null, content)));
    window.__uiCopyReady = true;
  `, { flag: 'wx' });
  harnessFiles.add(harnessPath);
  await page.route('**/__ui-copy*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/src/index.css"></head><body style="overflow:auto"><main id="root" style="padding:16px;max-width:1120px;margin:auto"></main><script type="module">
    import RefreshRuntime from '/@react-refresh'; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$=()=>{}; window.$RefreshSig$=()=>type=>type; window.__vite_plugin_react_preamble_installed__=true;
    await import('/${harnessName}');
  </script></body></html>` }));
  await page.goto(`${origin}/__ui-copy?platform=${mobile ? 'mobile' : 'desktop'}`);
  await page.waitForFunction(() => window.__uiCopyReady && document.getElementById('root').childElementCount > 0);
  return { page, context, errors, calls, unexpected };
}

async function fit(page, label) {
  const size = await page.evaluate(() => ({ width: innerWidth, scroll: document.documentElement.scrollWidth }));
  assert(size.scroll <= size.width + 1, `${label}: horizontal overflow ${JSON.stringify(size)}`);
  for (const tip of await page.getByRole('tooltip').all()) {
    const b = await tip.boundingBox(), v = page.viewportSize();
    assert(b.x >= 0 && b.y >= 0 && b.x + b.width <= v.width + 1 && b.y + b.height <= v.height + 1, `${label}: tooltip out of viewport`);
  }
}
async function done(test) {
  assert.deepEqual(test.errors, []);
  assert.deepEqual(test.unexpected, []);
  await test.context.close();
}

(async () => {
  // Routed fixture documents need localhost access for Vite's dev websocket.
  // This flag is confined to the disposable browser, with no user profile/data.
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true, args: ['--disable-features=LocalNetworkAccessChecks'] });
  const results = [];
  try {
    for (const mobile of [false, true]) {
      const test = await open(browser, 'help', { width: mobile ? 320 : 980, mobile });
      const p = test.page, first = p.getByRole('button', { name: 'First说明', exact: true }), second = p.getByRole('button', { name: 'Second说明', exact: true });
      assert.equal(await p.getByRole('tooltip').count(), 0);
      assert.equal(await p.locator('.page-head-main > .muted').count(), 0);
      if (!mobile) {
        await first.hover(); await p.getByRole('tooltip').waitFor();
        await p.getByRole('tooltip').hover();
        assert.equal(await p.getByRole('tooltip').innerText(), 'First explanation');
        await p.getByRole('textbox', { name: 'Value' }).hover();
        await p.getByRole('tooltip').waitFor({ state: 'detached' });
        await p.getByRole('textbox', { name: 'Value' }).focus();
        await p.keyboard.press('Shift+Tab');
        assert.equal(await first.evaluate(el => el === document.activeElement), true);
        await p.getByRole('tooltip').waitFor();
        await p.keyboard.press('Escape');
        assert.equal(await p.getByRole('tooltip').count(), 0);
        assert.equal(await p.evaluate(() => window.__outerEsc), 0, 'Escape should only dismiss help');
      }
      await (mobile ? first.tap() : first.click());
      await p.getByRole('tooltip').waitFor();
      await (mobile ? first.tap() : first.click());
      assert.equal(await p.getByRole('tooltip').count(), 0, 'second click closes help');
      await (mobile ? first.tap() : first.click());
      await (mobile ? second.tap() : second.click());
      assert.equal(await p.getByRole('tooltip').count(), 1);
      assert.equal(await p.getByRole('tooltip').innerText(), 'Second explanation');
      await p.getByRole('button', { name: 'Outside', exact: true }).click();
      assert.equal(await p.getByRole('tooltip').count(), 0);
      await p.getByRole('button', { name: 'Edge说明', exact: true }).click();
      await fit(p, 'help');
      await p.setViewportSize({ width: 320, height: 640 }); await fit(p, 'resized help');
      await p.screenshot({ path: path.join(out, `help-${mobile ? 'touch' : 'keyboard'}.png`) });
      results.push(`help ${mobile ? 'touch' : 'hover/keyboard'}: default hidden, toggle, outside, one at a time, viewport`);
      await done(test);
    }

    for (const [width, mobile, locale, theme] of [[980,false,'zh','light'], [840,false,'en','dark'], [390,true,'zh','light'], [320,true,'en','dark']]) {
      const test = await open(browser, mobile ? 'mobileSettings' : 'settings', { width, mobile, locale, theme });
      const p = test.page, t = locale === 'zh' ? zh : en;
      const tipName = t.common.infoFor.replace('{{name}}', t.settings.notesAutoSave);
      assert.equal(await p.getByRole('tooltip').count(), 0);
      assert.equal(await p.getByText(t.settings.notesAutoSaveHint, { exact: true }).count(), 0);
      const before = await p.evaluate(() => localStorage.getItem('gam.notesAutoSave'));
      const tip = p.getByRole('button', { name: tipName, exact: true });
      await tip.click();
      await p.getByRole('tooltip').waitFor();
      assert.equal(await p.getByRole('tooltip').innerText(), t.settings.notesAutoSaveTip);
      assert.equal(await p.evaluate(() => localStorage.getItem('gam.notesAutoSave')), before, 'help must not toggle setting');
      await fit(p, 'settings help'); await p.keyboard.press('Escape');
      await fit(p, 'settings');
      await p.screenshot({ path: path.join(out, `settings-${width}-${locale}.png`), fullPage: true });
      if (!mobile) {
        for (const tab of ['security', 'workspace', 'about']) {
          await p.getByRole('button', { name: t.settings.nav[tab], exact: true }).click();
          await fit(p, `settings ${tab}`);
        }
      }
      results.push(`settings ${width}px ${locale} ${theme}: help, no duplicate hint, layout and sections`);
      await done(test);
    }

    for (const screen of ['overview','accounts','totp','files','notes','tools','password','crypto','certs','beam','ssh','identity','init','unlock']) {
      const test = await open(browser, screen), p = test.page;
      assert.equal(await p.locator('.page-head-main > .muted').count(), 0);
      assert.equal(await p.getByRole('tooltip').count(), 0);
      await fit(p, screen);
      if (screen === 'tools') assert.equal(await p.locator('.tools-pick-desc').count(), 0);
      if (screen === 'password') {
        await p.getByRole('button', { name: zh.home.pwGenerate, exact: true }).click();
        assert((await p.locator('textarea').inputValue()).length > 0);
        assert(await p.getByRole('button', { name: zh.common.copyNamed.replace('{{name}}', zh.home.pwResult), exact: true }).isEnabled());
      }
      if (screen === 'accounts') {
        await p.locator('.empty-action button').click();
        assert(await p.locator('input').count() > 1, 'empty state opens account editor');
      }
      if (screen === 'totp') {
        await p.locator('.empty-action button').click();
        assert(await p.locator('input').count() > 1, 'empty state opens authenticator editor');
      }
      await p.screenshot({ path: path.join(out, `${screen}-desktop.png`), fullPage: true });
      results.push(`${screen}: rendered real page, concise header, usable actions, no overflow`);
      await done(test);
    }
    for (const screen of ['mobileOverview','mobileAccounts','mobileTotp','mobileFiles']) {
      const test = await open(browser, screen, { width: 390, mobile: true });
      await fit(test.page, screen);
      assert.equal(await test.page.locator('.m-tool-card-desc').count(), 0);
      await test.page.screenshot({ path: path.join(out, `${screen}.png`), fullPage: true });
      results.push(`${screen}: real mobile page layout`);
      await done(test);
    }
    for (const width of [980, 390]) {
      const test = await open(browser, 'sync', { width, mobile: width < 500 }), p = test.page;
      await p.getByRole('button', { name: zh.syncPage.checkStatus, exact: true }).waitFor();
      assert.equal(await p.getByText(zh.syncPage.statusHint, { exact: true }).count(), 0);
      await fit(p, 'sync');
      await p.getByRole('button', { name: width < 500 ? zh.syncPage.offlineTab : zh.syncPage.offlinePack, exact: true }).click();
      await p.getByRole('button', { name: zh.syncPage.browse, exact: true }).waitFor();
      await p.getByText(zh.syncPage.exportAccessPwHint, { exact: true }).waitFor();
      await fit(p, 'backup');
      await p.screenshot({ path: path.join(out, `backup-${width}.png`), fullPage: true });
      results.push(`sync and backup ${width}px: concise headings, clear actions, credential warning retained`);
      await done(test);
    }
    fs.writeFileSync(path.join(out, 'ui-copy-check.json'), JSON.stringify({ at: new Date().toISOString(), scope: 'Actual React UI, isolated synthetic IPC, no native or cloud validation', results }, null, 2));
    console.log(JSON.stringify({ passed: results.length, results }, null, 2));
  } finally {
    await browser.close();
    for (const filename of harnessFiles) fs.rmSync(filename, { force: true });
  }
})().catch(e => { console.error(e); process.exitCode = 1; });
