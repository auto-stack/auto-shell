//! sys command - System information
//!
//! Provides disk, cpu, and memory information using sysinfo crate.

use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Obj};
use miette::Result;
use sysinfo::{System, Disks, CpuRefreshKind};

pub struct SysCommand;

impl Command for SysCommand {
    fn name(&self) -> &str {
        "sys"
    }

    fn signature(&self) -> Signature {
        Signature::new("sys", "Get system information")
            .optional("subcommand", "Subcommand: disks, cpu, mem, os (alias: platform)")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        _input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let (value, atom_type) = self.build_sys_info(args)?;
        Ok(AtomPipeline::from_atom(Atom::new(value, atom_type)))
    }
}

impl SysCommand {
    fn build_sys_info(&self, args: &crate::cmd::parser::ParsedArgs) -> Result<(Value, AtomType)> {
        let subcommand = args.positionals.get(0).map(|s| s.as_str()).unwrap_or("all");

        match subcommand {
            "disks" => build_disks().map(|v| (v, AtomType::DiskEntry)),
            "cpu" => build_cpu().map(|v| (v, AtomType::CpuInfo)),
            "mem" | "memory" => build_mem().map(|v| (v, AtomType::MemoryInfo)),
            "os" | "platform" => build_os().map(|v| (v, AtomType::Record)),
            "all" => build_all().map(|v| (v, AtomType::SystemInfo)),
            _ => miette::bail!("sys: unknown subcommand '{}'. Use: disks, cpu, mem, os (or platform)", subcommand),
        }
    }
}

fn build_disks() -> Result<Value> {
    let disks = Disks::new_with_refreshed_list();
    let values: Vec<Value> = disks.iter().map(|disk| {
        let mut obj = Obj::new();
        obj.set("device", Value::str(&disk.name().to_string_lossy().to_string()));
        obj.set("type", Value::str(&disk.file_system().to_string_lossy().to_string()));
        obj.set("mount", Value::str(&disk.mount_point().to_string_lossy().to_string()));
        obj.set("total", Value::Int(disk.total_space() as i32));
        obj.set("free", Value::Int(disk.available_space() as i32));
        obj.set("removable", Value::Bool(disk.is_removable()));
        Value::Obj(Box::new(obj))
    }).collect();
    Ok(Value::Array(auto_val::Array { values }))
}

fn build_cpu() -> Result<Value> {
    let mut sys = System::new();
    sys.refresh_cpu_specifics(CpuRefreshKind::everything());
    let cpus: Vec<Value> = sys.cpus().iter().enumerate().map(|(i, cpu)| {
        let mut obj = Obj::new();
        obj.set("index", Value::Int(i as i32));
        obj.set("name", Value::str(cpu.name()));
        obj.set("vendor", Value::str(cpu.vendor_id()));
        obj.set("brand", Value::str(cpu.brand()));
        obj.set("frequency", Value::Int(cpu.frequency() as i32));
        obj.set("usage", Value::Float(cpu.cpu_usage() as f64));
        Value::Obj(Box::new(obj))
    }).collect();
    Ok(Value::Array(auto_val::Array { values: cpus }))
}

fn build_mem() -> Result<Value> {
    let mut sys = System::new();
    sys.refresh_memory();
    let total = sys.total_memory() as i64;
    let free = sys.free_memory() as i64;
    let available = sys.available_memory() as i64;
    let used = total.saturating_sub(available);
    let usage_percent = if total > 0 { (used as f64 / total as f64) * 100.0 } else { 0.0 };

    let mut obj = Obj::new();
    obj.set("total", Value::I64(total));
    obj.set("free", Value::I64(free));
    obj.set("available", Value::I64(available));
    obj.set("used", Value::I64(used));
    obj.set("usage_percent", Value::Float(usage_percent));
    Ok(Value::Obj(Box::new(obj)))
}

fn build_all() -> Result<Value> {
    let mut obj = Obj::new();

    let disks = Disks::new_with_refreshed_list();
    let disk_values: Vec<Value> = disks.iter().map(|disk| {
        let mut d = Obj::new();
        d.set("device", Value::str(&disk.name().to_string_lossy().to_string()));
        d.set("mount", Value::str(&disk.mount_point().to_string_lossy().to_string()));
        d.set("total", Value::Int(disk.total_space() as i32));
        d.set("free", Value::Int(disk.available_space() as i32));
        Value::Obj(Box::new(d))
    }).collect();
    obj.set("disks", Value::Array(auto_val::Array { values: disk_values }));

    let mut sys = System::new();
    sys.refresh_memory();
    obj.set("total_memory", Value::Int(sys.total_memory() as i32));
    obj.set("free_memory", Value::Int(sys.free_memory() as i32));

    Ok(Value::Obj(Box::new(obj)))
}

fn build_os() -> Result<Value> {
    let mut obj = Obj::new();
    obj.set("os", Value::str(std::env::consts::OS));
    obj.set("arch", Value::str(std::env::consts::ARCH));
    obj.set("family", Value::str(std::env::consts::FAMILY));
    obj.set("exe_ext", Value::str(if cfg!(windows) { ".exe" } else { "" }));
    obj.set(
        "dylib_prefix",
        Value::str(if cfg!(windows) { "" } else { "lib" }),
    );
    obj.set(
        "dylib_ext",
        Value::str(if cfg!(windows) {
            ".dll"
        } else if cfg!(target_os = "macos") {
            ".dylib"
        } else {
            ".so"
        }),
    );
    obj.set("path_sep", Value::str(if cfg!(windows) { ";" } else { ":" }));
    Ok(Value::Obj(Box::new(obj)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_os_matches_host_platform() {
        let val = build_os().unwrap();
        let Value::Obj(obj) = val else {
            panic!("expected Obj");
        };
        let get_str = |k: &str| match obj.get(k) {
            Some(Value::Str(s)) => Some(s.to_string()),
            other => panic!("expected Value::Str for {k}, got {other:?}"),
        };
        assert_eq!(get_str("os"), Some(std::env::consts::OS.to_string()));
        assert_eq!(get_str("arch"), Some(std::env::consts::ARCH.to_string()));
        assert_eq!(get_str("family"), Some(std::env::consts::FAMILY.to_string()));
        assert_eq!(
            get_str("dylib_prefix"),
            Some(if cfg!(windows) { "" } else { "lib" }.to_string())
        );
        assert_eq!(
            get_str("path_sep"),
            Some(if cfg!(windows) { ";" } else { ":" }.to_string())
        );
        assert_eq!(
            get_str("exe_ext"),
            Some(if cfg!(windows) { ".exe" } else { "" }.to_string())
        );
        assert_eq!(
            get_str("dylib_ext"),
            Some(
                if cfg!(windows) {
                    ".dll"
                } else if cfg!(target_os = "macos") {
                    ".dylib"
                } else {
                    ".so"
                }
                .to_string()
            )
        );
    }
}
