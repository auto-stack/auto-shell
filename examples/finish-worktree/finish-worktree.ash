// git.finish-worktree body — "few deterministic steps" SmartCommand (Plan 029).
//
// Usage:  ash smart run git.finish-worktree "fix-empty-input"
//
// Demonstrates the SmartCommand body pattern: AutoLang control flow driving
// git through the shell host. The commit message is passed as $1.
//
// NOTE on $1: it is a SHELL-LEVEL expansion (Plan 034), so it works inside
// system("...") strings, but not as a bare AutoLang term.
//
// PLAN-984 (B-SHELL): every step checks its own result. A command that ran
// and returned non-zero is a RESULT, not a host failure — the host does not
// stop the script for it (auto-shell script-runtime §6). So the script reads
// system_status() after each step itself: a failed step reports, exits
// non-zero, and the steps after it do not run; only a fully successful run
// prints "done.".

print("> staging all changes...")
system("git add -A")
if system_status() != 0 {
    print("git add failed")
    exit(1)
}

print("> committing...")
system("git commit -m \"$1\"")
if system_status() != 0 {
    print("git commit failed")
    exit(1)
}

print("> pushing...")
system("git push")
if system_status() != 0 {
    print("git push failed")
    exit(1)
}

print("done.")
