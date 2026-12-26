# LiteShot

轻量级 Windows 桌面截图、录屏与文字识别工具，基于 **纯 Rust + Win32 + Direct2D / DirectWrite + Media Foundation + Windows Media OCR + WinHTTP** 原生编写。

无 Qt / Electron / WebView2 / CMake / vcpkg 依赖，`cargo build --release` 即可生成单个绿色可执行文件。

## 核心功能

- **区域截图**：全虚拟桌面（多显示器）瞬时冻结捕获、智能窗口悬停吸附、8 向边框拖拽缩放、像素级放大镜取色（按 `C` 复制色值）、一键复制 / 保存 PNG·JPEG。
- **截图标注**：在选区工具栏绘制矩形 / 椭圆 / 马赛克标注，支持 5 种颜色、3 档线宽与颗粒度、左键直接拖动/四角缩放已画标注、`Delete` 删除与逐笔撤销；标注实时预览并写入复制 / 保存的图片，OCR、翻译和长截图仍读取未标注的原始像素。
- **滚动长截图**：自动滚动 / 手动滚动双模式、粘性顶栏与底栏识别排除、右侧滚动条干扰排除、实时缩略图预览侧栏、支持暂停/继续/完成并复制/保存/识别/翻译；覆盖窗口启用 `WDA_EXCLUDEFROMCAPTURE`，不会被截进成片。
- **屏幕录制**：从首页或全局快捷键进入，拖选区域或单击窗口后即开始录制；使用 Windows 原生 Media Foundation 编码为 H.264 MP4（30 FPS、包含鼠标指针），录制控制条支持暂停 / 继续 / 完成 / 取消，完成后自动保存到设置中的保存目录。
- **提取文字 (OCR)**：调用 Windows 原生 `Windows.Media.Ocr` 离线引擎（零额外模型体积，自动优先中文，支持切换系统已安装语言包），左侧图片叠加可点击单行复制的高亮框，右侧原生可编辑文本框；超长截图自动分块识别并去重。
- **在线翻译**：独立对照翻译窗口（480ms 自动防抖翻译、语言互换、失败重试、复制并关闭），内置：
  - `Index Translate`（默认，免费免密，国内直连）
  - `Google 翻译`（免费）
  - `MyMemory`（免费）
  - 自定义 OpenAI 兼容 API（支持 DeepSeek / 通义千问 / Ollama / OpenAI 等）；API 地址、API Key 与模型输入框默认留空

## 全局快捷键

每个功能都支持录入 **3 组**全局快捷键，设置页会显示 3 个独立槽位。首次使用默认只占用第 1 槽，其余留空；点击槽位后直接按组合键录入，录入时按 `Backspace` / `Delete` 清空该槽，按 `Esc` 取消，冲突会以红色标出。旧版本保存的单组快捷键会自动迁移到第 1 槽。

| 功能 | 默认快捷键（第 1 槽） |
| --- | --- |
| 区域截图 | `Ctrl+Alt+A` |
| 长截图 | `Ctrl+Alt+S` |
| 提取文字 (OCR) | `Ctrl+Alt+O` |
| 截图翻译 | `Ctrl+Alt+T` |
| 独立翻译窗口 | `Ctrl+Alt+W` |
| 屏幕录制 | `Ctrl+Alt+Shift+R` |

所有快捷键、浅色/深色主题、主色调（极光紫 / 晴空蓝）、托盘图标显示/隐藏、OCR 语言、翻译引擎及保存目录均可在「设置」页自定义，配置保存于 `%APPDATA%\LiteShot\config.json`。旧版本在未配置 API Key 时遗留的 DeepSeek 默认地址和模型会在加载时自动清理；已有 API Key 或自定义配置会保留。隐藏托盘图标后快捷键依然有效，重新运行 `LiteShot.exe` 即可唤出主窗口。

## 屏幕录制

- 点击首页「开始录制」、托盘菜单「屏幕录制」，或按默认快捷键 `Ctrl+Alt+Shift+R`。
- 拖选任意区域，或单击窗口直接选中悬停窗口；松开鼠标后立即开始录制。
- 录制时控制条支持暂停 / 继续、完成并保存、取消并删除临时文件；再次按屏幕录制快捷键也会完成并保存。
- 成片为 H.264 编码的 MP4（30 FPS，包含鼠标指针），自动保存到设置中的保存目录，文件名为 `LiteShot_Record_日期_时间.mp4`。当前版本仅录制画面与鼠标指针，不包含系统音频或麦克风声音。

## 截图模式快捷操作

- 单击窗口：直接选中悬停窗口
- 双击 / `Enter`：复制截图
- `Esc` / 右键：重置选区或取消
- `C`：复制光标处 `#RRGGBB` 色值
- `Ctrl+Z`：撤销最后一次标注（也可点击工具栏撤销按钮）
- `Ctrl+S`：保存图片 · `Ctrl+O`：提取文字 · `Ctrl+T`：翻译 · `Ctrl+L`：长截图
- `Delete` / `Backspace`：删除当前选中的标注
- 方向键：选区或当前选中标注微调 1px（`Shift` + 方向键：10px）

## 构建与测试

仅需安装 Rust (`x86_64-pc-windows-msvc`)：

```powershell
# 运行单元测试
cargo test

# 编译单文件 Release 正式版
cargo build --release
```

产物位于 `target\release\LiteShot.exe`。

### 生成 Windows 安装程序

安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php) 后运行：

```powershell
# 首次安装编译环境（当前用户安装，无需管理员）
winget install --id JRSoftware.InnoSetup --exact --scope user

# 使用 Cargo.toml 当前版本重新生成安装包
.\scripts\build-installer.ps1

# 下次发布时自动升级补丁版本号，并生成安装包
.\scripts\build-installer.ps1 -Bump patch

# 或明确指定版本号
.\scripts\build-installer.ps1 -Version 0.2.0
```

脚本会先执行 `cargo test` 和 `cargo build --release`，再生成 `dist\LiteShot-Setup-<版本>.exe`。安装包使用固定 AppId 和原安装目录，后续版本会直接覆盖升级；安装前会自动结束正在运行的 LiteShot 进程，无需手动关闭，用户配置仍保存在 `%APPDATA%\LiteShot\config.json`，不会被覆盖。

## 运行日志与故障排查

运行日志保存在 `%APPDATA%\LiteShot\logs\liteshot.log`，单文件超过 2 MB 时会轮转到同目录的 `liteshot.prev.log`。也可以在应用的「关于」页面点击「打开日志目录」。

日志会记录启动、主窗口显示/隐藏/最小化/最大化、OCR 与翻译任务结果、滚动截图与屏幕录制会话，以及未捕获的 panic 位置与调用栈；敏感正文不会写入日志。

## License

[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE)

Licensed under the [MIT + No Capture License (MITNC-1.1)](LICENSE) (`LicenseRef-MITNC-1.1`).
