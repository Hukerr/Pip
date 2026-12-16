<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/logo.svg" />
  <source media="(prefers-color-scheme: light)" srcset="./docs/assets/logo-light.svg" />
  <img src="./docs/assets/logo.svg" alt="Pip（点影）Logo — 燕尾一剪" width="108" height="108" />
</picture>

<h1>Pip（点影）</h1>

<p>
  <strong>极低内存（&lt; 2 MB）、原生极速的 Windows 全能截图 · 贴图 · 标注 · 长截图 · 离线 OCR · 录屏工具</strong><br />
  <sub>Ultra-Low-Memory, High-Performance Windows Native Screenshot, Pin, Annotation, Long-Shot, Offline OCR &amp; Screen Recorder Suite</sub>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-2024%20Edition-f97316?style=flat-square&labelColor=0f1624" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20Native-0078d4?style=flat-square&labelColor=0f1624" alt="Windows 10/11 Native" />
  <img src="https://img.shields.io/badge/Idle%20RAM-1.89%20MB%20(168%20KB%20WS)-0ea5e9?style=flat-square&labelColor=0f1624" alt="Idle RAM < 2 MB" />
  <img src="https://img.shields.io/badge/Cold%20Start-~14%20ms-22c55e?style=flat-square&labelColor=0f1624" alt="Cold Start ~14 ms" />
  <img src="https://img.shields.io/badge/GPU%20Overlay-0.11--0.13%20ms%2Fframe-8b5cf6?style=flat-square&labelColor=0f1624" alt="GPU Overlay 0.11-0.13 ms/frame" />
  <img src="https://img.shields.io/badge/Idle%20Heavy%20DLLs-0-6366f1?style=flat-square&labelColor=0f1624" alt="0 Heavy DLLs at Idle" />
  <img src="https://img.shields.io/badge/Tests-292%20Passed-16a34a?style=flat-square&labelColor=0f1624" alt="292 Tests Passed" />
  <a href="./LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-475569?style=flat-square&labelColor=0f1624" alt="License MIT/Apache-2.0" /></a>
</p>

<p>
  <strong>
    <a href="#features">✨ 特性亮点</a>
    &nbsp;&nbsp;·&nbsp;&nbsp;
    <a href="#preview">📸 界面预览</a>
    &nbsp;&nbsp;·&nbsp;&nbsp;
    <a href="#benchmarks">⚡ 性能实测</a>
    &nbsp;&nbsp;·&nbsp;&nbsp;
    <a href="#shortcuts">⌨️ 快捷键</a>
    &nbsp;&nbsp;·&nbsp;&nbsp;
    <a href="#quickstart">🚀 编译与使用</a>
    &nbsp;&nbsp;·&nbsp;&nbsp;
    <a href="#architecture">🏗️ 架构设计</a>
  </strong>
</p>

</div>

<br />

> **单个原生 `.exe`（`12.20 MB`），零 Qt / 零 Electron / 零 WebView2 / 零外部 FFmpeg 依赖。**  
> 基于 **Rust 2024 + Win32 / Direct3D 11 / DXGI / Direct2D 1.1 / DirectWrite / DirectComposition / Media Foundation / WASAPI / WinRT OCR** 深度构建，日常驻留系统托盘仅占 **`72 KB` 工作集 / `1.93 MB` 私有内存**，冷启动 **`< 18 ms`**，空闲重型 DLL 数为 **`0`**（含 `winhttp.dll`）；**v0.3.2** 正式启用全新 **Pip（点影）** 品牌与「燕尾一剪」多分辨率原生矢量图标，全面升级**跨机/多显卡截图帧调度与 HDR 响应、截图性能诊断、快捷键点击即录、现代预览保存窗口与多屏高 DPI 自适应**，并集成**原生 GitHub Releases 自动/手动在线更新引擎**、截图悬浮栏醒目**红色 `×` 一键关闭**、**双模式马赛克 / 高斯模糊**与**智能固定侧栏/页脚自适应长截图引擎**，**全部功能免费开源**。

<br />

<div align="center">
  <a href="#preview">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/settings-dark.png" />
      <source media="(prefers-color-scheme: light)" srcset="./docs/assets/settings-light.png" />
      <img src="./docs/assets/settings-dark.png" alt="Pip（点影）液态玻璃原生设置中心（Direct2D 1.1 + DirectWrite）" width="96%" />
    </picture>
  </a>
  <p><sub><strong>液态玻璃（Liquid Glass）原生设置中心</strong> — 上图自动随 GitHub 深/浅色模式切换。全套 13 个设置分组完全由 <strong>Direct2D 1.1 + DirectWrite + DirectComposition</strong> 原生绘制，零 WebView2 / 零传统灰色控件，关闭窗口即刻彻底释放所有 GPU/COM 资源归零。</sub></p>
</div>

---

<a id="preview"></a>
## 📸 界面预览

