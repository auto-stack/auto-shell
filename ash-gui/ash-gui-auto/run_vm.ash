// run_vm.ash — Cross-platform ash-gui ACE/AV desktop launcher (Design 044 / PLAN-110)
// Replaces paired run_vm.sh + run_vm.ps1 with a single .ash script.
//
// Usage:
//   ash ash-gui/ash-gui-auto/run_vm.ash [--dry-run] [--auto-bin <path>] [--script <file>] [--script-args "<args>"] [runner args...]

var dry_run = system("argv has --dry-run").trim() == "true"
var me = > argv script
var p = > sys os

var script_dir = (me.dir + "").replace("\\", "/")
if script_dir.len() == 0 {
    print("run_vm: unable to resolve script directory (run as a file script, not stdin)")
    exit(1)
}

var lib_name = p.dylib_prefix + "ash_server" + p.dylib_ext
var backend_dir = system("path dirname \"" + script_dir + "\"").trim() + "/ash-server"
var backend_lib = backend_dir + "/target/debug/" + lib_name

var auto_bin = system("argv opt --auto-bin").trim()
if auto_bin.len() == 0 {
    auto_bin = system("echo $AUTO_BIN").trim()
}
if auto_bin.len() == 0 {
    auto_bin = "auto"
}
auto_bin = auto_bin.replace("\\", "/")

var boot_script = system("argv opt --script").trim().replace("\\", "/")
var boot_args = system("argv opt --script-args").trim()

if dry_run {
    print("run_vm: dry-run")
    print("  os:          " + p.os + " (" + p.arch + ")")
    print("  script_dir:  " + script_dir)
    print("  backend_lib: " + backend_lib)
    print("  auto_bin:    " + auto_bin)
    if boot_script.len() > 0 {
        print("  boot_script: " + boot_script)
        print("  boot_args:   " + boot_args)
    }
    print("  command:     " + auto_bin + " run -r av")
    exit(0)
}

var lib_exists = system("path exists \"" + backend_lib + "\"").trim()
if lib_exists != "true" {
    eprint("ash-server cdylib is missing: " + backend_lib + ". Run cargo build --locked in " + backend_dir + ".")
    exit(1)
}

var auto_ok = false
if auto_bin.contains("/") {
    auto_ok = system("path exists \"" + auto_bin + "\"").trim() == "true"
} else {
    var resolved_auto = system("which \"" + auto_bin + "\"").trim()
    auto_ok = resolved_auto.len() > 0
}
if !auto_ok {
    eprint("AutoMan executable not found (" + auto_bin + "). Install the SDK or pass --auto-bin.")
    exit(1)
}

if boot_script.len() > 0 {
    export("ASH_BOOT_SCRIPT", boot_script)
    export("ASH_BOOT_ARGS", boot_args)
    print("boot script: " + boot_script + " " + boot_args)
}

var extra = ""
var skip_next = false
for a in > argv {
    if skip_next {
        skip_next = false
    } else if a == "--dry-run" {
        // launcher-only flag
    } else if a == "--auto-bin" {
        skip_next = true
    } else if a == "--script" {
        skip_next = true
    } else if a == "--script-args" {
        skip_next = true
    } else if a.contains("--auto-bin=") {
        // already consumed
    } else if a.contains("--script=") {
        // already consumed
    } else if a.contains("--script-args=") {
        // already consumed
    } else {
        extra = extra + " " + a
    }
}

print("Launching ash-gui (ACE/AV, ash-server cdylib)...")
> cd "$script_dir"
> $auto_bin run -r av $extra
exit(system_status())
