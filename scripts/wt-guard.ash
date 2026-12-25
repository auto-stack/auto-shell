// wt-guard.ash — Cross-platform worktree reparse-point (junction/symlink) scan gate (Design 044 / PLAN-111)
// Replaces paired wt-guard.ps1 + wt-guard.sh with a single .ash script.
//
// Usage:
//   ash scripts/wt-guard.ash <path>
//
// Exit codes:
//   0 = clean (no reparse points found)
//   1 = BLOCKED (reparse point / junction / symlink found — remove link manually first)
//   2 = usage error or path does not exist

var target = system("argv get 0").trim().replace("\\", "/")
if target.len() == 0 {
    eprint("usage: wt-guard.ash <path>")
    exit(2)
}

var info = > reparse check "$target"
if !info.exists {
    eprint("wt-guard: path not found: " + target)
    exit(2)
}

var hits = > reparse scan "$target" --limit 51
var count = 0
var blocked = false
for h in hits {
    if !blocked {
        eprint("wt-guard: BLOCKED — reparse points (junction/symlink) found under " + info.path + ":")
        blocked = true
    }
    count = count + 1
    if count <= 50 {
        eprint("  [" + h.kind + "] " + h.path)
    }
}

if blocked {
    if count > 50 {
        eprint("  ... more than 50 reparse points found")
    }
    eprint("Action: unlink directory junctions with `cmd /c rmdir <link>` or symlinks with `rm <link>`, then re-run.")
    eprint("Do NOT run `git worktree remove` or `rm -rf` on this path.")
    exit(1)
}

print("wt-guard: clean — " + info.path + " has no reparse points")
exit(0)
