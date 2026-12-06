# `@meridian/desktop` — Tauri v2 桌面原生壳

负责系统级窗口、托盘、全局快捷键、OS Keychain 凭据桥、系统回收站与文件对话框，并通过 Tauri Commands / Events 暴露 Rust OS 底座能力给 `apps/web`。

> 待本机安装 Rustup 与 MSVC Build Tools 后，在 Phase 1 M1 执行 `tauri init` 并挂载 `crates/*` workspace 依赖。
