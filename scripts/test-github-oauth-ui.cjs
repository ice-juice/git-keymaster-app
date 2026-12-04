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
  const context = await browser.newContext({ viewport: { width, height: 900 }, ...(overrides.mobile ? {userAgent:'Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/130.0.0.0 Mobile Safari/537.36'} : {}), locale: language === 'zh' ? 'zh-CN' : 'en-US' });
  const page = await context.newPage();
  const errors = [], calls = [], unexpected = [];
  const state = { connections: mode === 'connections' ? [] : [connection()], configured: true, authorized: false, current: null, serial: 0, uploads: [], orgPages: [], ...overrides };
  page.on('pageerror', e => errors.push(e.message));
  await page.exposeFunction('__oauthInvoke', async (cmd, args = {}) => {
    calls.push({ cmd, args });
    if (cmd === 'github_connections_list') {
      const connections = [...state.connections];
      if (state.listGate) await state.listGate;
      if (state.listError) return { __error: { code: 'OAUTH_NETWORK', message: 'Connection read failed' } };
      return { configured: state.configured, supported: true, connections, pendingCleanupCount: 0, recoverableAttempts: 0 };
    }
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
      assert.equal(args.connectionId, state.expectedConnection?.id || connection().id); assert.equal(args.expectedGithubUserId, state.expectedConnection?.user.id || '42'); assert.equal(args.keyId, key.id);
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
    if (cmd === 'git_pat_status') return { configured: !!(state.pats?.[args.provider] ?? state.pat) };
    if (cmd === 'test_git_pat') return 'pat-user';
    if (cmd === 'set_git_pat') { state.pats = {...state.pats,[args.provider]:true}; return null; }
    if (cmd === 'abort_identity_draft') { if(state.abortError) return {__error:'synthetic cleanup failure'}; return null; }
    if (cmd === 'upload_git_public_key') { assert.equal(args.provider, state.draft?.platform || 'github'); return null; }
    if (cmd === 'list_git_orgs') return ['PatOrg'];
    if (cmd === 'get_ui_locale') return language;
    if (cmd === 'get_reveal_settings') return { revealGraceMinutes: 5, clipboardClearSeconds: 20, accountHistoryLimit: 10 };
    if (cmd === 'get_screen_capture_settings') return { allowScreenshots: false, capability: 'exclude' };
    if (cmd === 'biometric_status') return { available: false, enabled: false };
    if (cmd === 'gh_cli_status') return { installed: false, loggedIn: false, login: null, host: 'github.com', version: null, compatible: false, supportedVersions: [], verification: 'unknown', accounts: [], savedAccounts: [], savedVerification: null, environmentSource: null, configRoot: null, errorClass: 'notInstalled', checkedAt: 1, identityAssurance: 'none' };
    if (cmd === 'gh_cli_login_state') return null;
    if (cmd === 'clipboard_write') return { excluded: false, fallback: false };
    if (cmd === 'open_url') { assert.ok(['https://github.com/login/device', 'https://github.com/settings/applications', 'https://github.com/settings/keys'].includes(args.url)); return null; }
    unexpected.push(cmd); throw Error(`Unexpected IPC: ${cmd}`);
  });
  await page.addInitScript(({ language, mode, key, draft }) => {
    localStorage.setItem('gam.uiLocale', language);
    if (mode === 'upload' || mode === 'organizations') sessionStorage.setItem('gam.newIdentity.draft', JSON.stringify({ step: mode === 'upload' ? 2 : 4, maxReached: 4, platform: 'github', name: 'OAuth QA identity',
      email: 'qa@example.test', gitUserName: 'QA', hostAlias: 'github-qa', realHost: 'github.com', user: 'git', keyMode: 'reuse', keyId: key.id, pendingKeyId: key.id,
      pendingPub: key.publicOpenssh, staged: true, created: null, uploaded: false, ownersText: 'manual-team-*\nExisting', githubSource: 'oauth', strictMode: true, ...draft }));
    window.__TAURI_INTERNALS__ = { invoke: async (cmd, args) => { const value = await window.__oauthInvoke(cmd, args); if (value?.__error) throw value.__error; return value; }, transformCallback: () => 1, unregisterCallback: () => {} };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  }, { language, mode, key, draft: state.draft });
  await page.route('**/__oauth-harness*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/src/index.css"></head><body><main id="root" style="max-width:980px;margin:12px auto;padding:12px"></main><script type="module">
import RefreshRuntime from '/@react-refresh';RefreshRuntime.injectIntoGlobalHook(window);window.$RefreshReg$=()=>{};window.$RefreshSig$=()=>type=>type;window.__vite_plugin_react_preamble_installed__=true;
document.documentElement.dataset.platform = "${overrides.mobile ? 'mobile' : 'desktop'}";
${overrides.mobile ? "await import('/src/styles/mobile.css');" : ""}
await import('/src/ui/githubAuthHarness.tsx');</script></body></html>` }));
  await page.goto(`${origin}/__oauth-harness?mode=${mode}`);
  return { context, page, state, calls, errors, unexpected };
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
      await f.page.getByTestId('github-connection-card').waitFor();
      assert.equal(await f.page.getByRole('button',{name:labels[3],exact:true}).isVisible(),false);
      await f.page.getByText(language==='zh' ? '更多操作' : 'More actions',{exact:true}).click();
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
    await recovery.page.getByText('Connection details',{exact:true}).click();
    await recovery.page.getByText('Connected to this workspace',{exact:true}).waitFor();
    await recovery.page.getByRole('button',{ name: 'Remove unused credentials', exact: true }).click();
    assert.equal(recovery.calls.some(c => c.cmd === 'github_connections_cleanup'), false);
    await recovery.page.getByRole('alertdialog').getByRole('button',{ name: 'Remove unused credentials', exact: true }).click();
    await recovery.page.getByRole('alertdialog').waitFor({state:'hidden'});
    assert.equal(recovery.state.connections.length, 1);
    assert.deepEqual(recovery.errors, []);
    results.push({ scenario: 'recovery-explicit-binding-and-cleanup-confirmation', pass: true }); await recovery.context.close();

    const saveRetry = await setup(browser,390,'en','upload',{ connections: [{ ...connection(), state: 'savePending' }] });
    await saveRetry.page.getByRole('button',{name:'Connect in settings',exact:true}).waitFor();
    assert.equal(await saveRetry.page.getByRole('button',{name:'Upload public key',exact:true}).isDisabled(),true);
    assert.equal(await saveRetry.page.getByRole('button',{name:'Verify connection',exact:true}).count(),0);
    assert.deepEqual(saveRetry.errors, []);
    results.push({ scenario: 'pending-save-guides-to-settings', pass: true }); await saveRetry.context.close();

    const upload=await setup(browser,390,'zh','upload');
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
    await orgs.page.getByRole('button',{name:/组织/}).click();
    await orgs.page.waitForFunction(()=>document.querySelector('textarea')?.value.includes('OtherOrg'));
    assert.equal(await orgs.page.locator('textarea').inputValue(),'manual-team-*\nExisting\nNewOrg\nOtherOrg');assert.deepEqual(orgs.state.orgPages,[1,2]);
    assert.ok(orgs.calls.every(c=>c.cmd!=='list_git_orgs'));assert.deepEqual(orgs.errors,[]);
    await orgs.page.screenshot({path:path.join(out,'identity-organizations.png'),fullPage:true});results.push({scenario:'organization-pages-preserve-manual-input',pass:true});await orgs.context.close();
    for (const [width, language] of [[980,'zh'],[390,'zh'],[980,'en'],[390,'en']]) {
      const f = await setup(browser,width,language,'upload',{ pat: true, draft: { githubSource: 'pat' } });
      await f.page.getByTestId('identity-platform-connection').getByText('GitHub · @alice · OAuth',{exact:true}).waitFor();
      assert.equal(await f.page.getByRole('combobox').count(),0);
      assert.equal(await f.page.locator('input[type="password"]').count(),0);
      assert.equal(await f.page.getByRole('button',{name:/Verify connection|Disconnect|Reconnect|重连|断开|验证连接/}).count(),0);
      await f.page.screenshot({path:path.join(out,`wizard-ready-${language}-${width}.png`),fullPage:true});
      const uploadName = language === 'zh' ? '上传到所选账号' : 'Upload to selected account';
      await f.page.getByRole('button',{name:uploadName,exact:true}).click();
      await f.page.getByRole('alertdialog').getByRole('button',{name:uploadName,exact:true}).click();
      await f.page.getByRole('alertdialog').waitFor({state:'hidden'});
      assert.equal(f.state.uploads.length,1);
      assert.equal(f.calls.some(c=>c.cmd==='upload_git_public_key'),false);
      assert.equal(await f.page.evaluate(()=>document.documentElement.scrollWidth>innerWidth+1),false);
      await f.page.screenshot({path:path.join(out,`wizard-oauth-${language}-${width}.png`),fullPage:true});
      assert.deepEqual(f.errors,[]); assert.deepEqual(f.unexpected,[]);
      results.push({scenario:'compact-oauth-preferred-over-pat-and-legacy-choice',width,language,pass:true}); await f.context.close();
    }
    const pat = await setup(browser,390,'en','upload',{connections:[],pat:true});
    await pat.page.getByText('GitHub · PAT configured',{exact:true}).waitFor();
    await pat.page.getByRole('button',{name:'Upload public key',exact:true}).click();
    await pat.page.getByRole('button',{name:'Uploaded',exact:true}).waitFor();
    assert.equal(pat.calls.filter(c=>c.cmd==='upload_git_public_key').length,1);
    assert.equal(pat.state.uploads.length,0); assert.deepEqual(pat.errors,[]);
    results.push({scenario:'pat-only-upload',pass:true});await pat.context.close();

    for (const provider of ['github','gitlab']) {
      const f = await setup(browser,980,'zh','upload',{connections:[],draft:{platform:provider}});
      await f.page.getByRole('button',{name:'去设置连接',exact:true}).waitFor();
      await f.page.screenshot({path:path.join(out,`wizard-disconnected-${provider}.png`),fullPage:true});
      await f.page.getByRole('button',{name:'去设置连接',exact:true}).click();
      await f.page.locator(provider==='github' ? '#setting-github-connection' : '#setting-git-pat').waitFor();
      if (provider==='github') {
        await f.page.getByRole('button',{name:'连接 GitHub 账号',exact:true}).waitFor();
        f.state.connections=[connection()];
      } else {
        assert.ok(f.calls.some(c=>c.cmd==='git_pat_status' && c.args.provider==='gitlab'));
        f.state.pat=true;
      }
      await f.page.getByRole('button',{name:'返回新建身份',exact:true}).first().click();
      await f.page.getByTestId('identity-platform-connection').getByText(provider==='github' ? 'GitHub · @alice · OAuth' : 'GitLab · PAT 已配置',{exact:true}).waitFor();
      const draft = await f.page.evaluate(()=>JSON.parse(sessionStorage.getItem('gam.newIdentity.draft')));
      assert.equal(draft.step,2); assert.equal(draft.staged,true); assert.equal(draft.pendingKeyId,key.id); assert.equal(draft.name,'OAuth QA identity');
      assert.equal(f.calls.some(c=>c.cmd==='discard_identity_draft'),false);
      assert.deepEqual(f.errors,[]); assert.deepEqual(f.unexpected,[]);
      results.push({scenario:'settings-deeplink-and-draft-return',provider,pass:true}); await f.context.close();
    }

    const mobile = await setup(browser,390,'en','upload',{connections:[],mobile:true});
    await mobile.page.getByRole('button',{name:'Connect in settings',exact:true}).click();
    await mobile.page.getByRole('button',{name:'Back to new identity',exact:true}).waitFor();
    mobile.state.pat=true;
    await mobile.page.getByRole('button',{name:'Back to new identity',exact:true}).click();
    await mobile.page.getByText('GitHub · PAT configured',{exact:true}).waitFor();
    assert.equal(mobile.calls.some(c=>c.cmd==='github_connections_list'),false);
    assert.equal(await mobile.page.evaluate(()=>JSON.parse(sessionStorage.getItem('gam.newIdentity.draft')).step),2);
    assert.deepEqual(mobile.errors,[]);assert.deepEqual(mobile.unexpected,[]);
    results.push({scenario:'mobile-pat-settings-and-draft-return',pass:true});await mobile.context.close();

    const bob={...connection(),id:'40000000-0000-4000-8000-000000000004',user:{id:'43',login:'bob',name:'Bob'}};
    const multiple=await setup(browser,390,'en','upload',{connections:[connection(),bob],pat:true,expectedConnection:bob});
    await multiple.page.getByRole('combobox').waitFor();
    assert.equal(await multiple.page.getByRole('button',{name:'Upload to selected account',exact:true}).isDisabled(),true);
    await multiple.page.screenshot({path:path.join(out,'wizard-multiple-accounts.png'),fullPage:true});
    await multiple.page.getByRole('combobox').selectOption(bob.id);
    await multiple.page.getByRole('button',{name:'Upload to selected account',exact:true}).click();
    await multiple.page.getByRole('alertdialog').getByRole('button',{name:'Upload to selected account',exact:true}).click();
    await multiple.page.getByRole('alertdialog').waitFor({state:'hidden'});
    assert.equal(multiple.state.uploads[0].connectionId,bob.id);
    assert.equal(await multiple.page.getByRole('combobox').count(),0,'unresolved upload pins the account');
    assert.deepEqual(multiple.errors,[]); results.push({scenario:'explicit-multi-account-selection-and-pending-pin',pass:true});await multiple.context.close();

    const pending={operationId:'previous-upload',connectionId:connection().id,userId:'42',keyId:key.id,fingerprint:key.fingerprint};
    for (const overrides of [{listError:true}, {connections:[bob],draft:{githubPendingUpload:pending}}]) {
      const f=await setup(browser,390,'en','upload',{pat:true,...overrides});
      await f.page.getByRole('button',{name:'Connect in settings',exact:true}).waitFor();
      assert.equal(await f.page.getByRole('button',{name:/Upload public key|Check previous upload/}).isDisabled(),true);
      assert.equal(f.calls.some(c=>c.cmd==='upload_git_public_key'),false); assert.deepEqual(f.errors,[]);
      results.push({scenario:overrides.listError ? 'metadata-failure-does-not-fallback-to-pat' : 'missing-pending-account-blocks-fallback',pass:true});await f.context.close();
    }

    let releaseList;
    const listGate=new Promise(resolve=>{releaseList=resolve});
    const delayed=await setup(browser,390,'en','upload',{pat:true,listGate});
    await delayed.page.getByText('GitHub · Checking connection…',{exact:true}).waitFor();
    assert.equal(await delayed.page.getByRole('button',{name:'Upload public key',exact:true}).isDisabled(),true);
    await delayed.page.evaluate(async()=>{const {useApp}=await import('/src/store.ts'); useApp.setState({status:{...useApp.getState().status,unlocked:false}})});
    releaseList();
    await delayed.page.waitForFunction(()=>!document.querySelector('[data-testid="identity-platform-connection"]')?.textContent.includes('@alice'));
    assert.equal(delayed.state.uploads.length,0);assert.equal(delayed.calls.some(c=>c.cmd==='upload_git_public_key'),false);
    assert.deepEqual(delayed.errors,[]);results.push({scenario:'late-metadata-after-lock-cannot-enable-upload',pass:true});await delayed.context.close();

    for (const [width,language] of [[980,'zh'],[390,'zh'],[980,'en'],[390,'en']]) {
      const f=await setup(browser,width,language,'settings',{pat:true});
      const zh=language==='zh';
      const panel=f.page.getByTestId('git-platform-accounts');
      await panel.getByText('@alice',{exact:true}).waitFor();
      assert.equal(await panel.getByRole('button',{name:zh?'断开本机连接':'Disconnect on this device',exact:true}).isVisible(),false);
      assert.equal(await panel.locator('input[type="password"]').isVisible(),false);
      assert.equal(f.calls.some(c=>c.cmd.startsWith('gh_cli')),false,'CLI must not load in account settings');
      assert.equal(f.calls.some(c=>['set_git_pat','clear_git_pat','reveal_git_pat'].includes(c.cmd)),false);
      assert.equal(await f.page.evaluate(()=>document.documentElement.scrollWidth>innerWidth+1),false);
      await f.page.screenshot({path:path.join(out,`platform-accounts-${language}-${width}.png`),fullPage:true});
      const card=panel.getByTestId('github-connection-card');
      await card.getByText(zh?'连接详情':'Connection details',{exact:true}).click();
      await card.getByRole('button',{name:zh?'验证连接':'Verify connection',exact:true}).click();
      await card.getByText(zh?'连接详情':'Connection details',{exact:true}).click();
      await panel.getByText(zh?'其他连接方式':'Other connection methods',{exact:true}).click();
      const patDetails=panel.locator('details').filter({has: f.page.locator('summary',{hasText:zh?'其他连接方式':'Other connection methods'})});
      await patDetails.getByText(zh?'连接详情':'Connection details',{exact:true}).click();
      await patDetails.getByRole('button',{name:zh?'测试连接':'Test connection',exact:true}).click();
      await patDetails.getByText(/pat-user/).first().waitFor();
      assert.equal(f.calls.some(c=>['set_git_pat','clear_git_pat','reveal_git_pat'].includes(c.cmd)),false);
      await f.page.getByRole('button',{name:zh?'开发工具':'Developer tools',exact:true}).click();
      await f.page.getByText(zh?'终端 GitHub 工具（可选）':'GitHub terminal tool (optional)',{exact:true}).waitFor();
      assert.ok(f.calls.some(c=>c.cmd==='gh_cli_status'));
      assert.equal(f.calls.some(c=>['gh_cli_login','gh_cli_start'].includes(c.cmd)),false);
      assert.deepEqual(f.errors,[]);assert.deepEqual(f.unexpected,[]);
      results.push({scenario:'unified-settings-collapsed-maintenance-pat-preserved-cli-isolated',width,language,pass:true});await f.context.close();
    }

    const platforms=await setup(browser,980,'en','settings',{pats:{gitlab:true,gitee:false}});
    await platforms.page.getByRole('button',{name:'GitLab',exact:true}).click();
    await platforms.page.getByText('Connection details',{exact:true}).waitFor();
    await platforms.page.getByRole('button',{name:'Gitee',exact:true}).click();
    await platforms.page.locator('input[type="password"]').fill('synthetic-pat-for-ui-test');
    await platforms.page.getByRole('button',{name:'Save and verify',exact:true}).click();
    await platforms.page.getByText(/pat-user/).first().waitFor();
    assert.deepEqual(platforms.calls.filter(c=>c.cmd==='set_git_pat').map(c=>c.args.provider),['gitee']);
    assert.ok(platforms.state.pats.gitlab);assert.ok(platforms.state.pats.gitee);assert.deepEqual(platforms.errors,[]);assert.deepEqual(platforms.unexpected,[]);
    results.push({scenario:'platform-specific-pat-configuration-preserves-other-providers',pass:true});await platforms.context.close();

    for (const staged of [false,true]) {
      const f=await setup(browser,390,'zh','upload',{draft:{staged}});
      await f.page.getByRole('button',{name:'取消并返回',exact:true}).click();
      await f.page.getByRole('button',{name:'新建身份',exact:true}).waitFor();
      assert.equal(await f.page.evaluate(()=>sessionStorage.getItem('gam.newIdentity.draft')),null);
      assert.equal(f.calls.filter(c=>c.cmd==='abort_identity_draft').length,staged?1:0);
      await f.page.getByRole('button',{name:'新建身份',exact:true}).click();
      await f.page.locator('.wizard').waitFor();
      assert.equal(await f.page.locator('input').evaluateAll(inputs=>inputs.some(input=>['OAuth QA identity','qa@example.test','github-qa'].includes(input.value))),false);
      assert.equal(await f.page.getByTestId('identity-platform-connection').count(),0,'reopened at first step');
      assert.equal(await f.page.evaluate(()=>sessionStorage.getItem('gam.newIdentity.draft')),null);
      assert.deepEqual(f.errors,[]);assert.deepEqual(f.unexpected,[]);
      results.push({scenario:'cancel-clears-identity-draft-and-reopen-starts-empty',staged,pass:true});await f.context.close();
    }
    const cancelFailure=await setup(browser,390,'en','upload',{abortError:true});
    await cancelFailure.page.getByRole('button',{name:'Cancel and go back',exact:true}).click();
    await cancelFailure.page.getByText(/Cancellation did not finish/).waitFor();
    assert.equal(await cancelFailure.page.evaluate(()=>JSON.parse(sessionStorage.getItem('gam.newIdentity.draft')).name),'OAuth QA identity');
    cancelFailure.state.abortError=false;
    await cancelFailure.page.getByRole('button',{name:'Cancel and go back',exact:true}).click();
    await cancelFailure.page.getByRole('button',{name:'New identity',exact:true}).waitFor();
    assert.equal(await cancelFailure.page.evaluate(()=>sessionStorage.getItem('gam.newIdentity.draft')),null);
    assert.deepEqual(cancelFailure.errors,[]);results.push({scenario:'cancel-cleanup-failure-preserves-draft-and-allows-retry',pass:true});await cancelFailure.context.close();

    fs.writeFileSync(path.join(out,'ui-results.json'),JSON.stringify({kind:'synthetic-ipc-browser',results},null,2));
    console.log(JSON.stringify(results,null,2));
  } finally {await browser.close();}
}
main().catch(error=>{console.error(error);fs.writeFileSync(path.join(out,'ui-failure.txt'),String(error));process.exitCode=1;});