Pip（点影）采用原生 **Win11 DWM Acrylic 液态玻璃 + 四象限极光环境底色**，覆盖 **设置中心**、**异步离线 OCR**、**AI 截图翻译** 与 **截图悬浮工具栏**，内置 **浅色玻璃** 与 **3 套深色玻璃氛围**（`深空暮蓝 Dusk` · `烟熏钛金 Titanium` · `暖夜曜石 Warm`）、手绘矢量图标、全局跨页实时搜索与 `PrintScreen` 一键接管：

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="./docs/assets/toolbar-modular.png">
        <img src="./docs/assets/toolbar-modular.png" alt="Pip（点影）模块化可调大小液态玻璃工具栏与红色关闭按钮" width="100%" />
      </a>
      <p><strong>🧩 模块化液态玻璃工具栏 &amp; 红色 <code>×</code> 一键关闭（极简日常 · 22px）</strong><br />
      <sub>默认精简 14 项高频大图标（含紧邻复制按钮的醒目玫瑰红 <code>×</code> 取消按钮，一键极速退出）+ <code>···</code> 溢出网格收纳 17 项进阶功能；底部支持 <code>[−] 22px [+]</code> 实时 <code>16–36px</code> 无级缩放与 <code>⚙ 定制模块</code>。</sub></p>
    </td>
    <td width="50%" valign="top">
      <a href="./docs/assets/settings-toolbar.png">
        <img src="./docs/assets/settings-toolbar.png" alt="Pip（点影）液态玻璃设置中心 — 模块化工具栏实时预览与 31 模块三态定制" width="100%" />
      </a>
      <p><strong>🎛️ 工具栏模块化定制与实时 Direct2D 预览（设置 → 截图）</strong><br />
      <sub>所见即所得实时预览条（同步渲染红色 <code>×</code> 关闭按钮）+ 4 套预设（极简日常 / 极客精简 / 全能专业 / 自定义）+ <code>16–36px</code> 丝滑滑块 + 31 模块 <code>主栏 | 更多 | 隐藏</code> 三态开关与排序。</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="./docs/assets/mosaic-dual.png">
        <img src="./docs/assets/mosaic-dual.png" alt="Pip（点影）双模式马赛克与高斯模糊（拖动多方框 + 自由涂抹画笔）" width="100%" />
      </a>
      <p><strong>🎨 双模式马赛克 / 高斯模糊（涂抹画笔 + 拖动多方框）</strong><br />
      <sub>支持 <code>Tab</code> 一键切换「自由涂抹画笔（严格沿笔迹掩膜打码，周围文字 100% 锐利零外溢）」与「拖动多方框精遮」，同屏自由混排像素化 / GPU 高斯模糊 / 纯色遮挡 / 离线智能擦除，支持独立选中与 <code>Ctrl+Z</code> 撤销。</sub></p>
    </td>
    <td width="50%" valign="top">
      <a href="./docs/assets/update-dialog.png">
        <img src="./docs/assets/update-dialog.png" alt="Pip（点影）液态玻璃 GitHub Releases 自动/手动在线更新弹窗" width="100%" />
      </a>
      <p><strong>🔄 液态玻璃 GitHub Releases 自动 / 手动在线更新</strong><br />
      <sub>纯 WinHTTP 延迟加载（空闲 <code>0</code> 驻留）+ 纯 Rust SHA-256 完整性校验 + 无黑窗 <code>.exe</code> 原子热替换与自动回滚；支持「自动更新 / 弹窗提示 / 不检查」与「正式版 / 测试版」通道及跳过指定版本。</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="./docs/assets/ocr-dark.png">
        <img src="./docs/assets/ocr-dark.png" alt="Pip（点影）液态玻璃异步离线 OCR（Live Text 划选与二维码识别）" width="100%" />
      </a>
      <p><strong>🔍 液态玻璃异步离线 OCR（Live Text · 并行二维码）</strong><br />
      <sub><code>&lt; 12 ms</code> 零卡顿瞬开，后台小图 2× Catmull-Rom 自动超分识别 + <code>rqrr</code> 并行二维码检测（绿角标与顶部快捷横幅）；支持图上直接拖选文字与右侧编辑区 1:1 双向定位高亮、智能分段/去空格/标点规范化、一键转翻译与离线 TTS 朗读。</sub></p>
    </td>
    <td width="50%" valign="top">
      <a href="./docs/assets/translate-dark.png">
        <img src="./docs/assets/translate-dark.png" alt="Pip（点影）液态玻璃 AI 翻译（原位 WCAG 译图与双屏对照）" width="100%" />
      </a>
      <p><strong>🌐 液态玻璃 AI 翻译（原位 WCAG 译图 · 双屏对照）</strong><br />
      <sub><code>&lt; 12 ms</code> 瞬开，单次批量翻译 + 850 ms 免费源对冲竞速 + OpenAI/DeepSeek/Gemini/Ollama 实时流式输出；原位背景修复与 WCAG ≥ 4.5:1 高对比排版，支持按住 <code>Space</code> 瞬时对比原图、同步缩放与一键「贴到桌面」。</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="./docs/assets/settings-dark.png">
        <img src="./docs/assets/settings-dark.png" alt="Pip（点影）深空暮蓝液态玻璃 — 系统设置" width="100%" />
      </a>
      <p><strong>🌙 深空暮蓝（Dark Dusk）· 软件更新与系统集成</strong><br />
      <sub>150% HiDPI 实机渲染（<code>1530×1050</code>）。顶部集成 GitHub Releases「软件更新」控制卡片（自动/手动更新、正式/测试通道与一键检查），下方提供开机静默托盘自启、资源管理器右键贴图、UAC 穿透与悬浮球控制。</sub></p>
    </td>
    <td width="50%" valign="top">
      <a href="./docs/assets/settings-light.png">
        <img src="./docs/assets/settings-light.png" alt="Pip（点影）浅色液态玻璃 — 外观主题" width="100%" />
      </a>
      <p><strong>☀️ 浅色液态玻璃（Light Glass）· 外观定制</strong><br />
      <sub>实时同步 Win11 深/浅色极性，一键切换 <code>Dusk / Titanium / Warm</code> 环境光、主题强调色、字体、托盘图标与选区边框样式，修改即刻生效。</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <a href="./docs/assets/settings-hotkeys.png">
        <img src="./docs/assets/settings-hotkeys.png" alt="Pip（点影）快捷键与 PrintScreen 一键接管" width="100%" />
      </a>
      <p><strong>⚡ 快捷键 / 自定义动作与 Win11 <code>PrtSc</code> 一键无缝接管</strong><br />
      <sub>支持自动释放 Win11 系统截图工具对 <code>PrintScreen</code> 的占用（被系统锁定时自动启用低级键盘钩子兜底，并可一键恢复），支持按键胶囊实时录制与绑定自定义 JavaScript 自动化工作流。</sub></p>
    </td>
  </tr>
</table>

---

<a id="benchmarks"></a>
## ⚡ 极致轻量化与性能实测

> 测试环境：Windows 11 x64 / 多显卡 5 屏混合 DPI（含 `3840×2160@150%` 4K 主屏、副 GPU 屏幕及负坐标显示器，合计 `16,588,800` 像素 / `63.28 MiB` 桌面帧）  
> 实测命令：`.\target\release\swiftpin.exe --bench-idle` 与 `.\target\release\swiftpin.exe --bench-capture`

