---
plan_id: PLAN-102
status: archived
feature_name: ARM64 上的 ash Linux C 字符指针
author: [Codex]
created_at: 2026-12-20
updated_at: 2026-12-20
plan_revision: 1
current_step: 4
total_steps: 4
supersedes_spec_components: []
new_spec_components: []
touched_goals: []
---

# PLAN-102 · ARM64 上的 ash Linux C 字符指针

## 0. 变更摘要

由 [TERM-029](../../../../auto-term/docs/plans/029-m35-spark-linux-terminal.md) §5、C05 的实测失败触发。用户于 2026-12-20 明确授权本仓实施与定向验证，限本地，无推送、发布、系统设置或 OS 组合改动。

## 1. 目标

ash 可为 TERM-029 提供 ARM64 原生交互入口，保留沙箱策略。

## 2. 架构方案

在 Linux 的 apply_unix_pre_exec_sandbox 中统一 C 字符指针，预处理与权限规则不变。

## 3. 技术栈

Rust，aarch64-unknown-linux-gnu，Linux Landlock 与 PTY。

## 4. 需求分析与背景调查

独立 main 361eaca，NEXT.md 取 102。见 100-os-sandbox-r5-and-agent-atomic-toolbox.md、101-linux-cross-compile-and-aunix-vm-verification.md。源码 ash/auto-shell/src/agent/sandbox.rs:387 的 CString 指针为 u8，open 与闭包硬编码 i8，TERM-029 编译失败 E0308。锁与语言仓仅差 rustix 边。

## 5. 详细设计

两处改用 std::ffi::c_char，保留 root、rw_paths、syscall 与资源限制。核 ash/Cargo.lock 最小同步，验证真实产物。

### 规范增量

只修目标 ABI 类型，无产品契约增量。

## 6. 测试设计

V-01 ash 下 cargo build --locked --bin ash，核 ELF。V-02 cargo test --locked -p auto-shell --test phase4b_sandbox_and_atomic_tools os_sandbox_probe_job_limits_and_seatbelt_profile，核策略和实际命令。V-03 TERM-029 隔离 HOME 下经 PTY 启动、输入与退出。实测见 §9。

## 7. 验收标准

AC-01 work · V-01、02 编译和沙箱探针成功，无权限变更。AC-02 work · V-03 真实 PTY 消费。AC-03 review · 独立检查 ABI、锁和断言。AC-04 merge · 本地归档与清理。

## 8. 执行步骤

- [✅] T-01 work · 独立 main 修复 sandbox.rs 和锁，V-01、02，AC-01。
- [✅] T-02 work · 接 T-01 验用户消费路径，V-03，AC-02。
- [✅] T-03 review · 冻结代码与复核原反例，AC-03。
- [✅] T-04 merge · 接复审，核归档、NEXT.md 与登记，AC-04。

## 9. 复审记录
nstage: merge · archived、cleaned · pass · plan-artifacts/plan-102/auto-shell 进程、映射与链接核查清零，删除 18722 文件、5981328076 字节，无额外工作树。仅同哈希 ash 由 TERM-029 留作复验，随其登记目录 bin 关闭。4/4，未推送。
nstage: merge · prepared、landed、canonical_verified · 2a6f707 为独立 main 交付，126fb3c 复审后 ash 无变更，无规范增量。已核锁、实际 ELF、NEXT 与[报告](../../reports/plan-102.md)，归档 544fee5 后已清理并登记。

stage: review · final pass · r1 · 2a6f707，AC-01～03，见[独立复审](../../reviews/plan-102.md)。AC-04 转本地归档。

stage: work · r1 · outcome: pass · AC-01、02。独立 main 361eaca → 2a6f707e7905ef1b2d1d99a493a43f8991eaa6bf，用户授权基线 049d506 §1～8。语言 ac292dd、auto-ai f1cac46，ash/Cargo.lock SHA256 d2a0fb9f75277ede6cc0f10cefca1d64ff9971378fe95e1cd1b10e0fb09e1431。隔离目录 plan-artifacts/plan-102/auto-shell，未改系统或远端。

- V-01 初版锁缺 rustix，补边后原源码 60.598s E0308。修正指针后 ash 下 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --offline -j5 --bin ash 退出 0，67.667s。ELF AArch64 sha256 af69ccccb8b0ba7670a1c7815435d18790ac83e5a41a5e72b1455c094e90ee63。
- V-02 同配置 cargo test --locked --offline -j5 -p auto-shell --test phase4b_sandbox_and_atomic_tools os_sandbox_probe_job_limits_and_seatbelt_profile -- --exact --nocapture 退出 0，43.098s 含运行 0.04s，1/1，4 无关过滤。依赖、lib 177 与 ash 既有告警，sandbox.rs 无警告。rustfmt --check 报未动的 132、152、262，变更区无差异。
- V-03 指定 AUTOTERM_ASH_BIN 为上述 ELF，auto-term 的 autoterm-core --test ash_integration 单线程真实 PTY 首次 6/7，19.625s，Ctrl+C 早于交互提示。消费者改 Linux 等待提示后定向 1/1 0.86s，复跑 7/7 10.304s，冻结复验 7/7 10.298s，均退出 0。现有用例涵盖提示、颜色、echo、Ctrl+C、Ctrl+D、exit、resize。只排除 Windows 专用 ctrl_c_event_effect_on_ash。无新增日常用例。无契约变动。下一步独立复审。

stage: new · PLAN-102 r1 · outcome: pass · 用户已明确授权直接修改上游代码 · next: work。

## 10. 待澄清事项

已有范围可执行。外部契约变化和越界依赖交相应责任人。材料按本仓身份登记，原始证据不入库。
