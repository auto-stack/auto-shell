# SHELL-102 · ARM64 上的 Linux ash

本地 main 2a6f707 消除 Landlock 路径的 C 字符指针类型错误，补齐锁中的 rustix 边。未改变权限、安装系统文件或推送。2026-12-20 在 Spark 上构建 67.667s，策略探针 1/1、43.098s，真实 PTY 冻结复验 7/7、10.298s。未覆盖 Windows 专用事件，策略探针未断言内核拒写。仅供本机 C05 验证。详见[计划](../plans/archive/102-arm64-landlock-c-char.md)与[独立复审](../reviews/plan-102.md)。