| 实测指标 | Pip（点影）实测 | 设计目标 | 工程对比说明 |
| :--- | :--- | :--- | :--- |
| **独立单文件体积 (`swiftpin.exe`)** | **`12.20 MB`** (`12,795,904` bytes) | 单文件免安装 | 零外部运行时，内置多分辨率「燕尾一剪」图标、纯 WinHTTP 更新器与 SHA-256 校验，6 大核心 Crate 全开 `opt-level = 3` |
| **冷启动初始化耗时 (`--bench-idle`)** | **`14.35 ms`** | `< 20 ms` | 静态链接 + 历史惰性加载 (`history_lazy_unloaded: true`)，零感知瞬启 |
| **常驻休眠工作集 (Idle Working Set)** | **`168 KB` (`0.16 MB`)** | `< 300 KB` | 4 状态内存回收器 + 堆压缩 `HeapCompact` + `EmptyWorkingSet` |
| **常驻私有内存 (Private Commit)** | **`1.89 MB`** (`1,940 KB`) | `< 2.5 MB` | 仅为典型 Qt 工具的 **1/30**、Electron 工具的 **1/80** |
| **空闲态加载的重型 DLL 数量** | **`0`** (`loaded_heavy_dlls: []`) | 严禁预加载 | 11 枚重型 DLL（含 `winhttp.dll`）全部 `/DELAYLOAD`，空闲态零网络线程与零映射 |
| **纯 GPU Direct2D 1.1 标注帧耗时 (`--bench-capture`)** | **`0.11 – 0.13 ms/帧`** | `< 1 ms/帧` | DirectFlip (`DXGI_ALPHA_MODE_IGNORE`) + Frame 0 先画后显 + 单次合并 `DComp::Commit()` + 零克隆零延迟笔尖，空闲 **0% GPU** |
| **5 屏流水线暖态重捕 & 停泊释放** | **二次 5 屏暖态 `43.16 – 56.03 ms`**；停泊释放 **`2.88 – 3.31 ms`** | `< 60 ms` / `< 5 ms` | 较 v0.2.0 (`104.64 ms`) 再提速 **~2×**（单光标屏 `5–8 ms`）；非阻塞 `AcquireNextFrame(0)` + 复用热 D3D11 设备并发 WGC 回退 |
| **1080p 位图准备耗时 (`fast_dibv5_copy_prep_ms`)** | **`2.12 ms`**（后台 Fast PNG 编码 `6.35 – 6.85 ms`） | `< 5 ms` | 该指标仅测量 `CF_DIBV5` 的准备时间。复制时还会同步提供兼容位图 `CF_DIB`，随后在后台补充 PNG |
| **全工作区自动化测试** | **`292 / 292` 全部通过** | 零警告全绿 | 覆盖 7 个 Crate，包括设置窗口与快捷键并用、全局鼠标手势、脚本动作、截图、Windows 剪贴板、贴图、OCR、录屏和更新测试 |

### 横向资源占用对比

| 维度 | Pip（点影 · Rust 原生） | 典型 Qt / C++ 截图工具 | 典型 Electron / WebView2 工具 |
| :--- | :---: | :---: | :---: |
| **后台托盘私有内存** | **`~1.89 MB`（WS `168 KB`）** | `45 – 90 MB` | `150 – 320 MB` |
| **冷启动响应速度** | **`~14 ms`** | `150 – 400 ms` | `600 – 1,800 ms` |
| **安装包 / 分发形态** | **单个 `12.20 MB` 绿色 `.exe`** | `60 – 150 MB`（数十个 Qt DLL） | `120 – 250 MB`（Chromium + Node） |
| **空闲态 GPU / 显存占用** | **`0 MB`（未加载 `d3d11/dxgi/d2d1`）** | 常驻渲染上下文 | 常驻 GPU 进程 + 合成器 |

### v0.3.2 品牌升级、跨机流畅架构与全窗口高 DPI 适配

