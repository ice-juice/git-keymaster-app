// Real React components + synthetic IPC. No GitHub, OS keychain, or user vault.
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || path.join(process.env.LOCALAPPDATA, 'GitKeymasterDev/design-tools/node_modules/playwright-core'));
const origin = process.env.GKM_OAUTH_TEST_URL || 'http://127.0.0.1:15279';
const out = path.resolve(process.env.GKM_OAUTH_TEST_OUT || 'docs/evidence/native-github-oauth');
fs.mkdirSync(out, { recursive: true });
const account = { id: '42', login: 'alice', name: 'Alice' };
const connection = () => ({ id: '20000000-0000-4000-8000-000000000002', user: account, capabilities: { organizations: true, uploadPublicKey: true },
  scopes: ['read:org', 'write:public_key'], state: 'connected', bound: true, bindingCount: 1, lastVerifiedAt: Math.floor(Date.now()/1000), expiresAt: null, matchesBuild: true });
const key = { id: '30000000-0000-4000-8000-000000000003', name: 'OAuth QA key', algorithm: 'ed25519', fingerprint: 'SHA256:synthetic-public-key',
  publicOpenssh: 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGZha2VrZXlmYWtla2V5ZmFrZWtleWZha2VrZXlmYWtla2V5 qa@example.test',
  bits: 256, hasPassphrase: false, weak: false, sourcePath: null, deployedPath: null, importedAt: '2026-12-03T00:00:00Z' };
const results = [];

