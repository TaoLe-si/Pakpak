# Pakpak

基于 **Rust + Tauri 2** 开发的桌面解压与压缩工具，界面采用 Windows 11 资源管理器风格的浅色设计（暖米色选中态、左侧快速入口与驱动器容量条、标签页、地址栏面包屑、右侧详情预览栏）。

## 核心原则：不集成外部引擎，算法全部在进程内运行

Pakpak **不捆绑、不调用 7-Zip、WinRAR 或任何外部解压可执行程序，也不加载外部解压 DLL**，整个安装包内只有一个应用程序 `Pakpak.exe`（外加 WebView2 系统组件）。所有解压、压缩、加密、CRC 校验都在 Pakpak 自身的 Rust 进程内完成：

- **纯 Rust 编解码库**：
  - `zip`（启用 `aes-crypto`、`zlib-rs` 纯 Rust Deflate、`lzma-rust2`、`libbz2-rs-sys` 纯 Rust BZip2、Deflate64、PPMd）：ZIP 读取、测试与写入。
  - `sevenz-rust2`（LZMA / LZMA2 / PPMd / BZip2 / Deflate / AES-256）：7z 读取、加密与压缩。
  - `rars`（纯 Rust RAR 实现）：RAR 1.3 / RAR 2.x / RAR 3 / RAR4 / RAR 5–7 解码、AES 加密、VM 滤镜、固实流、跨卷合并与 **纯 Rust RAR 写入器**（可创建 RAR5 和 RAR2.9 压缩包）。
  - `cab`（MSZIP / LZX / Store 读取，MSZIP / Store 写出）、`delharc`（LHA/LZH）、`ruzstd`（纯 Rust Zstandard 解码与压缩）、`lzma-rust2`（XZ / LZMA-Alone / Lzip 纯 Rust 编解码）、`brotli`、`lz4_flex`。
- **本工程自研解析器与编解码算法**（`src-tauri/src/formats/`）：
  - **TAR 读写器**（`tar.rs`）：ustar、GNU 长文件名 `L`、PAX 扩展头 `x/g`、GNU base-256 大数字编码、512 字节块对齐与校验和；未压缩 `.tar` 采用 `Seek` 跳跃索引秒开并支持随机偏移提取。
  - **ISO 9660 读取器**（`iso.rs`）：支持 2048 标准逻辑扇区与 2352 原始 CD 扇区（Mode 1/2 自动识别数据偏移）、Joliet UCS-2BE 中文补充卷描述符、Rock Ridge `NM` 文件名扩展（含 `CONTINUE` 拼接）、`;1` 版本号清理、多 extent 文件合并与目录防环。
  - **Unix `ar` 与 Debian `deb`**（`ar.rs`）：GNU 字符串表 `//` 与 `/offset` 长名、BSD `#1/len` 内联名；DEB 自动把 `data.tar.*` 映射为文件树、`control.tar.*` 映射到 `DEBIAN/`，流式解压不占用大块内存。
  - **RPM 解析器**（`rpm.rs`）：签名头/主头 8 字节对齐解析、包名/版本/架构元数据提取、负载压缩格式嗅探与 CPIO 负载流式读取。
  - **CPIO 读写器**（`cpio.rs`）：`newc` (`070701`)、CRC (`070702`)、`odc` (`070707`) 解析与 `newc` 写入。
  - **XAR 解析器**（`xar.rs`）：自研轻量 XML TOC 解析器（实体转义、嵌套 `<file>`）、zlib 解压 TOC、堆块 raw/gzip/zlib/bzip2/lzma 流式解码。
  - **Unix `.Z`（LZC）LZW 压缩与解压器**（`z_lzw.rs`）：严格实现 ncompress 的 LSB 位打包、`n_bits × 8` 组对齐宽度增长（`boff` 基准）与 CLEAR 块重置。**已与 GNU `gzip -dc` 做双向字节级交叉验证**（5 组真实 `compress` 样本解码 SHA256 完全一致，6 组自研编码样本经 GNU `gzip -dc` 还原 100% 一致）。

## 文件拖出与下拉控件细节

