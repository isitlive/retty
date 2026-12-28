# Retty 品牌图标

在终端提示符后放一格光标。提示符使用暖白 `#f4f4f7`，光标使用紫色 `#ac9fff`。应用图标以深灰 `#191a20` 为底，带一圈 `#393a41` 描边。

在应用内，图标与 Retty 字标只出现在「设置 → 关于」。工作区左上角留给导航。系统托盘使用同一轮廓的单色透明版本，方便菜单栏按主题着色。

## 资产清单

| 文件 | 尺寸 / 格式 | 用途 |
| --- | --- | --- |
| `assets/icon.png` | `512 × 512` RGBA PNG | Linux `hicolor/512x512`、运行时窗口图标、README 展示 |
| `assets/icon-macos.png` | `1024 × 1024` RGBA PNG（居中 `824 × 824`） | macOS `.icns` 多尺寸生成（`scripts/bundle.sh`）与开发期 Dock 图标 |
| `assets/retty.ico` | 多尺寸 RGBA ICO（`16/24/32/48/64/128/256`） | Windows 任务栏、`Retty.rc` 与 MSI 安装包 |
| `assets/icon.svg` | 矢量 SVG（`24 × 24` viewBox） | Linux `hicolor/scalable/apps/retty.svg` 矢量图标 |
| `assets/tray.svg` | 单色矢量 SVG | 托盘图标矢量母版 |
| `assets/tray-18.png` / `assets/tray-36.png` | `18 × 18` / `36 × 36` RGBA PNG | 托盘 1× / 2× 位图（`src/tray.rs` 内嵌） |
