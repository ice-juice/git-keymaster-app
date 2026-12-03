# Windows MSI 代码页修复证据

修复范围仅为 WiX 打包配置及生成/校验脚本。保留中文产品名“御钥师”、英文 MSI 安装界面（1033）、既有应用 identifier、版本和 updater 公钥。不关闭 ICE 验证，不改业务代码。

## 可复现原因

Tauri CLI v2.11.4 的默认 WiX 语言为 en-US，数据库代码页采用英文 UI 的 1252；其模板未显式设置 Product/@Codepage，Package/@SummaryCodepage 则来自 `TauriCodepage`。原 `prepare-lang.mjs` 又删除 WiX 语言配置。中文产品名因此无法编码。

使用 Tauri 固定的官方 WiX 3.14.1 工具包，SHA-256：

```text
6ac824e1642d6f7277d0ed7ea09411a508f6116ba6fae0aa5f2c7daa2ff43d31
```

最小夹具仅包含惰性文本文件与 `WixUI_Minimal`，没有安装或执行生成 MSI。

| 产品名 / 设置 | Candle | Light | 结果 |
| --- | --- | --- | --- |
| Git Keymaster / 默认 en-US 1252 | 0 | 0 | MSI生成 |
| 御钥师 / 默认 en-US 1252 | 0 | 311 | LGHT0311，无MSI |
| 御钥师 / 仅摘要改936 | 0 | 311 | LGHT0311，无MSI |
| 御钥师 / en-US locale数据库和摘要均936 | 0 | 0 | MSI生成，正常ICE验证通过 |
| 御钥师 / zh-CN默认936 | 0 | 0 | MSI生成，但界面语言改变，未选用 |

失败日志的脱敏关键内容：

```text
probe.wxs(3) : error LGHT0311 : A string was provided with characters that are not available in the specified database code page '1252'. Either change these characters to ones that exist in the database's code page, or update the database's code page by modifying one of the following attributes: Product/@Codepage, Module/@Codepage, Patch/@Codepage, PatchCreation/@Codepage, or WixLocalization/@Codepage.
```

## 最终配置验证

新增 `app/src-tauri/windows/wix-en-us.wxl`，同时固定 `Codepage="936"`、`TauriCodepage=936`、`TauriLanguage=1033`。`tauri.conf.json` 和 `prepare-lang.mjs` 均使用该 locale 映射，保留其他 WiX 选项。

使用**最终源文件**再次执行夹具 Light 链接，退出码0、正常ICE验证完成；Dark只读反编译退出码0并确认：

```xml
<Product Codepage="936" Language="1033" Name="御钥师" Version="1.14.0" ... />
<Package SummaryCodepage="936" ... />
```

已执行并通过：

```text
node scripts/check-release-invariants.mjs --test
node scripts/check-release-invariants.mjs
node scripts/check-release-invariants.mjs --prepared unified
```

`--test` 在独立临时夹具中实际运行 `prepare-lang.mjs unified` 两次，验证旧配置被修复、第二次幂等、locale文件不被覆盖、其他WiX选项保留，以及identifier/版本/updater公钥不变。负例验证数据库代码页1252、摘要1252、安装语言2052均被校验拒绝。

## 证据边界

CI原始日志未输出LGHT详细码，本地证明的是与其配置一致的确定性失败，不声称已排除CI全部其他原因。以上最小夹具成功不等于实际应用MSI已签名或安装成功；实际候选结果见下节。v1.14.0原tag不由本修复改写，后续打包配置提交及产物覆盖来源需在发布记录中明确标注。

## 实际 CI 应用文件的仅打包验证：成功但不可发布

输入应用文件由父会话从已用真实 updater 公钥验签的 CI NSIS 安装包静态解包取得，应用源码对应 `676cb5a3d765da8f29cc005e7faa41e1c1379cdf`。未运行应用、安装器或重新编译业务代码。