- **从压缩包拖出到资源管理器或桌面**。在归档列表中拖动单个文件、整个文件夹或多选项。悬停时只通过 `FileGroupDescriptorW` 提供文件名等元数据，使用系统复制光标。资源管理器在放下后请求 `FileContents` 时，Pakpak 才解压到 `%TEMP%\PakpakDrag\` 下的独立目录，并通过文件流交付。拖动中按 Esc 取消不会解压。成功放置后约 45 秒清理暂存目录，常规启动时清理超过 10 分钟的遗留目录。
- 同时选中父目录与子项时只拖出一份。搜索结果中来自不同目录的同名文件会自动加序号。加密条目首次需要密码时，输入后重新拖动选中项即可。路径过长、无法用 Windows 虚拟文件格式表示时，请进入子目录拖出或使用解压功能。
- **自绘 Fluent 下拉框（替代原生 `<select>` 系统弹出菜单）**：原生 `<select>` 在 Windows WebView2 里弹出的是系统 Win32 菜单，滚动条与配色不受页面 CSS 控制。`src/select.ts` 将所有弹窗与设置页内的 `<select>` 增强为自绘下拉面板（挂在 `document.body` 下 `position: fixed` 定位，不会被弹窗 `overflow` 裁剪），支持分组标题、选中态对勾、赤陶色高亮、键盘上下键/Enter/Esc 导航与外部点击关闭，滚动条统一使用全局细圆角样式；底层原生 `<select>` 的值与 `change` 事件保持同步，原业务逻辑零改动。

## 解压进度条显示

窗口中央的任务卡与底部状态栏同步显示进度，两处均可取消。密码窗口显示在任务卡上方，重试沿用同一张卡片。操作完成后保留 8 秒，失败提示保留 15 秒。普通解压完成后可直接打开目标文件夹。

## 遇到同名文件或任务中断时

- 解压前会检查压缩包和分卷的大小、修改时间以及选中条目是否仍有效。如果文件在打开后被替换，请重新打开再操作。解压不能覆盖当前压缩包或其分卷，可以改用自动重命名。
- 解压按文件写入临时文件，读取出错或长度不符时保留该文件原有内容。跳过和自动重命名也会处理写入期间新出现的同名文件。取消整个任务时，已经完成的文件会留在目标目录。
- 新建压缩包时，保存位置已有文件会先提示确认。确认后如果目标大小、修改时间或分卷列表变化，任务会停止。分卷按实际文件名检查，旧卷比新卷多时请换用其他名称或目录。
- 分卷替换途中遇到文件占用或取消时，程序会尝试恢复原有各卷。如果恢复也被阻止，请按错误提示检查输出目录和保留的 `.pakpak-restore-*` 备份目录。突然断电或强制结束进程可能中断此过程。

## 支持格式一览

### 解压与浏览
ZIP / ZIPX、7Z（含 `.7z.001` 分卷与 SFX 内嵌 7z 扫描）、RAR（RAR 1.3 至 RAR7，含 `.partN.rar` / `.r00` 分卷、加密文件头、SFX）、CAB、ISO / IMG（ISO9660+Joliet+RockRidge）、LHA / LZH、TAR / OVA、TAR.GZ / TGZ、TAR.BZ2 / TBZ2、TAR.XZ / TXZ、TAR.ZST / TZST、TAR.LZMA、TAR.LZ / TLZ、TAR.Z / TAZ、TAR.LZ4、TAR.BR、GZ、BZ2、XZ、ZST、LZMA、LZ（Lzip）、LZ4、BR、Z（Unix compress）、CPIO（含 `.cpio.gz` 等）、RPM、DEB、AR / `.a`、XAR / PKG（XAR 容器），以及 JAR / APK / EPUB / XPI 等 ZIP 容器。

由于坚持“不集成外部引擎”，RAR 压缩使用纯 Rust RAR 编码器实现；部分专有或必须依赖 C 引擎的格式（例如 NSIS 安装包内嵌流、WIM、DMG HFS+/APFS、跨盘 ZIP64 多磁盘分卷）不在纯 Rust 覆盖范围内，软件会对这类文件给出明确的提示而不崩溃。

### 创建压缩包
ZIP（支持 AES-256、ZIP 原地追加/删除条目时使用 `raw_copy_file` 无损复制未改动条目）、7Z（AES-256、文件头加密、`.001` 分卷）、RAR5 / RAR2.9（密码、文件头加密、固实、`.part1.rar` 分卷）、TAR 及 11 种 TAR 压缩组合、CAB（MSZIP）、CPIO（及压缩 CPIO），以及 GZ / BZ2 / XZ / ZST / LZMA / LZ / LZ4 / BR / `.Z` 单文件压缩。

## 默认打开方式与文件关联（无需管理员权限）

- 所有文件关联都写入当前用户注册表 `HKCU`：
  - 为每个扩展名建立独立 ProgID `Pakpak.<ext>`（含图标、`FriendlyTypeName`、打开命令 `"%1"`）。
  - 写入 `Software\Pakpak\Capabilities` 和 `Software\RegisteredApplications`，使 Pakpak 出现在 **Windows 设置 → 应用 → 默认应用** 列表中。
  - 写入 `OpenWithProgids` 与 `Applications\<exe>\SupportedTypes`，让 Pakpak 出现在资源管理器右键 **“打开方式”** 菜单中（不会强占默认打开方式）。
- 在 **设置 → 文件关联** 中（「设为默认」与「关联后缀名」两套操作分离）：
  - **「设为默认压缩工具」**：一键把推荐压缩格式的默认打开方式设为 Pakpak；也可点击 **「按勾选设为默认」** 批量设置勾选后缀，或点击任意一行的 **「设为默认」** 单独设置。
  - **「关联后缀名（仅加右键“打开方式”，不改默认）」**：点击 **「关联选中后缀名」** 仅把勾选格式加入右键“打开方式”候选，点击 **「移除未勾选关联」** 移除未勾选格式的 Pakpak 关联与默认映射。
  - **默认状态如实统计（双重核对）**：只有同时满足「`UserChoice` 或 `HKCU` 默认记录指向 Pakpak」且「系统解析器 `AssocQueryStringW`（双击实际启动的程序）也解析为 Pakpak」才标记为默认。Windows 10/11 的哈希保护会忽略没有合法 `UserChoice` 哈希的直接 `HKCU` 写入（例如 `.zip` 写成 `Pakpak.zip` 但双击仍走 WinRAR），此时界面如实显示 `当前：WinRAR` 而不是谎报默认；仅 `OpenWithProgids` 候选显示为「已在“打开方式”中」。
  - **受保护后缀的生效方式**：点击「设为默认压缩工具」/「按勾选设为默认」/行内「设为默认」时先直接写入（无保护的后缀会立即生效）；对仍被系统忽略的后缀，可使用 **「系统弹窗确认默认」**（或在行内点「设为默认」后自动触发），通过 `ShellExecuteEx` 的 `openas` 动词逐个打开 Windows 原生「打开方式」窗口（提供可正常打开的样本文件避免关联失败），由用户勾选「始终使用此应用」选 Pakpak 后由 Windows 自己写入带哈希的 `UserChoice`，100% 生效。
  - 提供 **「系统设置」** 按钮直达 Windows「默认应用」页面（Win10 可点「按文件类型指定默认应用」手动指定）。
- 支持命令行直接传入文件路径 `Pakpak.exe "D:\test.rar"` 直接打开归档；非离屏模式下启用了单实例转发，双击第二个压缩包会在已有窗口中新标签页打开。

## Windows 右键菜单（设置 → 右键菜单）

纯静态注册表动词，**不注入任何 DLL 到资源管理器、不需要管理员权限、不修改 WinRAR 等其他软件的 ProgID 键**，点击应用后立即生效（无需重启资源管理器），卸载安装包时自动清理。

- **压缩包右键 →「Pakpak」子菜单组**（写入 `HKCU\Software\Classes\SystemFileAssociations\<末级后缀>\shell\Pakpak`，用 `SubCommands` + 子键控制顺序）：
  - `用 Pakpak 打开`（`--open "%1"`）：在 Pakpak 新标签页打开浏览。
  - `解压到当前文件夹`（`--extract-here "%1"`）：直接解压到压缩包所在目录（`folderMode = direct`），带进度卡片与取消、密码自动提示重试，无需先打开压缩包界面。
  - `解压到同名文件夹`（`--extract-to "%1"`）：解压到 `<目录>\<压缩包去扩展名>`（如 `report.tar.gz` → `report\`），内容直接放入该文件夹不额外多套一层。
  - 后缀按**最后一段扩展名**注册（`a.tar.gz` 匹配 `.gz`，并额外覆盖 `.001` 首卷），符合资源管理器的 `SystemFileAssociations` 查找规则。
- **任意文件 / 文件夹右键 →「添加到 Pakpak 压缩包…」**（`*\shell\PakpakCompress` 与 `Directory\shell\PakpakCompress`，命令 `--compress "%1"`）：打开预填好来源的打包窗口，默认保存目录取所选文件所在目录。
  - **多选合并**：静态动词在资源管理器多选时会被「每个选中项调用一次进程」触发。Pakpak 通过单实例参数队列 + 前端 450ms 防抖归批，把同一次多选的多进程调用合并为**一个打包窗口**或顺序执行的解压任务，不会连弹十几个窗口。
- **文件夹 / 桌面空白处右键 →「在此处新建 Pakpak 压缩包…」**（`Directory\Background\shell\Pakpak`，命令 `--compress-here "%V"`，默认关闭可在设置勾选）：自动读取当前文件夹内容并带入打包窗口。
- 设置页提供总开关、子项勾选、实时 HKCU 注册状态、「应用右键菜单设置」与「注销全部右键菜单」；配置持久化在 `settings.json` 的 `ctxMenu` 字段，启用状态下启动时会自动校正 `exe` 路径。
- **在右键菜单哪里看到它？**
  - **Windows 10**：直接出现在右键菜单及「Pakpak」子菜单中。
  - **Windows 11**：位于 **右键 →「显示更多选项」** 或 **按 `Shift + F10`** 打开的完整菜单中。
  - 说明：微软要求进入 Windows 11 第一级现代菜单必须使用 `IExplorerCommand` COM DLL 并注册带包身份的应用（MSIX 或 Sparse Package，且 Sparse Package 需要本机受信任的代码签名证书）。为了避免向 Explorer 注入 DLL 的稳定性风险、也避免把自签名证书塞进系统受信任根证书库，Pakpak 选用纯静态注册表方案，并如实标注入口位置。
- 命令行无头操作（不开窗口，立即退出）：`pakpak.exe --register-context-menu`、`pakpak.exe --unregister-context-menu`。

## 离屏渲染模式（不打扰桌面工作）

Pakpak 内置离屏渲染模式，窗口从创建第一帧起就位于所有显示器之外，全程不弹可见窗口、不抢焦点、不占任务栏、不模拟鼠标键盘、不转发到正在使用的 Pakpak 实例：

```bash
# 离屏驻留模式（不截图，窗口位于 (-20000, -20000)）
pakpak.exe --offscreen

