"""Operate only the real signed app on the disposable GitHub Windows runner."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import win32api
from pywinauto import Application, Desktop

assert os.environ.get('GITHUB_ACTIONS') == 'true'
assert os.environ.get('RUNNER_ENVIRONMENT') == 'github-hosted'
ROOT = Path('C:/gkm-update-qa')
EXE = ROOT / 'app/git-keymaster.exe'
report = {'from':'1.14.0','to':'1.14.1','method':'Windows UI Automation on signed installed application','steps':[],'status':'running'}
window = None

def save():
    (ROOT / 'result.json').write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')

def version():
    info = win32api.GetFileVersionInfo(str(EXE), '\\')
    ms, ls = info['FileVersionMS'], info['FileVersionLS']
    return f'{ms >> 16}.{ms & 65535}.{ls >> 16}'

def wait_control(names, kind='Button', seconds=60):
    deadline = time.time() + seconds
    while time.time() < deadline:
        for control in window.descendants(control_type=kind):
            if control.window_text().strip() in names and control.is_enabled():
                return control
        time.sleep(1)
    raise RuntimeError('Control not ready: ' + ', '.join(names))

def step(message):
    report['steps'].append(message)
    save()
    print(message,flush=True)

try:
    assert version() == '1.14.0', version()
    report['beforeSha256'] = hashlib.sha256(EXE.read_bytes()).hexdigest()
    proc = subprocess.Popen([str(EXE)], cwd=EXE.parent)
    app = Application(backend='uia').connect(process=proc.pid, timeout=30)
    window = app.window(title_re='.*(御钥师|Git Keymaster).*')
    window.wait('visible ready',timeout=60)
    window.set_focus()
    step('Original signed 1.14.0 window is responsive')
    password = wait_control({'Access password','访问密码'}, 'Edit')
    password.set_edit_text('Synthetic-Update-Acceptance-Only-2026!')
    wait_control({'Unlock','解锁'}).invoke()
    wait_control({'Settings','设置'}, 'Hyperlink').click_input()
    wait_control({'About & updates','关于与更新'}).invoke()
    wait_control({'Check for updates','立即检查更新'}).invoke()
    wait_control({'View update','查看更新'}, seconds=90).invoke()
    texts = ' '.join(c.window_text() for c in window.descendants(control_type='Text'))
    assert '1.14.1' in texts, 'Update dialog did not show the expected version'
    step('Actual application check displayed the 1.14.1 update dialog')
    window.capture_as_image().save(ROOT / 'update-offered.png')
    wait_control({'Update automatically','自动更新','下载并安装','Download and install'}).invoke()
    deadline = time.time() + 300
    while time.time() < deadline:
        try:
            if version() == '1.14.1': break
        except (OSError,win32api.error): pass
        time.sleep(2)
    assert version() == '1.14.1', 'Updater did not install the requested version'
    step('Actual native updater downloaded, verified and installed 1.14.1')
    deadline = time.time() + 90
    replacement = None
    while time.time() < deadline:
        windows = Desktop(backend='uia').windows(title_re='.*(御钥师|Git Keymaster).*',visible_only=True)
        replacement = next((w for w in windows if w.process_id()!=proc.pid),None)
        if replacement: break
        time.sleep(1)
    assert replacement is not None, 'Updated application did not restart'
    window = Application(backend='uia').connect(process=replacement.process_id()).window(handle=replacement.handle)
    window.wait('ready',timeout=30)
    step('Installed 1.14.1 restarted with a responsive native window')
    subprocess.run(['app/src-tauri/target/debug/examples/update_fixture.exe','verify'],check=True)
    step('Existing encrypted account, password and group retained')
    report['afterSha256'] = hashlib.sha256(EXE.read_bytes()).hexdigest()
    report['installedVersion'] = version()
    report['status'] = 'passed'
    save()
except Exception as exc:
    report['status']='failed'
    report['error']=str(exc)
    if window is not None:
        try:
            report['controls']=[{'type':c.element_info.control_type,'name':c.window_text()} for c in window.descendants()][:250]
            window.capture_as_image().save(ROOT / 'update-failure.png')
        except Exception as diagnostic: report['diagnosticError']=str(diagnostic)
    save()
    raise
