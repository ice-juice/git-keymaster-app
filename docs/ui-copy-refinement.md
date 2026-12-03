本次在 `dev` 工作区落实界面文案精简，基线为 `0eb3fa7`。桌面和移动端共用说明气泡，中英文动作文案同步调整。

| 用户标准 | 已落实的行为 |
| --- | --- |
| 标题不配复述副标题 | `PageHead` 和工具子页移除描述接口；身份总览、账密、2FA、文件、备忘录、同步、设置及工具页直接展示标题和操作。初始化与身份向导的必要说明放到标题旁的 `i`。 |
| 模块下不默认堆说明 | 清理统计卡片、工具入口、设置项、寄存柜和首次引导的重复说明。空状态采用简短状态和就地操作按钮。 |
| 免责声明和更新时间仅页脚一次 | 当前页面没有通用免责声明或产品更新时间，不新增这些内容。文件修改、同步检查、快照和寄存到期时间是业务数据，保留在对应位置。寄存柜的一般存储说明保留在现有页脚，删除连接卡片的重复表述。 |
| 按钮明确动作 | 使用“检查全部身份”“添加验证器”“选择备份文件”“检查云端状态”“立即同步”；复制按钮标明对象，寄存柜确认按钮标明“停止分享”“删除寄存文件”等实际动作。 |
| 必要解释默认收起 | `InfoTip` 统一使用 `i`，支持鼠标悬停、键盘聚焦、点按、Esc 和外部点击；同时仅显示一个气泡，窄屏自动换行并限制在视口内。 |

影响操作结果的内容继续直接显示：覆盖恢复范围、备份包含机密、领取扣次、分享权限、操作结果待确认、未保存/未应用状态、系统不支持截图防护，以及身份验证会临时写入 SSH 配置和加载私钥。同步冲突的差异、修改时间和保留选择也保持可见。

公共提示气泡位于 `app/src/ui/common.tsx`，字段和卡片复用同一组件。移动端设置行的气泡与设置按钮分开，查看说明不会切换设置。文件传输工具原有的手机断点规则已移入移动端样式表，使用平台作用域。

检查结果记录在 [validation.json](evidence/ui-copy/validation.json)：

| 检查 | 结果 |
| --- | --- |
| `npm run build` | TypeScript 与 Vite 生产构建通过，2400 个模块；保留已有的大包和动态导入提示。 |
| `npm run test:unit` | 178 项通过，0 失败。 |
| Oxlint | 0 错误、192 条警告。与基线按文件、规则、消息和级别比较，新增和移除均为 0。 |
| `node scripts/check-style-isolation.mjs` | 通过。 |
| `node scripts/test-ui-copy.cjs` | 26 组通过：实际页面渲染、气泡鼠标/键盘/触摸交互、空状态操作、密码生成、同步备份、移动设置及中英文窄屏布局；无页面异常或控制台错误。 |
| `node scripts/test-onboarding-ui.cjs` | 14 组通过，含草稿、恢复原操作、能力限制和减少动态效果。 |
| `node scripts/test-onboarding-layout.cjs` | 7 种尺寸/语言组合通过，覆盖 320–1136px，含页脚、滚动、主题切换。 |
| `node scripts/test-locker-ui.cjs` | 16 组通过，含次数规则、取消、重复提交、未确认结果、删除确认及三个主题。 |
| `node scripts/test-sync-conflicts-ui.cjs` | 980px、390px 两种宽度通过，包含版本变化、忙碌保留选择和上传待完成。 |
| `git diff --check` | 通过。 |

浏览器验收使用实际 React 组件和隔离的内存 IPC 数据，不接触真实保险库、系统配置、剪贴板或云存储。它验证界面布局、文案和交互，不代表原生系统能力、真实云同步或安装包验收。

复现时在项目 `app` 目录启动 Vite，再从项目根目录运行上述脚本。界面脚本通过 `GKM_UI_URL` 指定服务地址；同步冲突脚本使用 `GKM_SYNC_TEST_URL`。现有验收脚本新增 `GKM_UI_OUT`，用于将本次结果写到独立目录，避免覆盖历史记录。新脚本的输出位置由 `GKM_UI_COPY_OUT` 控制。

本次服务地址为 `http://127.0.0.1:15329`。本机文件监听曾拖慢 Vite，因此验收服务临时采用 `server.watch: null`，仓库的 Vite 配置保持原设置。新界面脚本仅为一次性、无用户数据的浏览器允许 localhost 开发连接，不改变用户浏览器设置。临时测试入口在脚本结束后自动清理。

截图已人工核对：

- [桌面设置](evidence/ui-copy/settings-980-zh.png)
- [手机设置](evidence/ui-copy/settings-390-zh.png)
- [320px 英文深色设置](evidence/ui-copy/settings-320-en.png)
- [工具箱](evidence/ui-copy/tools-desktop.png)
- [手机备份](evidence/ui-copy/backup-390.png)

详细结果：[界面检查](evidence/ui-copy/ui-copy-check.json)、[首次引导](evidence/ui-copy/onboarding-check.json)、[引导布局](evidence/ui-copy/onboarding-layout-check.json)、[寄存柜](evidence/ui-copy/locker-check.json)、[同步冲突](evidence/ui-copy/sync-conflicts-check.json)。
