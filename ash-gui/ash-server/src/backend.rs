// backend.rs — Plan 061:ash-server 作为外部后端 cdylib + 共享后端装配。
//
// 两种宿主形态共享同一装配逻辑(真 ash-core worker + 命令进度订阅 + 端点注册):
//   1. cdylib(本文件 #[no_mangle] 导出):`auto run` merged 模式经
//      auto_lang::host_runtime::backend_abi 装载注册(BackendRegistry 回调表);
//   2. ash-server bin(HTTP):axum 路由直调 worker,不经此桥。
//
// ACE/AV polls command_progress. HTTP SSE remains an independent subscriber.

use std::sync::Arc;

use crate::worker::{self, ShellHandle};

/// ABI 版本(与 auto_lang::host_runtime::backend_abi::BACKEND_ABI_VERSION 对齐)。
/// 通过导出符号 `auto_backend_abi_version` 供宿主装载期校验。
#[no_mangle]
pub extern "Rust" fn auto_backend_abi_version() -> u32 {
    auto_host_runtime::host_runtime::backend_abi::BACKEND_ABI_VERSION
}

/// cdylib 注册入口(宿主装载后调用):起 worker + 命令进度订阅,注册全部端点。
/// registry 以 Arc 交割 —— 事件泵线程经**宿主的** inject_event 回流事件
/// (cdylib 内的 auto_host_runtime 副本不接 UI,不可用其 inject_shell_event)。
#[no_mangle]
pub extern "Rust" fn auto_backend_register(
    reg: std::sync::Arc<dyn auto_host_runtime::host_runtime::backend_abi::BackendRegistry>,
) -> Result<(), String> {
    let shell = assemble(reg);
    // boot 探活:① fail-fast(worker/ash-core 起不来立即报错而非静默);
    // ② 强制 Shell **立即**初始化 —— Shell 的会话 cwd 惰性取自首次调用
    // 时进程 cwd,而宿主随后会 chdir 到 src/front;此处先发制人,把会话
    // cwd 锁定在项目根。
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("boot-check runtime: {e}"))?;
    rt.block_on(shell.command_list())
        .map_err(|e| format!("shell worker boot failed: {e}"))?;
    Ok(())
}

/// 装配完整后端:进程内 Shell worker + 阻塞 runtime + 命令进度订阅 + 端点注册。
/// 返回 ShellHandle(调用方持有;worker 线程随进程生命周期)。
pub fn assemble(
    reg: std::sync::Arc<dyn auto_host_runtime::host_runtime::backend_abi::BackendRegistry>,
) -> ShellHandle {
    let shell = worker::spawn();

    // 桥函数用的阻塞式 runtime(host.call 在 VM/UI 线程同步进入,毫秒级
    // 往返;worker 不回调 UI 线程,无死环)。
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("ash-backend: failed to build bridge runtime");

    register_bridges(&shell, Arc::new(rt), reg);
    shell
}

