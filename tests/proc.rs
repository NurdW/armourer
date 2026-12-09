use armourer::game::proc;

const MEMINFO: &str = "\
MemTotal:       263144448 kB
MemFree:         8123456 kB
MemAvailable:   108923852 kB
Buffers:         1234567 kB
";

#[test]
fn meminfo_reports_available_not_free() {
    // Free memory is small on any healthy Linux box because spare RAM is used for cache;
    // MemAvailable is the number that means "how much can I actually use".
    let (total, available) = proc::parse_meminfo(MEMINFO).unwrap();
    assert_eq!(total, 256977);
    assert_eq!(available, 106370);
    assert!(proc::parse_meminfo("MemTotal: nonsense kB").is_none());
    assert!(
        proc::parse_meminfo("MemFree: 1 kB").is_none(),
        "MemAvailable missing"
    );
}

#[test]
fn loadavg_is_three_numbers() {
    let (one, five, fifteen) = proc::parse_loadavg("0.52 0.40 0.31 2/345 9911").unwrap();
    assert_eq!((one, five, fifteen), (0.52, 0.40, 0.31));
    assert!(proc::parse_loadavg("nonsense").is_none());
}

#[test]
fn cpu_ticks_survive_a_process_name_with_spaces() {
    // /proc/<pid>/stat field 2 is the command in parentheses and may contain spaces and
    // brackets, so counting fields from the start is a bug. Count from the last ')'.
    let stat = "4242 (srcds_run (weird)) S 3000 4242 0 0 -1 4194304 100 0 0 0 12345 678 0 0";
    assert_eq!(proc::parse_proc_stat_cpu(stat), Some(12345.0 + 678.0));
    assert!(proc::parse_proc_stat_cpu("no parens here").is_none());
}

#[test]
fn resident_memory_comes_from_vmrss() {
    let status = "Name:\tsrcds_run\nState:\tS (sleeping)\nVmRSS:\t  2097152 kB\nThreads:\t24\n";
    assert_eq!(proc::parse_vm_rss(status), Some(2048));
    assert!(proc::parse_vm_rss("Name:\tx\n").is_none());
}

#[test]
fn cpu_percent_needs_two_samples_and_time() {
    assert_eq!(proc::cpu_percent(1000.0, 1100.0, 1.0), Some(100.0));
    assert_eq!(proc::cpu_percent(1000.0, 1050.0, 1.0), Some(50.0));
    assert!(
        proc::cpu_percent(1000.0, 1000.0, 0.0).is_none(),
        "no time, no percent"
    );
    assert_eq!(
        proc::cpu_percent(2000.0, 1000.0, 1.0),
        Some(0.0),
        "never negative"
    );
}

#[test]
fn disk_usage_is_plausible_for_a_real_path() {
    let dir = tempfile::tempdir().unwrap();
    let (free, total) = proc::disk_usage(dir.path()).unwrap();
    assert!(total > 0 && free > 0, "statvfs returned nothing");
    assert!(free <= total, "free ({free}) cannot exceed total ({total})");
}

#[test]
fn collect_works_on_this_machine() {
    let metrics = proc::collect(None, None);
    assert!(metrics.mem_total_mib > 0, "this machine has no memory?");
    assert!(metrics.load1 >= 0.0);
    assert!(metrics.game_pid.is_none());
}

#[test]
fn cpu_ticks_parse_against_the_real_proc_file() {
    // The fixture above is the unit test; this one is the guard against being wrong about
    // the real format, which is the version that matters.
    let me = std::process::id();
    let stat = std::fs::read_to_string(format!("/proc/{me}/stat")).unwrap();
    let ticks = proc::parse_proc_stat_cpu(&stat);
    assert!(
        ticks.is_some_and(|t| t >= 0.0),
        "could not read our own cpu ticks from: {stat}"
    );
    let status = std::fs::read_to_string(format!("/proc/{me}/status")).unwrap();
    assert!(proc::parse_vm_rss(&status).is_some_and(|mib| mib > 0));
}

/// A `/proc/<pid>/cmdline` buffer is the arguments with NULs between them.
fn cmdline(args: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for arg in args {
        out.extend_from_slice(arg.as_bytes());
        out.push(0);
    }
    out
}

#[test]
fn the_tickrate_comes_from_the_command_line_because_csgo_has_no_command_for_it() {
    let started = cmdline(&[
        "/home/csgo/server/srcds_linux",
        "-game",
        "csgo",
        "+map",
        "de_mirage",
        "-tickrate",
        "128",
        "-console",
    ]);
    assert_eq!(proc::tickrate_from_cmdline(&started), Some(128));

    // A single dash is how it is often written inside a wrapper script.
    assert_eq!(
        proc::tickrate_from_cmdline(&cmdline(&[
            "srcds_linux",
            "-game",
            "csgo",
            "-tickrate",
            "64"
        ])),
        Some(64)
    );

    assert_eq!(
        proc::tickrate_from_cmdline(&cmdline(&[
            "srcds_linux",
            "-game",
            "csgo",
            "+map",
            "de_nuke"
        ])),
        None,
        "no flag means no answer, not a guess"
    );
    assert_eq!(
        proc::tickrate_from_cmdline(&cmdline(&["srcds_linux", "-tickrate"])),
        None,
        "a flag with nothing after it is not a tickrate"
    );
}
