// Actual components, synthetic IPC, isolated browser profile. Never uses credentials.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || path.join(process.env.LOCALAPPDATA, 'GitKeymasterDev/design-tools/node_modules/playwright-core'));
const origin = process.env.GKM_SAFETY_URL || 'http://127.0.0.1:15288';
const out = path.resolve(process.env.GKM_SAFETY_OUT || 'docs/evidence/login-macos-safety');
fs.mkdirSync(out, { recursive: true });
const status = { installed:true, loggedIn:true, login:'fixture-alice', host:'github.com', version:'2.106.0', compatible:true, supportedVersions:['2.105.0','2.106.0'], verification:'verified', accounts:[], savedAccounts:[], savedVerification:null, environmentSource:null, configRoot:'fixture-config', errorClass:null, checkedAt:1, identityAssurance:'savedIdentity' };
const attempt = { attemptId:'fixture-attempt', generation:1, sequence:1, host:'github.com', phase:'awaitingAuthorization', terminal:false, userCode:'ABCD-1234', verificationUrl:'https://github.com/login/device', startedAt:1, finishedAt:null, errorClass:null, exitCode:null, before:status, currentStatus:status, diagnostics:[] };
async function fixture(page, mode, invoke) {
  await page.exposeFunction('__safetyInvoke', invoke);
  await page.addInitScript(() => {
    localStorage.setItem('gam.uiLocale', 'zh');
    let nextId=1;
    const callbacks=new Map();
    const events=new Map();
    window.__safetyEmit=(event,payload)=>{
      for(const [id, entry] of events) if(entry.event===event) callbacks.get(entry.handler)?.({event,id,payload});
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener:(_event,id)=>events.delete(id)};
    window.__TAURI_INTERNALS__ = {
      transformCallback:fn=>{const id=nextId++;callbacks.set(id,fn);return id;},
      unregisterCallback:id=>callbacks.delete(id),
      invoke:(cmd,args)=>{
        if(cmd==='plugin:event|listen') { const id=nextId++;events.set(id,args);return Promise.resolve(id); }
        if(cmd==='plugin:event|unlisten') {events.delete(args.eventId);return Promise.resolve();}
        if(cmd==='security_gate_state') return Promise.resolve(window.__safetyStore?.getState().securityGate ?? {generation:0,covered:false,locking:false});
        return window.__safetyInvoke(cmd,args);
      },
    };
  });
  await page.route('**/__safety-harness*', route => route.fulfill({ contentType:'text/html', body:`<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/src/index.css"></head><body><main id="root" style="max-width:800px;margin:16px auto;padding:16px"></main><script type="module">import RefreshRuntime from '/@react-refresh'; RefreshRuntime.injectIntoGlobalHook(window);window.$RefreshReg$=()=>{};window.$RefreshSig$=()=>type=>type;window.__vite_plugin_react_preamble_installed__=true;const { mountSafetyHarness } = await import('/src/ui/loginSafetyHarness.tsx'); mountSafetyHarness();</script></body></html>` }));
  await page.goto(`${origin}/__safety-harness?mode=${mode}`);
}
async function main() {
  const browser = await chromium.launch({ executablePath:process.env.CHROME_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless:true });
  const results = [];
  try {
    for (const width of [980,390]) {
      const context = await browser.newContext({ viewport:{width,height:850}, locale:'zh-CN' });
      const page = await context.newPage(); const errors=[]; page.on('pageerror', e => errors.push(e.message));
      let current = null; const calls=[];
      await fixture(page,'gh',async (cmd,args) => {
        calls.push({cmd,args});
        if(cmd==='gh_cli_status') return status;
        if(cmd==='gh_cli_login_state') return current;
        if(cmd==='gh_cli_login') { assert.equal(args.acceptStorageRisk,true); current={...attempt}; return current; }
        if(cmd==='gh_cli_cancel') { assert.equal(args.attemptId,attempt.attemptId); current={...attempt,sequence:3,phase:'cancelled',terminal:true,userCode:null}; return current; }
        throw Error('Unexpected IPC '+cmd);
      });
      const login=page.getByRole('button',{name:'开始登录 / 更换账号',exact:true});
      await login.waitFor(); assert.equal(await login.isDisabled(),true);
      await page.getByLabel('我了解并接受 gh 的存储风险',{exact:true}).check();
      await login.click(); await page.getByText('ABCD-1234',{exact:true}).waitFor();
      await page.getByRole('button',{name:'取消本次尝试',exact:true}).click();
      await page.waitForFunction(() => !document.body.innerText.includes('ABCD-1234'));
      assert.equal(calls.some(c=>c.cmd.includes('logout')),false);
      assert.ok((await page.locator('body').innerText()).includes('fixture-alice'));
      await page.getByLabel('我要求凭据绝不明文落盘（关闭应用托管登录）',{exact:true}).check();
      assert.equal(await login.isDisabled(),true);
      await page.screenshot({path:path.join(out,`gh-${width}.png`),fullPage:true});
      assert.deepEqual(errors,[]); results.push({case:'gh risk/cancel preserves A/strict mode',width,passed:true});
      await context.close();

      const mc=await browser.newContext({viewport:{width,height:850},locale:'zh-CN'}); const mp=await mc.newPage(); const me=[]; mp.on('pageerror',e=>me.push(e.message));
      const inv={state:'conflict',blocking:true,targetPath:'fixture-current',problem:null,candidates:[{id:'old',path:'fixture-old',source:'temporary',revision:'old-rev',state:'readable',problem:null,workspacePath:'fixture-workspace',workspaceId:'workspace-A',modifiedAt:1,bytes:100}],transactions:[],workspaces:[]};
      let applied=false;
      await fixture(mp,'migration',async(cmd,args)=>{
        if(cmd==='configuration_migration_inventory') return inv;
        if(cmd==='configuration_migration_preview') return {sourceId:'old',sourceRevision:'old-rev',targetRevision:'new-rev',fields:[{field:'autoLockMinutes',current:'15',source:'0',sensitive:false},{field:'networkProxy',current:'已设置',source:'不同且已设置',sensitive:true}],sourceWorkspace:null,currentWorkspace:null};
        if(cmd==='configuration_migration_apply') { assert.deepEqual(args.request.choices,{autoLockMinutes:'current',networkProxy:'source'}); assert.equal(args.request.sourceRevision,'old-rev'); applied=true; return {...inv,state:'existing',blocking:false,candidates:[]}; }
        throw Error('Unexpected IPC '+cmd);
      });
      try { await mp.getByRole('button',{name:'比较并选择',exact:true}).click(); }
      catch(error) { fs.writeFileSync(path.join(out,'ui-fixture-failure.html'),await mp.content()); throw error; }
      const apply=mp.getByRole('button',{name:'备份并应用选择',exact:true}); assert.equal(await apply.isDisabled(),true);
      await mp.getByLabel('自动锁定分钟数',{exact:true}).selectOption('current'); assert.equal(await apply.isDisabled(),true);
      await mp.getByLabel('网络代理',{exact:true}).selectOption('source');
      await mp.screenshot({path:path.join(out,`migration-${width}.png`),fullPage:true});
      await apply.click(); await mp.waitForFunction(()=>document.body.dataset.resolved==='true');
      assert.equal(applied,true); assert.deepEqual(me,[]); results.push({case:'explicit conflict fields and revision-bound apply',width,passed:true});
      await mc.close();
    }
    const rc=await browser.newContext({viewport:{width:980,height:850},locale:'zh-CN'});
    const rp=await rc.newPage(); let resolveRestore; let deferred=false;
    const summary={identityCount:1,keyCount:1,accountCount:1,totpCount:1,fileCount:0,noteCount:0};
    const recovery='GAM1-SYNTHETIC-DO-NOT-KEEP';
    const restoreResult={path:'fixture-new-vault',workspaceId:'fixture-new-id',recoveryKey:recovery,summary};
    await fixture(rp,'migration',async(cmd)=>{
      if(cmd==='configuration_migration_inventory') return {state:'existing',blocking:false,targetPath:'fixture-current',problem:null,candidates:[],transactions:[],workspaces:[]};
      if(cmd==='plugin:dialog|open') return 'fixture.gambackup';
      if(cmd==='inspect_vault_backup') return summary;
      if(cmd==='check_workspace_path') return {warning:null,error:null,riskId:null,normalizedPath:'fixture-new-vault'};
      if(cmd==='configuration_restore_backup') {
        if(!deferred) return restoreResult;
        return new Promise(resolve=>{resolveRestore=resolve;});
      }
      if(cmd==='vault_lock') return null;
      if(cmd==='vault_status') return {initialized:true,unlocked:false,workspaceId:'fixture-current-vault',workspacePath:'fixture-current',autoLockMinutes:15,launchAtLogin:false,graceDays:0,graceActive:false,graceExpiresAt:null,closeAction:null};
      throw Error('Unexpected IPC '+cmd);
    });
    await rp.getByRole('button',{name:'打开恢复测试',exact:true}).click();
    async function startRestore() {
      await rp.getByRole('button',{name:'从加密备份文件恢复',exact:true}).click();
      await rp.getByLabel('备份文件密码',{exact:true}).fill('fixture-backup-password');
      await rp.getByRole('button',{name:'验证备份并查看摘要',exact:true}).click();
      await rp.getByText(/备份验证成功/).waitFor();
      await rp.getByLabel('恢复后的新访问密码',{exact:true}).fill('fixture-new-password');
      await rp.getByLabel('再次输入新访问密码',{exact:true}).fill('fixture-new-password');
      await rp.getByLabel('新目的目录',{exact:true}).fill('fixture-new-vault');
      await rp.getByRole('button',{name:'恢复到新目录，保留原备份',exact:true}).click();
    }
    await startRestore(); await rp.getByText(recovery,{exact:true}).waitFor();
    await rp.getByRole('button',{name:'关闭',exact:true}).click();
    await rp.getByRole('button',{name:'打开恢复测试',exact:true}).click();
    assert.equal(await rp.getByText(recovery,{exact:true}).count(),0);
    deferred=true; await startRestore();
    for(let tries=0; !resolveRestore && tries<100; tries++) await rp.waitForTimeout(20);
    assert.ok(resolveRestore);
    await rp.evaluate(()=>window.__safetyStore.getState().applySecurityGate({generation:1,covered:true,locking:true}));
    await rp.waitForFunction(()=>document.getElementById('root').inert);
    assert.equal(await rp.locator('[data-security-gate-cover]').evaluate(e=>getComputedStyle(e).pointerEvents),'auto');
    resolveRestore(restoreResult);
    await rp.waitForTimeout(100);
    await rp.evaluate(()=>window.__safetyStore.getState().applySecurityGate({generation:1,covered:false,locking:false}));
    await rp.waitForFunction(()=>!document.getElementById('root').inert);
    assert.equal(await rp.getByText(recovery,{exact:true}).count(),0);
    assert.equal(await rp.getByLabel('备份文件密码',{exact:true}).inputValue(),'');
    results.push({case:'recovery secrets cleared on close and lock; late result rejected; input blocked',width:980,passed:true});
    await rp.evaluate(()=>window.__safetyStore.setState({status:{initialized:true,unlocked:true,workspaceId:'fixture-current-vault',workspacePath:'fixture-current'}}));
    resolveRestore=undefined; deferred=true; await startRestore();
    for(let tries=0; !resolveRestore && tries<100; tries++) await rp.waitForTimeout(20);
    assert.ok(resolveRestore);
    await rp.evaluate(()=>window.__safetyStore.getState().lock());
    resolveRestore(restoreResult); await rp.waitForTimeout(100);
    assert.equal(await rp.getByText(recovery,{exact:true}).count(),0);
    results.push({case:'manual vault lock rejects a late restore even without system gate change',width:980,passed:true});
    deferred=false;
    await startRestore(); await rp.getByText(recovery,{exact:true}).waitFor();
    await rp.evaluate(()=>window.__safetyEmit('vault-auto-locked','idle'));
    await rp.waitForFunction(()=>!document.body.innerText.includes('GAM1-SYNTHETIC-DO-NOT-KEEP'));
    results.push({case:'idle lock event clears the recovery key while the app route is absent',width:980,passed:true});
    await startRestore(); await rp.getByText(recovery,{exact:true}).waitFor();
    await rp.evaluate(()=>window.__safetyStore.setState({status:{initialized:true,unlocked:false,workspaceId:'another-vault',workspacePath:'fixture-other'}}));
    await rp.waitForFunction(()=>!document.body.innerText.includes('GAM1-SYNTHETIC-DO-NOT-KEEP'));
    results.push({case:'workspace replacement clears recovery secrets',width:980,passed:true});
    await rc.close();
    const cc=await browser.newContext({viewport:{width:980,height:850},locale:'zh-CN'});
    const cp=await cc.newPage(); const cameraCalls=[];
    await cp.addInitScript(()=>{
      window.__cameraRequests=0;
      Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia:async()=>{ window.__cameraRequests++; throw Error('Camera must not start after native denial'); },enumerateDevices:async()=>[]}});
    });
    await fixture(cp,'camera',async(cmd,args)=>{
      cameraCalls.push({cmd,args});
      if(cmd==='request_camera_permission') return {state:'denied',granted:false,permanentlyDenied:true,canRequest:false,settingsAvailable:true};
      if(cmd==='open_app_permission_settings') { assert.equal(args.kind,'camera'); return null; }
      if(cmd==='cancel_camera_permission') return true;
      throw Error('Unexpected IPC '+cmd);
    });
    await cp.getByText('无法打开摄像头',{exact:true}).waitFor();
    assert.equal(await cp.evaluate(()=>window.__cameraRequests),0);
    await cp.getByRole('button',{name:'去系统设置',exact:true}).click();
    assert.ok(cameraCalls.some(c=>c.cmd==='open_app_permission_settings'));
    results.push({case:'camera denial prevents capture and offers a working settings action',width:980,passed:true});
    await cp.screenshot({path:path.join(out,'camera-denied-980.png'),fullPage:true});
    await cc.close();
    const qc=await browser.newContext({viewport:{width:980,height:850},locale:'zh-CN'});
    const qp=await qc.newPage(); let resolvePermission; let pendingCameraId; const cancelled=[];
    await qp.addInitScript(()=>{
      window.__cameraRequests=0;
      Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia:async()=>{window.__cameraRequests++;throw Error('Late authorization must not capture');},enumerateDevices:async()=>[]}});
    });
    await fixture(qp,'camera',async(cmd,args)=>{
      if(cmd==='request_camera_permission') {pendingCameraId=args.attemptId;return new Promise(resolve=>{resolvePermission=resolve;});}
      if(cmd==='cancel_camera_permission') {cancelled.push(args.attemptId);return true;}
      throw Error('Unexpected IPC '+cmd);
    });
    for(let tries=0; !resolvePermission && tries<100; tries++) await qp.waitForTimeout(20);
    assert.ok(resolvePermission); assert.ok(pendingCameraId);
    await qp.evaluate(()=>window.__safetyEmit('vault-session-invalidated','tray'));
    await qp.waitForFunction(()=>document.body.dataset.closed==='true');
    resolvePermission({state:'granted',granted:true,permanentlyDenied:false,canRequest:false,settingsAvailable:true});
    await qp.waitForTimeout(100);
    assert.ok(cancelled.includes(pendingCameraId));
    assert.equal(await qp.evaluate(()=>window.__cameraRequests),0);
    results.push({case:'tray lock cancels pending camera permission and discards late grant',width:980,passed:true});
    await qc.close();
    fs.writeFileSync(path.join(out,'ui-results.json'),JSON.stringify(results,null,2)+'\n');
    console.log(JSON.stringify(results));
  } finally { await browser.close(); }
}
main().catch(e=>{ console.error(e); process.exitCode=1; });