async function setup(browser, width, language, mode = 'connections', overrides = {}) {
  const context = await browser.newContext({ viewport: { width, height: 900 }, locale: language === 'zh' ? 'zh-CN' : 'en-US' });
  const page = await context.newPage();
  const errors = [], calls = [];
  const state = { connections: mode === 'connections' ? [] : [connection()], configured: true, authorized: false, current: null, serial: 0, uploads: [], orgPages: [], ...overrides };
  page.on('pageerror', e => errors.push(e.message));
  await page.exposeFunction('__oauthInvoke', async (cmd, args = {}) => {
    calls.push({ cmd, args });
    if (cmd === 'github_connections_list') return { configured: state.configured, supported: true, connections: state.connections, pendingCleanupCount: 0, recoverableAttempts: 0 };
    if (cmd === 'github_device_start') {
      state.authorized = false;
      state.current = { id: `attempt-${++state.serial}`, phase: 'requestingCode', version: 1, userCode: null, verificationUri: null, expiresAt: null, user: null, error: null, connectionId: null };
      return state.current;
    }
    if (cmd === 'github_device_status') {
      if (!state.current || args.attemptId !== state.current.id) return { __error: { code: 'OAUTH_STALE_SESSION', message: 'stale' } };
      if (['cancelled', 'connected', 'failed'].includes(state.current.phase)) return state.current;
      state.current = { ...state.current, version: state.current.version + 1,
        phase: state.authorized ? 'awaitingConfirmation' : 'awaitingUser', userCode: state.authorized ? null : 'ABCD-1234',
        verificationUri: 'https://github.com/login/device', expiresAt: Math.floor(Date.now()/1000)+600, user: state.authorized ? account : null };
      return state.current;
    }
    if (cmd === 'github_device_cancel') { if (state.current?.id === args.attemptId) state.current = { ...state.current, phase: 'cancelled', userCode: null, user: null, version: state.current.version + 1 }; return state.current; }
    if (cmd === 'github_connection_confirm') {
      if (state.confirmError) {
        state.current = { ...state.current, phase: 'failed', userCode: null, version: state.current.version + 1, error: state.confirmError };
        return { __error: state.confirmError };
      }
      assert.equal(args.expectedGithubUserId, '42'); state.connections = [connection()];
      state.current = { ...state.current, phase: 'connected', version: state.current.version + 1, connectionId: state.connections[0].id };
      return state.connections[0];
    }
    if (cmd === 'github_connection_verify') { state.connections = [connection()]; return state.connections[0]; }
    if (cmd === 'github_connections_recover') { state.connections = [{ ...connection(), bound: false, bindingCount: 0 }]; return { recovered: 1, unavailable: 0 }; }
    if (cmd === 'github_connection_bind') { assert.equal(args.expectedGithubUserId, '42'); state.connections = [connection()]; return state.connections[0]; }
    if (cmd === 'github_connections_cleanup') { assert.equal(args.includeOrphans, true); return 0; }
    if (cmd === 'github_connection_disconnect') { assert.equal(args.mode, 'device'); state.connections = []; return null; }
    if (cmd === 'github_public_key_add') {
      assert.equal(args.connectionId, connection().id); assert.equal(args.expectedGithubUserId, '42'); assert.equal(args.keyId, key.id);
      assert.equal(args.expectedFingerprint, key.fingerprint, 'upload must carry the fingerprint shown in confirmation');
      state.uploads.push(args);
      return { operationId: args.operationId, outcome: state.uploads.length === 1 ? 'unknown' : 'alreadyPresent', account, fingerprint: key.fingerprint,
        error: state.uploads.length === 1 ? { code: 'OAUTH_WRITE_UNKNOWN', message: 'Result unknown' } : null };
    }
    if (cmd === 'github_orgs_list') {
      assert.equal(args.connectionId, connection().id); state.orgPages.push(args.page);
      return args.page === 1 ? { organizations: [{ id: '1', login: 'Existing' }, { id: '2', login: 'NewOrg' }], nextPage: 2, complete: false }
        : { organizations: [{ id: '3', login: 'neworg' }, { id: '4', login: 'OtherOrg' }], nextPage: null, complete: true };
    }
    if (cmd === 'list_identities') return [];
    if (cmd === 'list_keys') return [key];
    if (cmd === 'git_pat_status') return { configured: false };
    if (cmd === 'clipboard_write') return { excluded: false, fallback: false };
    if (cmd === 'open_url') { assert.ok(['https://github.com/login/device', 'https://github.com/settings/applications', 'https://github.com/settings/keys'].includes(args.url)); return null; }
    throw Error(`Unexpected IPC: ${cmd}`);
  });
  await page.addInitScript(({ language, mode, key }) => {
    localStorage.setItem('gam.uiLocale', language);
    if (mode !== 'connections') sessionStorage.setItem('gam.newIdentity.draft', JSON.stringify({ step: mode === 'upload' ? 2 : 4, maxReached: 4, platform: 'github', name: 'OAuth QA identity',
      email: 'qa@example.test', gitUserName: 'QA', hostAlias: 'github-qa', realHost: 'github.com', user: 'git', keyMode: 'reuse', keyId: key.id, pendingKeyId: key.id,
      pendingPub: key.publicOpenssh, staged: true, created: null, uploaded: false, ownersText: 'manual-team-*\nExisting', githubSource: 'oauth', strictMode: true }));
    window.__TAURI_INTERNALS__ = { invoke: async (cmd, args) => { const value = await window.__oauthInvoke(cmd, args); if (value?.__error) throw value.__error; return value; }, transformCallback: () => 1, unregisterCallback: () => {} };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  }, { language, mode, key });
  await page.route('**/__oauth-harness*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/src/index.css"></head><body><main id="root" style="max-width:980px;margin:12px auto;padding:12px"></main><script type="module">
import RefreshRuntime from '/@react-refresh';RefreshRuntime.injectIntoGlobalHook(window);window.$RefreshReg$=()=>{};window.$RefreshSig$=()=>type=>type;window.__vite_plugin_react_preamble_installed__=true;
await import('/src/ui/githubAuthHarness.tsx');</script></body></html>` }));
  await page.goto(`${origin}/__oauth-harness?mode=${mode}`);
  return { context, page, state, calls, errors };
}

async function main() {
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true });
  try {
    for (const [width, language] of [[980,'zh'],[390,'zh'],[980,'en'],[390,'en']]) {
      const f = await setup(browser,width,language);
      const labels = language === 'zh' ? ['连接 GitHub 账号','取消本次连接','确认连接此账号','断开本机连接'] : ['Connect GitHub account','Cancel this connection attempt','Connect this account','Disconnect on this device'];
      await f.page.getByRole('button',{name:labels[0],exact:true}).click();
      await f.page.getByText('ABCD-1234',{exact:true}).waitFor();
      await f.page.screenshot({path:path.join(out,`device-${language}-${width}.png`),fullPage:true});
      await f.page.getByRole('button',{name:labels[1],exact:true}).click();
      assert.equal(f.state.connections.length,0);
      await f.page.getByRole('button',{name:labels[0],exact:true}).click();
      await f.page.getByText('ABCD-1234',{exact:true}).waitFor();f.state.authorized=true;
      await f.page.getByRole('button',{name:labels[2],exact:true}).waitFor();
      assert.equal(f.state.connections.length,0,'confirmation must precede persistence');
      await f.page.getByRole('button',{name:labels[2],exact:true}).click();
      await f.page.getByRole('button',{name:labels[3],exact:true}).waitFor();
      await f.page.screenshot({path:path.join(out,`connected-${language}-${width}.png`),fullPage:true});
      await f.page.getByRole('button',{name:labels[3],exact:true}).click();
      await f.page.getByRole('alertdialog').getByRole('button',{name:labels[3],exact:true}).click();
      await f.page.getByRole('alertdialog').waitFor({state:'hidden'});assert.equal(f.state.connections.length,0);
      const overflow=await f.page.evaluate(()=>document.documentElement.scrollWidth>window.innerWidth+1);
      assert.equal(overflow,false);assert.deepEqual(f.errors,[]);assert.ok(f.calls.every(c=>!c.cmd.startsWith('gh_cli')));
      results.push({scenario:'connect-cancel-confirm-disconnect',language,width,pass:true,ipcCalls:f.calls.length});await f.context.close();
    }
    const unconfigured = await setup(browser,390,'en','connections',{ configured: false });
    await unconfigured.page.getByText(/This build has no GitHub sign-in configuration/).waitFor();
    assert.equal(await unconfigured.page.getByRole('button',{ name: 'Connect GitHub account', exact: true }).isDisabled(), true);
    assert.equal(unconfigured.calls.some(c => c.cmd === 'github_device_start'), false);
    assert.deepEqual(unconfigured.errors, []);
    results.push({ scenario: 'missing-client-id-disables-login', pass: true }); await unconfigured.context.close();

    const failure = await setup(browser,390,'en','connections',{ confirmError: { code: 'OAUTH_STORAGE_UNAVAILABLE', message: '系统凭据库不可用' } });
    await failure.page.getByRole('button',{ name: 'Connect GitHub account', exact: true }).click();
    await failure.page.getByText('ABCD-1234',{exact:true}).waitFor(); failure.state.authorized = true;
    await failure.page.getByRole('button',{ name: 'Connect this account', exact: true }).click();
    await failure.page.getByRole('alert').filter({ hasText: 'The system credential store is unavailable' }).waitFor();
    assert.equal(failure.state.connections.length, 0);
    assert.equal(failure.calls.some(c => ['set_git_pat', 'gh_cli_login'].includes(c.cmd)), false);
    assert.deepEqual(failure.errors, []);
    results.push({ scenario: 'native-save-failure-localized-no-implicit-fallback', pass: true }); await failure.context.close();

    const recovery = await setup(browser,390,'en');
    await recovery.page.getByText('Recovery and credential cleanup',{exact:true}).click();
    await recovery.page.getByRole('button',{ name: 'Find and recover local connections', exact: true }).click();
    await recovery.page.getByText('Not used by this workspace yet',{exact:true}).waitFor();
    assert.equal(recovery.calls.some(c => c.cmd === 'github_connection_bind'), false);
    await recovery.page.getByRole('button',{ name: 'Use in this workspace', exact: true }).click();
    await recovery.page.getByText('Connected to this workspace',{exact:true}).waitFor();
    await recovery.page.getByRole('button',{ name: 'Remove unused credentials', exact: true }).click();
    assert.equal(recovery.calls.some(c => c.cmd === 'github_connections_cleanup'), false);
    await recovery.page.getByRole('alertdialog').getByRole('button',{ name: 'Remove unused credentials', exact: true }).click();
    await recovery.page.getByRole('alertdialog').waitFor({state:'hidden'});
    assert.equal(recovery.state.connections.length, 1);
    assert.deepEqual(recovery.errors, []);
    results.push({ scenario: 'recovery-explicit-binding-and-cleanup-confirmation', pass: true }); await recovery.context.close();

    const saveRetry = await setup(browser,390,'en','upload',{ connections: [{ ...connection(), state: 'savePending' }] });
    await saveRetry.page.getByText('Secure save needs retry',{exact:true}).waitFor();
    assert.equal(await saveRetry.page.getByRole('button',{name:'Use for this identity',exact:true}).isDisabled(),true);
    await saveRetry.page.getByRole('button',{name:'Verify connection',exact:true}).click();
    await saveRetry.page.getByRole('button',{name:'Use for this identity',exact:true}).click();
    assert.deepEqual(saveRetry.errors, []);
    results.push({ scenario: 'pending-save-blocks-identity-selection-until-verified', pass: true }); await saveRetry.context.close();

    const upload=await setup(browser,390,'zh','upload');
    await upload.page.getByRole('button',{name:'用于此身份',exact:true}).click();
    await upload.page.getByRole('button',{name:'上传到所选账号',exact:true}).click();
    await upload.page.getByRole('alertdialog').getByText(`公钥指纹：${key.fingerprint}`,{exact:true}).waitFor();
    await upload.page.getByRole('alertdialog').getByRole('button',{name:'上传到所选账号',exact:true}).click();
    await upload.page.getByRole('alertdialog').waitFor({state:'hidden'});
    await upload.page.getByRole('button',{name:'核对上次上传结果',exact:true}).click();
    await upload.page.getByRole('alertdialog').getByRole('button',{name:'核对上次上传结果',exact:true}).click();
    await upload.page.getByText('已确认该公钥存在于 @alice。',{exact:true}).waitFor();
    assert.equal(upload.state.uploads.length,2);assert.equal(upload.state.uploads[0].operationId,upload.state.uploads[1].operationId);
    assert.ok(upload.calls.every(c=>!['upload_git_public_key','set_git_pat','reveal_git_pat'].includes(c.cmd)));
    await upload.page.screenshot({path:path.join(out,'identity-public-key.png'),fullPage:true});assert.deepEqual(upload.errors,[]);
    results.push({scenario:'public-key-confirm-and-reconcile',pass:true});await upload.context.close();
    const orgs=await setup(browser,390,'zh','organizations');
    await orgs.page.getByRole('button',{name:'用于此身份',exact:true}).click();
    await orgs.page.getByRole('button',{name:/组织/}).click();
    await orgs.page.waitForFunction(()=>document.querySelector('textarea')?.value.includes('OtherOrg'));
    assert.equal(await orgs.page.locator('textarea').inputValue(),'manual-team-*\nExisting\nNewOrg\nOtherOrg');assert.deepEqual(orgs.state.orgPages,[1,2]);
    assert.ok(orgs.calls.every(c=>c.cmd!=='list_git_orgs'));assert.deepEqual(orgs.errors,[]);
    await orgs.page.screenshot({path:path.join(out,'identity-organizations.png'),fullPage:true});results.push({scenario:'organization-pages-preserve-manual-input',pass:true});await orgs.context.close();
    fs.writeFileSync(path.join(out,'ui-results.json'),JSON.stringify({kind:'synthetic-ipc-browser',results},null,2));
    console.log(JSON.stringify(results,null,2));
  } finally {await browser.close();}
}
main().catch(error=>{console.error(error);fs.writeFileSync(path.join(out,'ui-failure.txt'),String(error));process.exitCode=1;});