- **全新品牌 Pip（点影）与「燕尾一剪」图标体系**：桌面/任务栏内嵌 6 档真透明 `.ico`（`256/64/48/32/24/16`），设置中心侧边栏升级 Direct2D 1.1 原生矢量徽标与 16×16 抗锯齿托盘图标，同时平滑保留 `swiftpin.exe`、`%LOCALAPPDATA%\SwiftPin\` 与自动更新通道无缝衔接。
- **跨机零卡顿帧调度与截图性能诊断**：按显示器调度绘制与 DXGI 帧延迟协调、合并高回报率鼠标事件、优化放大镜绘制与 HDR 色调映射、按屏选择渲染显卡与回退路径、限制 UIA 阻塞并修复对话框期间静态贴图输入丢失；设置「性能与关于」支持一键复制 **截图性能诊断**。
- **快捷键点击即录 & 全套功能窗口高 DPI / 多屏重塑**：在「快捷键 / 动作」或「内置快捷键」直接点击功能名或按键即可即时录入并独立保存（`Esc` 取消 / `Backspace` 清除）；全新三栏「现代预览」保存窗口与统一控件层级的自定义截图/表格/公式/文档/拼图/录屏回放弹窗全面适配 100%–250% 缩放与跨屏工作区。
- **原生 GitHub Releases 在线更新 · 红色 `×` 一键关闭 · 双模式马赛克 · 智能长截图（延续自 v0.3.1）**：纯 WinHTTP 延迟加载（空闲 `0` 驻留）+ 纯 Rust FIPS 180-4 SHA-256 校验 + 无黑窗 `.exe` 原子热替换与回滚；截图悬浮栏默认提供玫瑰红 `×` 一步退出；马赛克支持 `Tab` 切换「自由涂抹画笔」与「拖动多方框精遮」；长截图自动识别固定侧边栏与页脚避免重复拼接。

### 为什么能做到 `< 2 MB` 极低驻留？

1. **全链路 MSVC `/DELAYLOAD` 隔离**：`build.rs` 将 `d3d11.dll`、`dxgi.dll`、`d2d1.dll`、`dwrite.dll`、`dcomp.dll`、`mfplat.dll`、`mfreadwrite.dll`、`mf.dll`、`UIAutomationCore.dll`、`dwmapi.dll`、`winhttp.dll` 全部标记延迟加载，WinRT OCR / TTS 亦完全按需动态激活。常驻托盘时主线程纯 Win32 `GetMessageW` 阻塞零轮询，不触发任何重型 DLL 映射。
2. **4 状态内存回收器（`MemoryReaper`）**：
   - `DormantTray`（休眠托盘）：0 活跃会话、0 贴图、0 定时器、0 GPU 上下文，内存维持 `~1.94 MB`。
   - `ActiveSession`（截图/长截图/录屏/设置）：按需初始化 D3D11/DXGI/D2D1/UIA/MF。
   - `PinsActive`（桌面存在贴图）：会话一结束立刻释放截屏独占的 DXGI Duplication 与 UIA（避免影响全屏游戏 MPO）。
   - `WarmGraceTtl`（热待命宽限期，默认 `60s`）：保留轻量 D3D11/D2D1 便于连续截屏 `< 10 ms` 瞬开；到期后一键释放全部 COM/GPU 上下文并调用 `EmptyWorkingSet` 回归 `DormantTray`（也可切换为 `HotStandby` 模式）。

---

<a id="features"></a>
## ✨ 全功能清单（100% 开源免费）

Pip（点影）的全部功能均可免费使用。

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🎯 智能截图与全色彩取色</h3>
      <ul>
        <li><strong>4 种选区模式</strong>：矩形、自由套索、圆角折线、多窗口 + 布尔增减选区，支持选区圆角、阴影与边框修饰。</li>
        <li><strong>UI Automation 元素检测</strong>：智能识别窗口与控件边界，滚轮顺滑切换父/子 UI 层级，一键精准框选按钮/面板。</li>
        <li><strong>多 GPU 混合 DPI + HDR 原生支持</strong>：实测通过 5 屏多显卡 + 负坐标桌面，DXGI Desktop Duplication 主通道 + WGC + GDI 三级自动回退，内置 HDR 色调映射滤镜。</li>
        <li><strong>1–100× 像素放大镜与全空间取色</strong>：支持 12 种色彩空间（HEX / RGB / HSL / HSV / CMYK / OKLCH 等）与自定义输出模板，一键复制坐标与色值。</li>
        <li><strong>延时 / 自定义尺寸 &amp; 历史回溯</strong>：预设分辨率/倒计时截屏；100 条磁盘压缩截图历史（完整保留可二次编辑的矢量标注场景）+ 100 条选区历史。</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>✏️ 13 种矢量标注工具（支持二次编辑）</h3>
      <ul>
        <li><strong>模块化可调大小液态玻璃工具栏 &amp; 红色 <code>×</code> 关闭</strong>：默认「极简日常」14 项 <code>22px</code> 大矢量图标（含醒目玫瑰红 <code>×</code> 一键关闭按钮）+ <code>···</code> 液态玻璃收纳网格，支持截图现场 <code>[−]/[+]</code> 与设置页 <code>16–36px</code> 无级缩放、4 套预设、31 模块三态显隐（主栏/更多/隐藏）与自由排序。</li>
        <li><strong>纯 GPU Direct2D 1.1 实时渲染 + 鼠标滚轮直调</strong>：全部 13 种工具在交互期直接由 GPU Direct2D 1.1 渲染（<code>0.11–0.13 ms/帧</code>），零克隆零延迟笔尖直绘；支持 <strong>滚轮 / <code>Ctrl+滚轮</code> / <code>Shift+滚轮</code></strong> 实时调节线宽、字号、马赛克强度、倍率与透明度（含二次编辑选中项），伴随<strong>真实像素光标预览环</strong>与<strong>液态玻璃 HUD 胶囊提示</strong>，以及工具栏近距自动半透明避让。</li>
        <li><strong>图形与线条</strong>：几何（矩形圆角 / 椭圆 / 扇形 / 圆环）、折线（曲线 / 波浪线 / 6 种端点）、箭头（10 种形态 / 贝塞尔弯曲 / 行内注释）、铅笔（Catmull-Rom 3 级平滑与角度吸附）、荧光笔（GPU 正片叠底 / 半透明）。</li>
        <li><strong>序号与文本</strong>：序号标注（5 种编号形式 / 5 种外观 / 实时光标幽灵序号预览）、矢量文本（DirectWrite 选区光标 / 原生中文 IME 输入法跟随 / 描边 / 背景色 / 指向箭头）。</li>
        <li><strong>双模式马赛克 / 模糊、智能擦除 &amp; 自动隐私脱敏</strong>：支持 <code>Tab</code> 一键切换<strong>自由涂抹画笔</strong>（严格沿笔迹掩膜打码、周围文字 100% 锐利零外溢）与<strong>拖动多方框精遮</strong>，自由混排 GPU 像素化、GPU 高斯模糊、纯色遮挡与 <strong>异步局部 ROI 离线 Telea FMM 智能擦除</strong>；自动马赛克可离线检测手机号、邮箱、IP、URL、二维码与头像一键脱敏。</li>
        <li><strong>聚焦与版权</strong>：多区域并集聚光灯、纯 GPU 局部放大镜标注、支持时间变量模板的动态水印、橡皮擦、完整撤销/重做与非破坏性二次编辑。</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>📌 7 种桌面贴图与多维管理</h3>
      <ul>
        <li><strong>图片贴图 + 贴图内 OCR 划选标记</strong>：<code>SetWindowPos</code> 零重绘 240 Hz 极速拖动、缓存 DIB + SIMD 缩放、透明度、旋转翻转、灰度反色、亮度、永久裁剪、<code>Space</code> 二次标注；贴图内可直接划选 OCR 文字并弹出液态玻璃 <strong>复制 · 翻译 · 5 色高亮 / 波浪线 / 下划线 / 删除线</strong> 快捷标记条。</li>
        <li><strong>文本 / 颜色 / 文件启动器</strong>：富文本 &amp; HTML 卡片、色块卡片（点击取色）、多文件悬浮启动器贴图。</li>
        <li><strong>动图 &amp; 实时窗口画中画 &amp; 公式</strong>：GIF / APNG / WebP 动图贴图（<code>0.1–8×</code> 倍速与逐帧步进）；<strong>DWM 实时窗口画中画</strong>（原窗口被遮挡仍实时刷新 + 一键定格转图）；矢量 LaTeX 公式贴图。</li>
        <li><strong>工作流增强</strong>：鼠标穿透与悬浮控制条、缩略图 ROI 局部监视模式、贴图分组、最近关闭历史恢复、<code>Ctrl</code> 多选自动对齐、快速摇晃贴图隐藏其他贴图。</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>📜 长截图、多图拼接与现代保存</h3>
      <ul>
        <li><strong>智能固定侧栏 / 页脚自适应长截图</strong>：支持纵/横双向手动滚动、自动滚动（<code>A</code>）与扫描仪拖动补全，自动识别固定侧边栏、双侧栏、粘性顶栏与底栏（无重复拼接、页脚自动重定位），内置 <strong>反向回滚自动裁剪</strong>与 <code>J</code>/<code>K</code> / 中间区块删除。</li>
        <li><strong>超长图无损保存</strong>：突破常规高度限制（<code>&gt; 29,000 px</code> 自动切换超长模式，PNG 最高支持 200 万像素）。</li>
        <li><strong>独立多图拼接画布</strong>：支持纵向拼接、横向拼接与自由排版画布，自定义间距、圆角与背景。</li>
        <li><strong>8 格式现代保存 + 实时体积预览</strong>：支持 PNG / JPG / BMP / WebP / AVIF / TIFF / SVG / <strong>原生多页 PDF</strong>；调节压缩质量或分辨率时实时预览编码文件体积，内置 EXIF 与完整文件名/路径变量模板引擎。</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🔍 离线 OCR、20+ 条码与 AI 套件</h3>
      <ul>
        <li><strong>异步液态玻璃离线 WinRT OCR</strong>：<code>&lt; 12 ms</code> 瞬开窗口，零 UI 阻塞；内置小图 2× Catmull-Rom 自动超分 + 边缘自适应补边、Live Text 图上划选与右侧编辑区 1:1 双向定位高亮、智能分段、合并换行、中英标点规范化与竖排文本顺序。</li>
        <li><strong>QR + 20+ 种工业条码（100% 离线）</strong>：选区松手后台异步 <code>rqrr</code> 毫秒级二维码识别（零卡顿），并内置纯 Rust <code>rxing</code> 支持 Code128 / 39 / 93、EAN-8/13、UPC-A/E、ITF、Codabar、DataMatrix、PDF417、Aztec 等（自动支持 90° 旋转）。</li>
        <li><strong>AI 翻译与表格 / 公式 / 文档识别</strong>：
          <ul>
            <li><strong>液态玻璃 AI 翻译</strong>：18 种语言、图译图原位 WCAG ≥ 4.5:1 覆盖 / 图译文对照 / 双屏同步缩放、<code>Space</code> 按住瞬时对比原图、单次批量翻译 + 850 ms 免费源对冲竞速，支持 OpenAI / DeepSeek / Gemini / 本地 Ollama SSE 流式输出及有道 / 百度，一键「贴到桌面」。</li>
            <li><strong>表格识别 (<code>Shift+Q</code>)</strong>：可编辑网格（合并/拆分/排序），导出原生 <code>.xlsx</code> / <code>.csv</code>。</li>
            <li><strong>公式识别 (<code>Shift+F</code>)</strong>：多公式提取，7 种定界符 × 7 种复制格式（LaTeX / 纯文本 / 图像 / MathML / AsciiMath / Typst / Word OMML）与 DOCX / SVG / PNG 导出。</li>
            <li><strong>文档识别 (<code>Shift+E</code>)</strong>：双栏版面还原，导出 <code>.docx</code> / <code>.pdf</code> / <code>.tex</code> / <code>.md</code>。</li>
            <li><strong>离线 TTS 朗读</strong>：WinRT <code>SpeechSynthesizer</code> 离线语音播报与 WAV 音频导出。</li>
          </ul>
        </li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🎥 硬件加速录屏、脚本与自由云同步</h3>
      <ul>
        <li><strong>Media Foundation 硬件录屏</strong>：自动探测并启用 NVENC / Intel QSV / DX12 H.264 + AAC 硬件编码直出 MP4，或导出纯 Rust 编码的 GIF / 动态 WebP / APNG。</li>
        <li><strong>专业录制增强</strong>：WASAPI 系统音频 + 麦克风双轨混音、回放时间轴剪辑（Trim）与倍速/空间裁剪、实时键鼠按键与点击动画 HUD、双摄像头画中画（矩形/圆形/镜像/旋转/边框）、边录边标注与异常崩溃自动恢复。</li>
        <li><strong>全局鼠标手势 &amp; 桌面悬浮球</strong>：10 项全局鼠标动作（仅在启用时才按需挂钩，关闭零开销）与支持拖放贴图的轻量桌面悬浮球。</li>
        <li><strong>轻量 JS 脚本、自由云同步与自动在线更新</strong>：内置纯 Rust JS 引擎（兼容 35+ <code>pixpin.*</code> / <code>swiftpin.*</code> API），支持 <code>-r</code> / <code>-f</code> CLI 与 <code>swiftpin://</code> 协议唤醒；支持 <strong>SyncFolder / WebDAV / S3 / Custom HTTP</strong> 双向增量同步；内置 <strong>GitHub Releases 自动/手动在线更新</strong>（纯 WinHTTP + SHA-256 校验 + 无黑窗原子替换）。</li>
      </ul>
    </td>
  </tr>
</table>

<details>
<summary><strong>📋 查看各项功能的实现方式及联网需求</strong></summary>

<br />

| # | 高级能力 | Pip（点影）原生实现方式 | 运行方式 |
| :-: | :--- | :--- | :--- |
| 1 | **AI 截图 / 贴图翻译** | 17+ 目标语言、备用语言、图文对照与原位图到图渲染，支持 OpenAI 兼容 / 本地 Ollama / 有道 / 百度 | 本地模型或 BYO API |
| 2 | **文档版面识别 (`Shift+E`)** | OCR 结构化版面还原，双栏编辑并导出 `.docx` / `.pdf` / `.tex` / `.md` | **100% 本地离线** |
| 3 | **表格识别 (`Shift+Q`)** | 可编辑网格（合并/拆分/增删行列/排序/撤销），导出原生 `.xlsx` / `.csv` | **100% 本地离线** |
| 4 | **多公式识别 (`Shift+F`)** | 7 定界符 × 7 复制格式（LaTeX / 纯文本 / 图像 / MathML / AsciiMath / Typst / Word OMML）与 DOCX/SVG/PNG | 本地离线 / 可选自定义端点 |
| 5 | **20+ 工业条码识别** | 纯 Rust `rxing` 支持 Code128/39/93、EAN/UPC、ITF、Codabar、DataMatrix、PDF417、Aztec（含 90° 旋转） | **100% 本地离线** |
| 6 | **文字转语音（TTS）朗读与导出** | Windows 原生 WinRT `SpeechSynthesizer` 离线朗读与 `.wav` 音频保存 | **100% 本地离线** |
| 7 | **智能擦除（Smart Erase）** | 马赛克工具内置纯 Rust Telea FMM + 谐波松弛 + 纹理残差背景补全 | **100% 本地离线** |
| 8 | **长截图反向回滚自动裁剪** | 滚动过头往回拉时自动识别重叠并裁去多余尾部 | **100% 本地离线** |
| 9 | **录屏时间轴剪辑（Trim）** | 回放窗口非破坏性起止毫秒剪辑、倍速与空间裁剪导出 | **100% 本地离线** |
| 10 | **录屏键鼠动画 HUD** | 录制时瞬态钩子采集按键与左/右/中键/滚轮，回放自由调节样式 | **100% 本地离线** |
| 11 | **双摄像头画中画叠加** | 最多 2 路 Media Foundation 摄像头，支持矩形/圆形（圈内构图）、旋转、镜像、边框 | **100% 本地离线** |
| 12 | **直接保存为多页 PDF** | 原生 PDF 1.4 编码器，支持页边距与超长图自动多页分页 | **100% 本地离线** |
| 13 | **保存窗口体积与画质实时预览** | 拖动压缩质量或缩放比例时实时编码测算最终字节大小 | **100% 本地离线** |
| 14 | **图片贴图划选 OCR 快捷标记** | 划选贴图文字后即时弹出 5 色高亮 / 波浪线 / 下划线 / 删除线标记条 | **100% 本地离线** |
| 15 | **全局鼠标手势（10 项动作）** | 仅启用至少一项手势时才挂载轻量 `WH_MOUSE_LL` 钩子，关闭零驻留 | **100% 本地离线** |
| 16 | **多设备双向配置云同步** | 按配置键时间戳智能合并，支持 SyncFolder / WebDAV / S3 (SigV4) / Custom HTTP | 用户自有存储，零厂商锁定 |

</details>

---

<a id="shortcuts"></a>
## ⌨️ 默认快捷键速查

### 全局快捷键（可在「设置 → 快捷键 / 动作」自由录制与绑定脚本）

| 快捷键 | 功能说明 | 快捷键 | 功能说明 |
| :--- | :--- | :--- | :--- |
| <kbd>PrtSc</kbd> | 快速智能截图（自动接管 Win11 系统键） | <kbd>Ctrl</kbd> + <kbd>1</kbd> | 启动智能截图 |
| <kbd>Alt</kbd> + <kbd>1</kbd> | 自定义尺寸 / 延时截图 | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>1</kbd> | 截图并立即复制到剪贴板 |
| <kbd>Ctrl</kbd> + <kbd>2</kbd> | 剪贴板智能贴图（图/动图/文本/颜色/公式/文件） | <kbd>Ctrl</kbd> + <kbd>3</kbd> | 恢复当前分组最近关闭的贴图 |
| <kbd>Ctrl</kbd> + <kbd>`</kbd> | 切换贴图分组 | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>2</kbd> | 隐藏 / 显示所有贴图 |
| <kbd>Alt</kbd> + <kbd>2</kbd> | 关闭所有贴图 | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>R</kbd> | 开始 / 停止屏幕录制 |