# 离屏渲染并保存 PNG 截图，完成后自动退出（--headless 等价于 --offscreen）
pakpak.exe --offscreen --screenshot "D:\out\home.png"
pakpak.exe --offscreen --screenshot "D:\out\assoc.png" --offscreen-view assoc
pakpak.exe --offscreen --screenshot "D:\out\ctxmenu.png" --offscreen-view ctxmenu

# 离屏打开指定压缩包截图
pakpak.exe --offscreen --screenshot "D:\out\archive.png" "D:\test.zip"
```

- 实现机制（`src-tauri/src/offscreen.rs` 与 `lib.rs`）：`--offscreen` / `--screenshot` 会把主窗口初始配置改为 `x = -20000, y = -20000`、`focus = false`、`skip_taskbar = true`、`always_on_top = false`，并禁用单实例插件与窗口激活；用 `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT)` 抓取 WebView2 离屏表面，经纯 Rust `flate2` + `crc32fast` 编码为标准 PNG。
- 离屏实例不加载单实例转发，也不在启动时注册文件关联或右键菜单。最近记录和设置变更仅在该离屏实例内存中生效。显式传入的解压操作仍会实际写入目标文件，请使用测试目录。
- 退出码：`0` 成功；`2` 截图抓取失败；`3` 离屏模式下 WebView2 初始化失败（离屏模式**绝不弹错误消息框**）。
- 注意：若在受限环境触发了 WebView2 兼容自愈合（先启动旧进程再在 3.2s 后拉起兼容参数新进程），脚本等待时请以「目标 PNG 文件已生成且进程退出」为准（例如 Python `subprocess.run(..., capture_output=True)` 会自然等待子进程继承的管道关闭，或轮询文件大小稳定）。

## 开发与打包

依赖：Node.js 18+、Rust stable（`x86_64-pc-windows-msvc`）、Visual Studio Build Tools（含 C++ 工具集）与 Windows SDK、WebView2 运行时（Windows 11 自带）。

```bash
npm install
npm test                   # 前端任务状态、密码重试、拖出结果和路径回归测试（Node.js 22.18+）
npm run tauri dev          # 开发调试
npm run tauri build        # 生成 release 程序和 NSIS 安装程序
```

在本机脚本环境（MSYS/Git Bash 环境变量混杂、`reg.exe` 受限导致 vcvars 无法自动识别 SDK）下，可以使用项目自带的纯 Python 环境构造脚本，不依赖 `reg.exe` 且避免 Git 自带的 `link.exe` 抢占 MSVC 链接器：

```bash
python scripts/build.py test        # 运行全部 Rust 单元测试与跨引擎集成测试
python scripts/build.py npm run build
python scripts/build.py tauri build --bundles nsis
```

> **重要**：正式发行版必须用 `tauri build`（或 `npm run tauri build`）构建，不要直接用裸 `cargo build --release`。Tauri CLI 会启用 `tauri/custom-protocol` feature 并把 `frontendDist` 静态资源嵌入二进制；裸 `cargo build --release` 不带 `custom-protocol`，会被当成开发模式去加载 `http://127.0.0.1:1420`（`devUrl`），没开 Vite 时界面会显示 `ERR_CONNECTION_REFUSED`。

