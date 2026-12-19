# LiteShot

轻量级 Windows 桌面截图工具，基于 **纯 Rust + Win32 + Direct2D / DirectWrite + Windows Media OCR + WinHTTP** 原生编写。

无 Qt / Electron / WebView2 / CMake / vcpkg 依赖，`cargo build --release` 即可生成单个绿色可执行文件。

## 核心功能

- **区域截图**：全虚拟桌面（多显示器）瞬时冻结捕获、智能窗口悬停吸附、8 向边框拖拽缩放、像素级放大镜取色（按 `C` 复制色值）、一键复制 / 保存 PNG·JPEG。
- **截图标注**：在选区工具栏绘制矩形 / 椭圆标注，支持 5 种颜色、3 档线宽和逐笔撤销；标注实时预览并写入复制 / 保存的图片，OCR、翻译和长截图仍读取未标注的原始像素。
- **滚动长截图**：自动滚动 / 手动滚动双模式、粘性顶栏与底栏识别排除、右侧滚动条干扰排除、实时缩略图预览侧栏、支持暂停/继续/完成并复制/保存/识别/翻译；覆盖窗口启用 `WDA_EXCLUDEFROMCAPTURE`，不会被截进成片。
- **提取文字 (OCR)**：调用 Windows 原生 `Windows.Media.Ocr` 离线引擎（零额外模型体积，自动优先中文，支持切换系统已安装语言包），左侧图片叠加可点击单行复制的高亮框，右侧原生可编辑文本框；超长截图自动分块识别并去重。
- **在线翻译**：独立对照翻译窗口（480ms 自动防抖翻译、语言互换、失败重试、复制并关闭），内置：
  - `Index Translate`（默认，免费免密，国内直连）
  - `Google 翻译`（免费）
  - `MyMemory`（免费）
  - 自定义 OpenAI 兼容 API（支持 DeepSeek / 通义千问 / Ollama / OpenAI 等）

## 默认快捷键

| 功能 | 默认快捷键 |
| --- | --- |
| 区域截图 | `Ctrl+Alt+A` |
| 长截图 | `Ctrl+Alt+S` |
| 提取文字 (OCR) | `Ctrl+Alt+O` |
| 截图翻译 | `Ctrl+Alt+T` |
| 独立翻译窗口 | `Ctrl+Alt+W` |

所有快捷键、浅色/深色主题、主色调（极光紫 / 晴空蓝）、托盘图标显示/隐藏、OCR 语言、翻译引擎及保存目录均可在「设置」页自定义，配置保存于 `%APPDATA%\LiteShot\config.json`。隐藏托盘图标后快捷键依然有效，重新运行 `LiteShot.exe` 即可唤出主窗口。

## 截图模式快捷操作

- 单击窗口：直接选中悬停窗口
- 双击 / `Enter`：复制截图
- `Esc` / 右键：重置选区或取消
- `C`：复制光标处 `#RRGGBB` 色值
- `Ctrl+Z`：撤销最后一次标注（也可点击工具栏撤销按钮）
- `Ctrl+S`：保存图片 · `Ctrl+O`：提取文字 · `Ctrl+T`：翻译 · `Ctrl+L`：长截图
- 方向键：选区微调 1px（`Shift` + 方向键：10px）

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

脚本会先执行 `cargo test` 和 `cargo build --release`，再生成 `dist\LiteShot-Setup-<版本>.exe`。安装包使用固定 AppId 和原安装目录，后续版本会直接覆盖升级；运行中的程序会由 Windows Restart Manager 提示关闭，用户配置仍保存在 `%APPDATA%\LiteShot\config.json`，不会被覆盖。

## 运行日志与故障排查

运行日志保存在 `%APPDATA%\LiteShot\logs\liteshot.log`，单文件超过 2 MB 时会轮转到同目录的 `liteshot.prev.log`。也可以在应用的「关于」页面点击「打开日志目录」。

日志会记录启动、主窗口显示/隐藏/最小化/最大化、OCR 与翻译任务结果、滚动截图会话，以及未捕获的 panic 位置与调用栈；敏感正文不会写入日志。

## License

MIT