| 内容 | 字节数 | SHA-256 |
| --- | --- | --- |
| 父会话验证的原NSIS包 | 以原产物记录为准 | `2d22f67cb782a7e7c610ed40282e86513fa3e1ec5d4632229c6ff0b9fce4f42e` |
| 提取的 `git-keymaster.exe` | 31,353,344 | `1850101b0a88ecbd13435ab9e15007bb8c0016532ff0f935936d3a75483cb9a1` |
| 本地仅打包的MSI〔不可发布〕 | 11,284,480 | `6f8b1071141ed4b420746d9e79338b5803543848628682ac85a427acb7ae6514` |

在 `<项目根目录>/app` 将 `CARGO_TARGET_DIR` 指向隔离目录 `.xiaojiu/msi-repair/target` 后执行：

```text
npx tauri bundle --bundles msi --no-sign --ci --verbose
```

退出码0，生成 `.xiaojiu/msi-repair/target/release/bundle/msi/御钥师_1.14.0_x64_en-US.msi`。Candle和Light正常执行，没有关闭ICE。仍有Tauri模板产生的ICE03/40/57/61警告，不能写成“零警告”。静态反编译确认产品名御钥师、版本1.14.0、语言1033、数据库/摘要代码页936，包内EXE哈希与输入一致；未改变应用identifier或updater公钥。

然而，Tauri提示无法重写已打包二进制的bundle type。字节检查确认该EXE仅有 `__TAURI_BUNDLE_TYPE_VAR_NSS`（偏移24,609,778），没有未打包的UNK或MSI标记。因此该产物保留NSIS类型，**只作为代码页修复验证，禁止上传发布**。

精确边界：通用 updater 插件会用bundle type选择默认安装器类型；当前应用在 `update/checker.rs` 显式指定 `windows-x86_64`，覆盖了插件的类型细分目标选择，Windows安装执行又按下载内容判断。故不能据此声称当前应用必然更新失败；但该MSI包含NSS身份，尚无正确更新/卸载连续性证明，不接受此不一致作为正式产物，也不通过手工修改已验签EXE字节掩盖。

## 限定一次性的 CI 修复流程

新增 `.github/workflows/repair-windows-1.14.0.yml`，仅release分支且本workflow路径变化时触发，也声明无输入的手动入口；不修改main或原tag。

- 固定应用源为 `676cb5a3d765da8f29cc005e7faa41e1c1379cdf`，验证 `v1.14.0^{commit}` 相同，并验证它是触发overlay提交的祖先。
- 只覆盖四个已审文件：tauri配置、英文WiX locale、prepare-lang及发布校验脚本。先对配置做结构比较，唯一允许变化是WiX language映射。OAuth Client ID显式为空，保持原批次行为。
- 在Windows CI执行 `npm ci` 后，与主发布流程一致地执行 `npx tauri icon public/logo.svg`，从固定源码的同一SVG重新生成图标，再准备品牌配置。从源执行 `tauri build --bundles nsis,msi --ci --verbose`，仅该构建步骤使用现有CI updater签名环境变量；不导出或复制私钥。
- 严格要求NSIS/MSI及各自`.sig`存在，使用原应用 `update/minisign.rs` 和嵌入公钥真实验签；静态解包后分别验证NSS/MSI标记，并将标记在内存中归一化后比对两EXE，确保其余字节一致。归一化仅用于比较，不写回产物。
- 每次上传前重新确认目标仍为v1.14.0草稿，只写四个固定资产及来源JSON。来源包含应用SHA、包装overlay SHA、文件哈希、payload哈希和run URL；不发布Release、不改标签、不写latest.json。清单修复由父会话后续处理。
- 没有 `continue-on-error`；失败留下CI证据，不上传未验证包。本地已验证workflow YAML、所有PowerShell块和内联JavaScript语法，尚未声称该workflow实际运行成功。

原始本地日志留在 `.xiaojiu/msi-repair`。本文只保留脱敏摘要；实际发布应以该一次性CI运行的完整结果和来源JSON为依据。
