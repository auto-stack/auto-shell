// bench-startup.ash — Cross-platform cold-start latency benchmark for ash (Design 044 / PLAN-110)
// Replaces paired bench-startup.sh + bench-startup.ps1 with a single .ash script.
//
// Usage:
//   ash scripts/bench-startup.ash [--bin <path>] [--iterations <N>] [--warmup <N>]

fn measure_cmd(label str, exe str, args str, iters str, warm str) {
    // Warmup iterations
    for _i in > range 0..$warm {
        var _w = shell_exec("\"" + exe + "\" " + args)
    }

    var samples_json = "["
    var first = true
    for _i in > range 0..$iters {
        var t0 = system("date monotonic-us").trim()
        var _r = shell_exec("\"" + exe + "\" " + args)
        var elapsed_us = system("date elapsed-us " + t0).trim()
        if first {
            first = false
        } else {
            samples_json = samples_json + ","
        }
        samples_json = samples_json + elapsed_us
    }
    samples_json = samples_json + "]"

    var min_us = system("echo " + samples_json + " | from_json | math-min").trim()
    var avg_us = system("echo " + samples_json + " | from_json | math-avg").trim()
    var max_us = system("echo " + samples_json + " | from_json | math-max").trim()
    print(label + "  min=" + min_us + "us  avg=" + avg_us + "us  max=" + max_us + "us  (n=" + iters + ")")
}

// Note: each sample wraps `shell_exec` with `system("date elapsed-us ...")`,
// so reported values include one `date` bridge call (~0.1-1ms) inside the sample.

var show_help = system("argv has --help -h").trim() == "true"
if show_help {
    print("Usage: ash scripts/bench-startup.ash [--bin <path>] [--iterations <N>] [--warmup <N>]")
    exit(0)
}

var p = > sys os
var ash_bin = system("argv opt --bin").trim()
if ash_bin.len() == 0 {
    var pos0 = system("argv get 0").trim()
    if pos0.len() > 0 {
        if !pos0.starts_with("-") {
            ash_bin = pos0
        }
    }
}
if ash_bin.len() == 0 {
    ash_bin = "target/release/ash" + p.exe_ext
}
ash_bin = ash_bin.replace("\\", "/")

var iterations = system("argv opt --iterations 20").trim()
var warmup = system("argv opt --warmup 2").trim()

var bin_exists = system("path exists \"" + ash_bin + "\"").trim()
if bin_exists != "true" {
    eprint("bench-startup: binary not found at " + ash_bin)
    exit(1)
}

print("Cold-start benchmark (" + iterations + " iterations, " + warmup + " warmup)")
print("ash binary: " + ash_bin)
measure_cmd("ash --version", ash_bin, "--version", iterations, warmup)
measure_cmd("ash -c true", ash_bin, "-c true", iterations, warmup)
exit(0)
