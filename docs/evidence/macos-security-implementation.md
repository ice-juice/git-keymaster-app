# macOS 安全与权限实现证据

- 实施分支：`fix/login-macos-safety`；起始提交 `3d73458818dcf46331a6937daf9233d4073774a0`。
- 测试宿主：Windows，Rust 交叉目标 `aarch64-apple-darwin`、`x86_64-apple-darwin`。
- 本记录是当前工作树实现与验证边界，不是 macOS 正式包发布验收。

## 已实现职责

1. macOS 截图保护返回 `bestEffort`，附限制；`applied` 只表示当前进程原生设置调用成功，不承诺阻止截图。设置失败返回实际错误，自查不再把 macOS 标为无条件 `Ok`。
2. macOS 相机通过 AVCaptureDevice 查询真实授权；区分未询问、允许、拒绝、受限、不可用和未知。系统请求与等待分离，设置入口实际执行，拒绝后可以返回重试；相机打开结果与 OS 权限分开。关闭扫码时丢弃迟到取流并停止轨道。
3. macOS 屏幕扫码改为 `SCScreenshotManager.captureImageWithFilter:configuration:completionHandler:`，最低系统为 14.0；xcap 仅留 Windows。CoreGraphics 录屏预检不能区分未询问/拒绝，返回未知而非虚构状态；只有用户开始扫码才请求权限。异步捕获、逐屏错误、扫描取消、最多 8 屏与 3200 万总像素限制；迟到结果及不同 vault epoch 的结果不会带回 TOTP 秘密。不能取消的系统回调释放前保持单次扫描占用。
4. macOS 睡眠/唤醒、会话及屏幕锁定信号进入主线程串行门控。先原生遮罩或隐藏窗口、撤销会话 epoch，再等待 `lock_in_memory` 清理；前端锁定界面完成刷新和渲染后，以同 generation 确认恢复。实际移罩再次核对系统恢复状态、vault 真实无主密钥、非锁定处理中；失败继续遮蔽。独立 ssh-agent 生命周期保持原有语义。
5. 生物识别登记先创建唯一新 key reference，通过实际 ACL 读取后再发布 envelope；取消、会话变化或提交失败不删除旧绑定。配置保存失败回滚 envelope，写盘结果不确定时保留可能被引用的新 ACL key。跨工作空间状态查询不删除原登记；损坏、目录访问错误或遗留 `.prev` 不当作无登记。旧绑定不在只读状态查询时自动删除。
6. Apple 生物识别状态增加受保护存储、LA 可用性、本会话实际 ACL 验证状态、签名 identifier/team/类型、access-groups 元数据和错误分类；只读元数据不含钥匙串秘密。缺失条目、用户取消、ACL失败、交互不可用、entitlement错误分别诊断；不降低存储保护。
7. Tauri 最低系统改为 14.0，补文稿/桌面/下载/外接卷/网络卷用途说明及两语言资源。macOS plist 的 Face ID 描述与 iOS 用途分开。

## 当前验证

完整应用命令已尝试：

```text
cargo check --target aarch64-apple-darwin --lib
```

结果：未完成，依赖 `objc2-exception-helper` 的构建脚本在 Windows 上找不到 Apple Objective-C C 编译器 `cc`。因此不能记为应用 macOS 编译通过。

为验证新增 Apple 调用的真实 Rust 类型，新增 `scripts/apple-native-check`。该工程以 `#[path]` 直接引用真实源文件：`autolock/macos.rs`、`screen_protect/macos.rs`、`camera_perm/macos.rs`、`qrscan/macos.rs`、`biometric/apple.rs`；使用真实 objc2、Foundation、LocalAuthentication、ScreenCaptureKit 框架绑定。仅应用状态/Tauri 调度接口使用桩。

在 `<项目根目录>` 设置 `MACOSX_DEPLOYMENT_TARGET=14.0` 后执行：

```text
cargo check --locked --manifest-path scripts/apple-native-check/Cargo.toml --target aarch64-apple-darwin
cargo check --locked --manifest-path scripts/apple-native-check/Cargo.toml --target x86_64-apple-darwin
```

两项均通过，退出码 0；锁定的主要依赖与应用一致：objc2 0.6.4、block2 0.6.2、dispatch2 0.3.1、Foundation/LocalAuthentication/ScreenCaptureKit 0.3.2、zeroize 1.9.0。检查发现并修复了 SCContentFilter 分配方法所需 trait 引入问题。此证据覆盖原生绑定类型，不覆盖 Tauri 完整 macOS 构建、链接、系统调用结果或 UI 行为。

新增 Windows 可执行的回归测试覆盖：权限状态映射、BestEffort 限制、过早/过时代次解除遮罩被拒绝、扫描取消与单次占用、过期扫描结果不回传秘密、查询另一个工作空间保留原生物识别 envelope、损坏/不可读/旧副本不被当作首次登记。完整测试执行结果由主验收记录汇总。

## 正式发布仍需的实机证据

- 当前签名与 entitlement、Developer ID/公证、原地签名升级、Touch ID登记/取消/指纹变化/钥匙串锁定，以及密码和恢复密钥恢复。
- macOS 14 最低版本、两 CPU 架构、15.4+ 与现代系统的系统截图及 ScreenCaptureKit 录屏实际结果。
- 锁屏、短/长休眠、忙任务及唤醒首帧遮蔽时序。分布式屏幕锁通知和会话字典键不是持久不变的系统契约；已加休眠/会话通知与查询互证，仍必须以实际版本验收。不能把类型检查视为 100 ms/1 s 时限已达标。
- 相机与录屏权限拒绝/受限/重新授权、系统设置深链、显示器拔出、多屏和大图、取消后系统回调释放。
- 生成 bundle 的 plist、两个 Mach-O slice 及依赖部署目标，与 README/下载说明的14+声明一致。

本次未运行真实生物识别、请求用户权限、读取用户token、修改证书/TCC或发布安装包。

## 第二轮恢复与取消审计

- 当前窗口创建路径仅有主窗口；托盘 `show_main` 增加原生门控，保护层建立失败时保持隐藏。主线程中的恢复确认还检查实际移罩是否成功；零尺寸/窗口不可用不记为已恢复。启动立即安装监听并查询当前锁态，Ready/focus/Dock恢复重新检查原生保护。
- 录屏请求在主线程队列真正执行前再次检查本次取消与安全门控，避免关闭扫码后再弹出尚未发出的系统请求。已弹出的系统授权对话框不能由应用安全关闭，保留单次占用，迟到结果不会启动新捕获或传回秘密。
- 相机权限增加请求 ID、精确取消与单次占用；进入系统API前及回调后检查取消/锁定状态。相机UI在锁定、托盘会话失效和系统安全门控事件中关闭，释放流并取消排队请求；不能只靠主React路由卸载，因为二维码对话框可由独立root显示。
- 新增相机取消所有权测试，防止旧取消命中新请求。以上原生适配器改动已在两个Apple交叉目标重新类型检查通过；仍不代表窗口时序或系统弹窗真机通过。
