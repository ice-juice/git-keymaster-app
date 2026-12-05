// Real signed NSIS upgrade through the installed application's native updater.
// Restricted to the disposable GitHub-hosted Windows runner, never a user's PC.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createHash, randomBytes } from "node:crypto";
import { spawn, execFileSync } from "node:child_process";

assert.equal(process.env.GITHUB_ACTIONS, "true");
assert.equal(process.env.RUNNER_ENVIRONMENT, "github-hosted");
assert.equal(process.platform, "win32");
const root = "C:/gkm-update-qa";
const binary = `${root}/app/git-keymaster.exe`;
const port = 9236;
const report = { from: "1.14.0", to: "1.14.1", status: "running", steps: [] };
const save = () => fs.writeFileSync(`${root}/result.json`, JSON.stringify(report, null, 2));
const hash = file => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const env = { ...process.env, RUST_BACKTRACE: "1" };
// The disposable runner configures documented per-app WebView2 registry overrides.
// Unlike child-only environment overrides, these also apply to the installer's restart.
for (const name of Object.keys(env)) {
  if (/^WEBVIEW2_/i.test(name)) delete env[name];
}
let launchCount = 0;
function launch() {
  launchCount++;
  const child = spawn(binary, [], { cwd: path.dirname(binary), env, windowsHide: true,
    stdio: ["ignore", fs.openSync(`${root}/app-${launchCount}.stdout.log`, "a"), fs.openSync(`${root}/app-${launchCount}.stderr.log`, "a")] });
  child.on("error", e => { report.launchError = e.message; save(); });
  child.on("exit", (code, signal) => { report.appExit = {code,signal}; save(); });
  report.processId = child.pid;
  save();
  return child;
}
async function connect() {
  const deadline = Date.now() + 90000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(3000) });
      const pages = await response.json();
      report.debugTargets = pages.map(p => ({type:p.type,url:p.url,title:p.title}));
      save();
      const page = pages.find(p => p.type === "page" && /tauri\.localhost/.test(p.url));
      if (page) {
        const socket = new WebSocket(page.webSocketDebuggerUrl);
        await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
        let next = 0;
        const pending = new Map();
        socket.onmessage = event => {
          const message = JSON.parse(event.data);
          const call = pending.get(message.id);
          if (call) { clearTimeout(call.timeout); pending.delete(message.id); message.error ? call.reject(Error(message.error.message)) : call.resolve(message.result); }
        };
        socket.onclose = () => {
          for (const call of pending.values()) { clearTimeout(call.timeout); call.reject(Error("Native runtime disconnected")); }
          pending.clear();
        };
        const evaluate = async expression => {
          const id = ++next;
          const result = await new Promise((resolve, reject) => {
            const timeout = setTimeout(() => { pending.delete(id); reject(Error("Native IPC timed out")); }, 90000);
            pending.set(id, { resolve, reject, timeout });
            socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
          });
          if (result.exceptionDetails) throw Error("Native IPC failed: " + (result.exceptionDetails.exception?.description || result.exceptionDetails.text));
          return result.result.value;
        };
        const ready = await evaluate("({ready:!!window.__TAURI_INTERNALS__?.invoke,url:location.href,state:document.readyState})");
        report.nativeReadiness = ready;
        save();
        if (ready.ready) return { evaluate, close: () => socket.close() };
        socket.close();
      }
    } catch (e) {
      report.lastReadinessError = String(e.message);
      report.lastReadinessCause = String(e.cause?.message || e.cause?.code || "");
      save();
    }
    await pause(1000);
  }
  throw Error("Installed native WebView was not ready");
}