NSIS 安装包位于 `src-tauri/target/release/bundle/nsis/Pakpak_1.0.0_x64-setup.exe`，默认安装到当前用户目录 **`%LOCALAPPDATA%\Pakpak`**（主程序 `pakpak.exe`），无需管理员权限，界面语言为简体中文（同时内置 English）。

命令行辅助开关（均无头执行、不开窗口、立即退出）：

| 参数 | 作用 |
| --- | --- |
| `--register-associations` | 写入 Pakpak ProgID、`OpenWithProgids` 候选、Capabilities 与 `RegisteredApplications`（不改默认） |
| `--register-context-menu` / `--unregister-context-menu` | 注册推荐右键菜单 / 注销全部右键菜单，并同步 `settings.json` |
| `--uninstall-cleanup` | 卸载清理：移除全部 Pakpak 右键菜单键及 Pakpak 自有文件关联（仅删除指向 `Pakpak.<ext>` 的默认值与 `UserChoice`，绝不动其他软件的关联） |

卸载行为：通过 NSIS 钩子 `src-tauri/windows/installer-hooks.nsh`（`NSIS_HOOK_PREUNINSTALL`）调用 `pakpak.exe --uninstall-cleanup` 自动清理上述注册表项；升级重装（`/UPDATE`，`$UpdateMode = 1`）时跳过清理以保留用户设置。默认卸载保留 `%APPDATA%\Pakpak\settings.json`，只有勾选「删除应用数据」或传入 `/DELETEAPPDATA` 时才清除。

## 安全设计

- Zip Slip / `..` 路径穿越、盘符前缀、ADS 冒号、控制字符和 Windows 保留设备名（`CON`、`NUL`、`COM1` 等）清洗。
- 解压前调用系统 API 检查目标盘剩余空间是否充足。
- RAR 解压先写入 `.pakpak-*.part` 私有暂存文件，所有条目 CRC 与密码校验通过后再统一移动到最终目标位置；失败或取消时自动清理暂存文件。
- 默认不跟随归档内指向压缩包外部的符号链接，也不跟随本地文件树中的符号链接，避免越界覆盖。

## 许可证

本项目采用 **MITNC-1.1（MIT + No Capture License，`SPDX-License-Identifier: LicenseRef-MITNC-1.1`）**，完整原文见 [LICENSE](./LICENSE)。
第三方 Rust 依赖各自遵循其原有许可证（Apache-2.0 / MIT 等）。