### 截图选区与标注工具栏快捷键

| 快捷键 | 功能说明 | 快捷键 | 功能说明 |
| :--- | :--- | :--- | :--- |
| <kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Tab</kbd> | 切换窗口元素检测 / 切换 4 种截图模式 | <kbd>Alt</kbd> / <kbd>C</kbd> / <kbd>Shift</kbd> | 放大镜十字辅助线 / 取色 / 切换色值格式 |
| <kbd>Shift</kbd> + <kbd>1</kbd>..<kbd>0</kbd> / <kbd>-</kbd> / <kbd>=</kbd> / <kbd>[</kbd> | 快速切换全部 13 种矢量标注工具 | <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Y</kbd> / <kbd>Shift</kbd>+<kbd>Z</kbd> | 撤销 / 重做 / 清空标注 |
| <kbd>滚轮</kbd> / <kbd>Ctrl</kbd>+<kbd>滚轮</kbd> | 13 工具实时调节线宽/字号/强度/透明度（含选中项） | <kbd>Space</kbd>+拖动 / <kbd>Alt</kbd>+拖动 | 拖动中实时平移选区 / 中心对称缩放选区 |
| <kbd>L</kbd> / <kbd>G</kbd> | 长截图（`A` 自动滚动、`J`/`K` 裁剪）/ 屏幕录制 | <kbd>Shift</kbd>+<kbd>C</kbd> / <kbd>Q</kbd> / <kbd>Ctrl</kbd>+<kbd>Q</kbd> | 离线 OCR / 二维码条码 / AI 截图翻译 |
| <kbd>Shift</kbd>+<kbd>Q</kbd> / <kbd>F</kbd> / <kbd>E</kbd> | 表格识别 / 公式识别 / 文档识别 | <kbd>Alt</kbd>+<kbd>W</kbd> / <kbd>Alt</kbd>+<kbd>D</kbd> | 实时窗口画中画贴图 / 多图拼接窗口 |
| <kbd>Ctrl</kbd>+<kbd>T</kbd> / <kbd>Enter</kbd> | 贴图到桌面 / 复制并完成 | <kbd>Ctrl</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | 现代保存窗口 / 快速保存 |
| <kbd>F5</kbd> / <kbd>`</kbd> / <kbd>Space</kbd> | 刷新画面 / 显隐鼠标指针 / 显隐工具栏 | <kbd>,</kbd> / <kbd>.</kbd> / <kbd>R</kbd> | 截图历史前后回溯 / 选区历史恢复 |

### 设置或识别窗口打开时截图

设置、文字识别、翻译、表格、公式和文档识别窗口打开时，可以继续使用已绑定的截图快捷键、全局鼠标手势、托盘菜单和悬浮球。录制新快捷键时，按 `Esc` 即可结束录入。已打开的截图选区可以按 `Enter` 或双击确认，执行启动时指定的贴图、文字识别、长截图或录屏等动作。`Ctrl+C` 直接复制图像。

### 贴图交互 & 全局鼠标手势

- **贴图窗口操作**：滚轮缩放 · <kbd>Alt</kbd>+滚轮 精细缩放 · <kbd>Ctrl</kbd>+滚轮 调透明度 · 中键重置 · <kbd>1</kbd>–<kbd>8</kbd>/<kbd>0</kbd> 旋转/翻转/灰度/反色/亮度 · <kbd>Space</kbd> 二次标注 · <kbd>R</kbd> 缩略图 ROI 模式 · <kbd>L</kbd> 锁定 · <kbd>T</kbd> 置顶 · <kbd>E</kbd> 切换划选 OCR 文字 · <kbd>Ctrl</kbd>+<kbd>D</kbd> 永久销毁 · <kbd>Ctrl</kbd>+单击 多选自动对齐 · 快速摇晃隐藏其他贴图。
- **全局鼠标手势**（默认启用 3 组，支持独立忽略应用列表与 10 项动作自定义）：
  - <kbd>Win</kbd> + **左键拖动**：框选并直接**贴图**
  - <kbd>Win</kbd> + **中键拖动**：框选并直接**复制**
  - <kbd>Win</kbd> + **右键拖动**：框选并**离线 OCR 识别复制文字**

按住修饰键后再拖动鼠标，松开鼠标执行。中键是按住滚轮。进入「设置 → 全局鼠标」查看监听状态，点击输入框选择组合，点「应用」后即可试用。托盘菜单里的全局快捷键开关同时控制鼠标手势。

### 脚本怎么用

脚本可以把常用操作绑定到一个快捷键。例如在「设置 → 脚本」里把「复制当前窗口」添加为动作，点击新动作、按下想使用的快捷键，再点「应用」。切换到目标窗口按下该组合键，随后用 `Ctrl+V` 粘贴窗口截图。也可以从托盘右键菜单执行动作。

---

<a id="quickstart"></a>
## 🚀 安装、构建与进阶配置

### 1. 从源码编译与运行

前置环境：**Windows 10 / 11 (x64)**、**Rust `1.85+`**（已验证 `rustc 1.93.1`）、**Visual Studio Build Tools 2022 (MSVC)** + **Windows 10/11 SDK**。

```powershell
# 克隆仓库
git clone https://github.com/Hukerr/Pip.git
cd Pip

# 1. 运行全部 7 个 Crate 的单元测试与集成测试（强制 0 警告）
$env:RUSTFLAGS = "-D warnings"
cargo test --workspace --locked

# 2. 构建发布版独立单文件（fat LTO + opt-level="z" + strip + /DELAYLOAD + 资源内嵌）
cargo build --release --locked -p app-shell

# 3. 直接启动（无黑窗，静默驻留系统托盘）
.\target\release\swiftpin.exe
```

> **便携模式 vs 标准模式**：在 `swiftpin.exe` 同目录放置空文件 `portable.flag` 或 `config.toml` 即自动切换为**绿色便携模式**，所有配置与历史写入程序目录；否则默认保存在 `%LOCALAPPDATA%\SwiftPin\`。  
> **关于文件名与旧版兼容**：仓库与品牌已全面升级为 **Pip（点影 · `Hukerr/Pip`）** 并启用全新「燕尾一剪」图标；为避免与 Python `pip.exe` 命令行冲突并确保旧版本配置无缝衔接，可执行文件名（`swiftpin.exe`）与默认数据目录（`%LOCALAPPDATA%\SwiftPin\`）保持平滑兼容，旧仓库链接亦由 GitHub 自动跳转。

### 2. 命令行（CLI）与 `swiftpin://` 协议唤醒

已存在运行实例时，CLI 与协议指令会自动经命名管道（`\\.\pipe\SwiftPin_IPC_v1`）秒级转发至常驻实例：

```powershell
swiftpin.exe --version                                           # 打印版本号
swiftpin.exe --help                                              # 打印命令行帮助
swiftpin.exe --bench-idle                                        # 运行 500ms 托盘休眠实测，输出启动耗时/内存/DLL JSON 报告
swiftpin.exe --bench-capture                                     # 运行多屏捕获、GPU 标注帧率、park_warm 与极速复制压测报告
swiftpin.exe --preview-toolbar out.png more                      # 离线无头渲染模块化可调大小工具栏（含红色 ×）与 ··· 溢出菜单预览图
swiftpin.exe --preview-mosaic out.png rect                       # 离线无头渲染双模式马赛克 / 高斯模糊实景预览图 (brush|rect|solid)
swiftpin.exe --preview-update out.png dark                       # 离线无头渲染液态玻璃 GitHub Releases 软件更新弹窗预览图 (dark|light)
swiftpin.exe --preview-settings out.png dark 0                   # 离线无头渲染液态玻璃设置预览图 (dark|light, tab 0..12)
swiftpin.exe --preview-ocr out.png dark                          # 离线无头渲染液态玻璃异步 OCR 预览图 (dark|light)
swiftpin.exe --preview-translate out.png dark                    # 离线无头渲染液态玻璃 AI 翻译预览图 (dark|light)
swiftpin.exe -r "pixpin.screenShotAndCopy()"                     # 在常驻实例中执行内联 JS 脚本（兼容 pixpin.* / swiftpin.*）
swiftpin.exe -f "C:\scripts\workflow.js"                         # 执行 UTF-8（支持 BOM）JS 脚本文件
swiftpin.exe --pin-file "C:\images\demo.png"                     # 直接将指定图片/动图/文件贴图到桌面
swiftpin.exe --record-mp4                                        # 直接唤起硬件加速快速录屏 (MP4)
swiftpin.exe --url "swiftpin://capture"                          # 协议唤醒（capture/copy/pin/ocr/translate/longshot/record/custom/stitch/settings/script/quit）
```

### 3. 自带 AI 翻译 API（OpenAI 兼容 / 本地 Ollama / 有道 / 百度）

在 **设置 → 系统 → 翻译** 中直接配置，或编辑 `%LOCALAPPDATA%\SwiftPin\config.toml`：

```toml
# 方式 A：任意 OpenAI 兼容接口（或本地零成本 Ollama：http://127.0.0.1:11434/v1/chat/completions）
[system.translation.provider.OpenAiCompatible]
endpoint = "https://api.openai.com/v1/chat/completions"
api_key = "sk-..."
model = "gpt-4o-mini"

# 方式 B：有道翻译开放平台
# [system.translation.provider.Youdao]
# app_id = "your_app_id"
# app_secret = "your_app_secret"

# 方式 C：百度翻译开放平台
# [system.translation.provider.Baidu]
# app_id = "your_app_id"
# app_secret = "your_app_secret"
```

### 4. 自由多设备双向云同步（零云端账号绑定）

在 **设置 → 导出/导入与同步** 或 `config.toml` 的 `[sync]` 中选择任意自有后端（自动过滤本机路径、代理、自启项与 API 密钥等隐私敏感字段）：

```toml
[sync]
auto_sync = true
sync_interval_mins = 15

# 方式 1（零配置推荐）：指向 OneDrive / Dropbox / iCloud / Syncthing / NAS 同步文件夹
[sync.backend.SyncFolder]
folder_path = "C:\\Users\\YourName\\OneDrive\\SwiftPinSync"

# 方式 2：坚果云 / Nextcloud / OwnCloud 标准 WebDAV
# [sync.backend.WebDav]
# url = "https://dav.example.com/swiftpin/config_sync.json"
# username = "user"
# password = "app-password"

# 方式 3：S3 兼容对象存储（AWS S3 / Cloudflare R2 / MinIO，内置 AWS SigV4 签名）
# [sync.backend.S3]
# endpoint = "https://s3.us-east-1.amazonaws.com"
# bucket = "my-bucket"
# region = "us-east-1"
# access_key = "AKIA..."
# secret_key = "..."
# object_key = "swiftpin/sync.json"

# 方式 4：自建轻量 HTTP 服务（GET / PUT + Bearer Token）
# [sync.backend.CustomHttp]
# endpoint = "https://sync.mydomain.com/swiftpin"
# bearer_token = "secret-token"
```

---

<a id="architecture"></a>
## 🏗️ 7-Crate 原生架构与零驻留状态机

Pip（点影）采用清晰解耦的 **7-Crate Cargo Workspace** 架构：主壳层 `app-shell` 保持极简事件编排，5 大引擎按需惰性拉起，所有共享数据模型沉淀在零 GUI 依赖的 `core-types` 中。全部 6 个热路径引擎与计算 Crate（`capture-engine` / `render-canvas` / `pin-manager` / `core-types` / `ocr-barcode` / `screen-recorder`）使用 `opt-level = 3` 释放 SIMD 极限吞吐，`app-shell` 以 `opt-level = "z" + fat LTO + strip` 压缩二进制体积。

```mermaid
flowchart TB
    Shell["app-shell (swiftpin.exe) — 托盘 / 热键与PrtSc / 鼠标手势 / 悬浮球 / 液态玻璃设置 / JS脚本 / 云同步 / MemoryReaper"]

    subgraph Engines["5 大按需惰性子系统 (/DELAYLOAD + 零空闲常驻)"]
        direction LR
        Cap["capture-engine — 多GPU DXGI / WGC / GDI / UIA / 滚动长截图"]
        Ren["render-canvas — D3D11/D2D1.1/DComp / 13标注 / Telea擦除 / 拼图 / 8格式导出"]
        Pin["pin-manager — 7种贴图 / 划选OCR标记 / DWM实时PiP / 分组ROI穿透"]
        Ocr["ocr-barcode — WinRT OCR / 20+条码 / 自动马赛克 / 表格公式文档 / TTS"]
        Rec["screen-recorder — MF硬件H.264+AAC / WASAPI混音 / GIF·WebP·APNG / 双摄PiP"]
    end

    Core["core-types — 零 GUI 依赖契约层 / 多屏负坐标几何 / 12色空间 / 变量模板 / 全量序列化配置"]

    Shell --> Cap
    Shell --> Ren
    Shell --> Pin
    Shell --> Ocr
    Shell --> Rec
    Cap --> Core
    Ren --> Core
    Pin --> Core
    Ocr --> Core
    Rec --> Core
```

### 4 状态零负担内存生命周期（`MemoryReaper`）

```mermaid
stateDiagram-v2
    [*] --> DormantTray : 冷启动 ~12 ms / 0 Heavy DLLs / WS 172 KB
    DormantTray --> ActiveSession : 触发截图 / 长截图 / 录屏 / 设置
    ActiveSession --> PinsActive : 会话结束且存在贴图 (立即释放 DXGI 与 UIA)
    ActiveSession --> WarmGraceTtl : 会话结束且无贴图 (释放捕获上下文, 保留 D2D 热待命)
    PinsActive --> ActiveSession : 再次触发新会话
    PinsActive --> WarmGraceTtl : 关闭最后一张贴图
    WarmGraceTtl --> ActiveSession : TTL 内再次截屏 (< 10 ms 瞬开)
    WarmGraceTtl --> DormantTray : TTL 到期 (释放全部 GPU/COM + EmptyWorkingSet)
```

### 仓库目录结构

```text
Pip/
├── Cargo.toml                  # 7-Crate Rust 2024 Workspace、共享依赖锁与 LTO/SIMD 分级优化
├── Cargo.lock                  # 锁定依赖版本，支持开箱即用 --locked 可复现构建
├── LICENSE-MIT / LICENSE-APACHE
├── docs/assets/                # Pip（点影）「燕尾一剪」SVG 品牌资产与 150% HiDPI 实机液态玻璃界面截图
└── crates/
    ├── core-types/             # 共享数据契约（负坐标几何、帧缓存、12 色空间、变量模板、标注/贴图/OCR/录屏/13 页配置）
    ├── capture-engine/         # 多 GPU DXGI Desktop Duplication、WGC、GDI 回退、UIA 异步检测、纵/横滚动长截图与回滚裁剪
    ├── render-canvas/          # 惰性 D3D11/D2D1.1/DWrite/DComp 渲染器、放大镜选区、13 标注合成、Telea 智能擦除、拼图画布、8 格式导出
    ├── pin-manager/            # 7 种桌面贴图、分组与历史、鼠标穿透控制条、缩略图 ROI、DWM 实时画中画、划选 OCR 与 5 色标记
    ├── ocr-barcode/            # 离线 WinRT OCR、纯 Rust QR + 20+ 条码、离线隐私检测、表格 XLSX/文档 DOCX/公式 7 格式、翻译与离线 TTS
    ├── screen-recorder/        # Media Foundation 硬件 H.264/AAC MP4、WASAPI 双轨混音、GIF/WebP/APNG、键鼠 HUD、双摄 PiP、剪辑恢复
    └── app-shell/              # 单文件 swiftpin.exe（/DELAYLOAD、托盘、热键/PrtSc、鼠标手势、悬浮球、JS 引擎、云同步、液态玻璃设置、回收器）
```

---

## 📄 开源协议与致谢

- **开源协议**：本项目采用 **[MIT](./LICENSE-MIT)** 或 **[Apache-2.0](./LICENSE-APACHE)** 双重开源协议，您可任选其一使用。
- **技术与设计致谢**：
  - 感谢 Rust Windows 原生生态（`windows-rs`、`rqrr`、`rxing`、`fast_image_resize`、`quantette`、`image-webp`、`gif`、`png`）提供零外部运行时的强大底层支撑。
  - 液态玻璃视觉体系灵感汲取自 [WinDeck](https://github.com/Hukerr/windeck) 的原生 Win11 美学实践，功能交互工作流致敬优秀桌面效率工具 [PixPin](https://pixpinapp.com/)。

<div align="center">
  <br />
  <sub>如果 <strong>Pip（点影）</strong> 让你的 Windows 桌面更轻盈高效，欢迎点一颗 ⭐ <strong>Star</strong> 支持！</sub>
</div>