let connection;
try {
  assert(fs.existsSync(binary));
  report.originalBinarySha256 = hash(binary);
  launch();
  connection = await connect();
  const invoke = (command, args = {}) => connection.evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)},${JSON.stringify(args)})`);
  const source = { kind: "manifest", repo: null, manifestUrl: "https://github.com/ice-juice/git-keymaster-app/releases/download/v1.14.1/latest.json", includePrerelease: true };
  await invoke("set_auto_check_update", { enabled: false });
  const initial = await invoke("vault_status");
  assert.equal(initial.initialized, false);
  const password = "Synthetic-" + randomBytes(24).toString("hex");
  await invoke("vault_init", { path: `${root}/vault`, password, riskAcknowledgement: null });
  await invoke("account_save_groups", { groups: [{ name: "Upgrade fixture", color: "blue", sortOrder: 0 }], remap: null });
  const account = await invoke("account_add", { args: { platform: "Synthetic upgrade", username: "fixture-user", password: "synthetic-fixture-secret", group: "Upgrade fixture" } });
  await invoke("save_update_source", { source });
  const check = await invoke("check_update");
  assert.equal(check.currentVersion, "1.14.0");
  assert.equal(check.latestVersion, "1.14.1");
  assert.equal(check.available, true);
  assert.equal(check.selfUpdateSupported, true);
  report.steps.push("signed installed 1.14.0 detects 1.14.1 through actual native check_update");
  const beforeFiles = fs.readdirSync(`${root}/vault/data`).filter(n => n.endsWith(".enc"));
  report.encryptedFilesBefore = Object.fromEntries(beforeFiles.map(n => [n, hash(`${root}/vault/data/${n}`)]));
  save();
  // Windows updater exits the old process after starting the verified installer.
  await connection.evaluate("window.updateFailure=null; void window.__TAURI_INTERNALS__.invoke('download_and_install_update').catch(e=>{window.updateFailure=String(e?.message||e)}); true");
  const deadline = Date.now() + 5 * 60000;
  while (Date.now() < deadline) {
    try { if (hash(binary) !== report.originalBinarySha256) break; } catch { /* installer replaces binary */ }
    const failure = await connection.evaluate("window.updateFailure").catch(() => null);
    if (failure) throw Error(failure);
    await pause(2000);
  }
  assert.notEqual(hash(binary), report.originalBinarySha256, "Installer did not replace the binary");
  connection.close();
  // Default NSIS updater restarts the application. Wait for that native runtime.
  connection = await connect();
  const after = await invoke("check_update");
  assert.equal(after.currentVersion, "1.14.1");
  assert.equal(after.available, false);
  report.steps.push("native updater downloads, verifies, installs and restarts into 1.14.1");
  report.updatedBinarySha256 = hash(binary);
  const status = await invoke("vault_status");
  assert.equal(status.initialized, true);
  if (!status.unlocked) await invoke("vault_unlock", { password });
  const accounts = await invoke("account_list");
  assert.equal(accounts.entries.find(e => e.id === account.id)?.username, "fixture-user");
  assert.equal(accounts.entries.find(e => e.id === account.id)?.group, "Upgrade fixture");
  const revealed = await invoke("account_reveal_password", { id: account.id, password });
  assert.equal(revealed.password, "synthetic-fixture-secret");
  report.steps.push("existing encrypted vault, account password and group survive upgrade");
  report.status = "passed";
  save();
  console.log(JSON.stringify(report, null, 2));
} catch (error) {
  report.status = "failed"; report.error = String(error.message);
  try {
    report.nativeDiagnostics = execFileSync("powershell.exe", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('git-keymaster.exe','msedgewebview2.exe') } | Select-Object ProcessId,ParentProcessId,Name,ExecutablePath,CommandLine | ConvertTo-Json -Depth 3; Get-Process git-keymaster -ErrorAction SilentlyContinue | Select-Object Id,MainWindowTitle,MainWindowHandle,Responding,SessionId | ConvertTo-Json; Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(9222,9236) } | Select-Object LocalAddress,LocalPort,OwningProcess | ConvertTo-Json"], {encoding:"utf8", windowsHide:true, timeout:20000});
  } catch (diagnosticError) { report.diagnosticError = diagnosticError.message; }
  save(); throw error;
} finally {
  connection?.close();
}