fn register_bridges(
    shell: &ShellHandle,
    rt: Arc<tokio::runtime::Runtime>,
    reg: std::sync::Arc<dyn auto_host_runtime::host_runtime::backend_abi::BackendRegistry>,
) {
    macro_rules! host_call {
        ($name:expr, $f:expr) => {
            reg.host_call($name, $f)
        };
    }
    // GET /api/command_list → BootSnapshot
    let s = shell.clone();
    let rt1 = rt.clone();
    host_call!("command_list", Arc::new(move |_args: &str| {
        let snap = rt1.block_on(s.command_list()).map_err(|e| e)?;
        serde_json::to_string(&snap).map_err(|e| e.to_string())
    }));

    // GET /api/history → Vec<String>(worker 自由函数直读)
    host_call!("history", Arc::new(|_args: &str| {
        serde_json::to_string(&worker::read_history()).map_err(|e| e.to_string())
    }));

    // POST /api/complete {line, cursor} → Vec<CompletionItem>
    let s = shell.clone();
    let rt2 = rt.clone();
    host_call!("complete", Arc::new(move |args: &str| {
        let v: serde_json::Value = serde_json::from_str(args)
            .map_err(|e| format!("complete: bad args: {}", e))?;
        let line = v.get("line").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let cursor = v.get("cursor").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
        let items = rt2.block_on(s.complete(line, cursor)).map_err(|e| e)?;
        serde_json::to_string(&items).map_err(|e| e.to_string())
    }));

    // GET /api/prompt_context → PromptContext
    let s = shell.clone();
    let rt3 = rt.clone();
    host_call!("prompt_context", Arc::new(move |_args: &str| {
        let ctx = rt3.block_on(s.prompt_context()).map_err(|e| e)?;
        serde_json::to_string(&ctx).map_err(|e| e.to_string())
    }));

    let progress = crate::progress::Monitor::subscribe(shell);
    let submitting = progress.clone();
    // POST /api/run_command {block_id, cmd, cwd} → {}(非阻塞;结果走事件流)
    let s = shell.clone();
    host_call!("run_command", Arc::new(move |args: &str| {
        let v: serde_json::Value = serde_json::from_str(args)
            .map_err(|e| format!("run_command: bad args: {}", e))?;
        let block_id = v.get("block_id").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
        let cmd = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("").to_string();
        submitting.begin(block_id);
        s.run_command(block_id, cmd);
        Ok("{}".to_string())
    }));

    // POST /api/cancel → {}
    let s = shell.clone();
    host_call!("cancel", Arc::new(move |_args: &str| {
        s.cancel();
        Ok("{}".to_string())
    }));

    // POST /api/open_path {path} → {}
    // Plan 072 M1 (S-2): resolve + argv spawn via sysopen — the old
    // `cmd /C start "" <path>` concat allowed metacharacter injection.
    host_call!("open_path", Arc::new(|args: &str| {
        let v: serde_json::Value = serde_json::from_str(args)
            .map_err(|e| format!("open_path: bad args: {}", e))?;
        let path = v.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !path.is_empty() {
            crate::sysopen::open_in_os(&path)?;
        }
        Ok("{}".to_string())
    }));

    // GET /api/jobs → Vec<JobInfo>
    let s = shell.clone();
    let rt7 = rt.clone();
    host_call!("jobs", Arc::new(move |_args: &str| {
        let jobs = rt7.block_on(s.jobs()).map_err(|e| e)?;
        serde_json::to_string(&jobs).map_err(|e| e.to_string())
    }));

    // POST /api/kill_job {job_id} → {}
    let s = shell.clone();
    host_call!("kill_job", Arc::new(move |args: &str| {
        let v: serde_json::Value = serde_json::from_str(args)
            .map_err(|e| format!("kill_job: bad args: {}", e))?;
        let job_id = v.get("job_id").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        s.kill_job(job_id);
        Ok("{}".to_string())
    }));

    // {ok,cmd,notice,multi} / {ok:false,error}。call_value 会解析 JSON,
    // Plan 062 T11: GET /api/ai_pending → 待回填建议命令(取后即清)
    host_call!("ai_pending", Arc::new(move |_args: &str| {
        serde_json::to_string(&worker::read_ai_pending()).map_err(|e| e.to_string())
    }));

    // Plan 063 T1: GET /api/ai_next → suggest-next 建议列表(取后即清)。
    // read_ai_next 已产 JSON 数组串;call_value 解析 JSON 后 .at 需要拿到
    // 原始文本(str),故再编码一层(nl2cmd 同款双层)。
    host_call!("ai_next", Arc::new(move |_args: &str| {
        serde_json::to_string(&worker::read_ai_next()).map_err(|e| e.to_string())
    }));

    // Plan 063 T2: GET /api/ai_steps → 最近翻译的拆步结果(\n 连接 str,
    // 取后即清;ai_pending 同款序列化)。
    host_call!("ai_steps", Arc::new(move |_args: &str| {
        serde_json::to_string(&worker::read_ai_steps()).map_err(|e| e.to_string())
    }));

    // Plan 064 T2: GET /api/boot_script → 开机脚本命令(str,ai_pending
    // 同款序列化;worker 静态读 env,不走队列)。
    host_call!("boot_script", Arc::new(move |_args: &str| {
        serde_json::to_string(&worker::boot_script_cmd()).map_err(|e| e.to_string())
    }));

    host_call!("command_progress", Arc::new(move |_args: &str| {
        serde_json::to_string(&progress.read()).map_err(|e| e.to_string())
    }));
}
