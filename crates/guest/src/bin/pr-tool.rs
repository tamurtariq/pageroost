//! Offline coding operations, executed as the unprivileged workload user.
#[cfg(target_os = "linux")]
fn python_args(build: bool, lean: bool) -> &'static [&'static str] {
    match (build, lean) {
        (true, false) => &["-I", "-m", "compileall", "-q", "."],
        (true, true) => &["-I", "-S", "-m", "compileall", "-q", "."],
        (false, false) => &["-m", "unittest", "discover", "-v"],
        (false, true) => &["-S", "-m", "unittest", "discover", "-v"],
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn lean_python_only_skips_site() {
    for build in [true, false] {
        let args = python_args(build, true);
        assert!(args.contains(&"-S"));
        assert_eq!(args.contains(&"-I"), build);
        assert_eq!(
            args.iter()
                .copied()
                .filter(|s| *s != "-S")
                .collect::<Vec<_>>(),
            python_args(build, false)
        );
    }
}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::{env, fs, io, process, thread, time::Duration};
    let mut args = env::args().skip(1);
    let op = args.next().unwrap();
    if cfg!(feature = "profile-builds") && matches!(op.as_str(), "Gcc" | "Link") {
        let bin = if op == "Gcc" {
            "/usr/bin/gcc"
        } else {
            "/usr/bin/ld"
        };
        let start = std::time::Instant::now();
        let status = process::Command::new(bin).args(args).status()?;
        let elapsed_us = start.elapsed().as_micros() as u64;
        if !status.success() {
            process::exit(status.code().unwrap_or(1));
        }
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage fills the entire output on success. This fresh
        // wrapper waits for exactly one compiler or linker process tree.
        let usage = unsafe {
            if libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            usage.assume_init()
        };
        let micros = |t: libc::timeval| t.tv_sec * 1_000_000 + t.tv_usec;
        println!(
            "{}",
            serde_json::json!({
                "phase":op,"elapsed_us":elapsed_us, "user_us":micros(usage.ru_utime),
                "system_us":micros(usage.ru_stime),"minor":usage.ru_minflt,"major":usage.ru_majflt
            })
        );
        return Ok(());
    }
    let value = args.next().unwrap().parse::<u32>().unwrap();
    let run = |program: &str, args: &[&str]| Err(process::Command::new(program).args(args).exec());
    if std::path::Path::new("/work/import").is_dir() {
        let mode = fs::read_to_string("/work/workspace-mode")?;
        let lean = std::path::Path::new("/etc/pageroost-lean-python").try_exists()?;
        match (op.as_str(), mode.as_str()) {
            ("Build" | "Test", "make") if lean => {
                // Environment default only. A project's own Make variable wins.
                let mut make = process::Command::new("/usr/bin/make");
                make.env("PYTHON", "python3 -S").arg("-j1");
                if op == "Test" {
                    make.arg("test");
                }
                return Err(make.exec());
            }
            ("Build", "make") => return run("/usr/bin/make", &["-j1"]),
            ("Test", "make") => return run("/usr/bin/make", &["-j1", "test"]),
            ("Build" | "Test", "python") => {
                return run("/usr/bin/python3", python_args(op == "Build", lean));
            }
            ("Build", "plain" | "cpp") => {
                let cpp = mode == "cpp";
                let mut sources = Vec::new();
                for entry in fs::read_dir(".")? {
                    let entry = entry?;
                    if entry.file_type()?.is_file()
                        && entry
                            .path()
                            .extension()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| {
                                if cpp {
                                    matches!(s, "cpp" | "cc" | "cxx")
                                } else {
                                    s == "c"
                                }
                            })
                    {
                        sources.push(entry.path());
                    }
                }
                sources.sort();
                if sources.is_empty() {
                    return Err(io::Error::other("no matching sources"));
                }
                if let Err(err) = fs::remove_file(".pageroost-program")
                    && err.kind() != io::ErrorKind::NotFound
                {
                    return Err(err);
                }
                return Err(process::Command::new(if cpp {
                    "/usr/bin/g++"
                } else {
                    "/usr/bin/gcc"
                })
                .args([
                    if cpp { "-std=c++17" } else { "-std=c17" },
                    "-Wall",
                    "-Wextra",
                    "-I.",
                    "-Iinclude",
                ])
                .args(sources)
                .args(["-lm", "-o", ".pageroost-program"])
                .exec());
            }
            ("Test", "plain" | "cpp") => return run("./.pageroost-program", &[]),
            _ => {
                return Err(io::Error::other(
                    "imported workspaces support build and test only",
                ));
            }
        }
    }
    let developer = std::path::Path::new("/etc/pageroost-runtime").exists();
    match op.as_str() {
        "Cache" | "Search" if developer => {
            return Err(io::Error::other(
                "benchmark fixture unavailable in developer guest",
            ));
        }
        "Build" if developer => {
            return run("/usr/bin/make", &["-s", "-j1", "-f", "/example/Makefile"]);
        }
        "Worker" => {
            for n in 1_u64.. {
                fs::write("count.tmp", n.to_string())?;
                fs::rename("count.tmp", "count")?;
                thread::sleep(Duration::from_millis(100));
            }
        }
        "Cache" => {
            let mut file = fs::File::open("/fixture/cache")?;
            let bytes = io::copy(&mut file, &mut io::sink())?;
            println!("cached {bytes}");
        }
        "Edit" => {
            let code = format!("unsigned calculate(unsigned x) {{ return x * 31u + {value}u; }}\n");
            fs::write("next.c", code)?;
            fs::rename("next.c", "calc.c")?;
            fs::write("version", value.to_string())?;
            println!("edited {value}");
        }
        "Build" => return run("/usr/bin/make", &["-s", "-j1", "-f", "/fixture/Makefile"]),
        "Search" => return run("/usr/bin/grep", &["-Fc", "PR-MATCH", "/fixture/corpus"]),
        "Test" => return run("./check", &[&value.to_string()]),
        "Verify" => {
            let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
            if fs::read_to_string("version")? != value.to_string()
                || fs::read_to_string("session")? != boot
                || fs::File::create_new("/pr-readonly")
                    .unwrap_err()
                    .raw_os_error()
                    != Some(libc::EROFS)
            {
                return Err(io::Error::other("state or read-only check failed"));
            }
            println!("verified {value} {}", boot.trim());
        }
        "Burst" | "Hold" => {
            let mut data = vec![0u8; 768 * 1024 * 1024];
            for byte in data.iter_mut().step_by(4096) {
                *byte = 1;
            }
            if op == "Hold" {
                thread::sleep(Duration::from_secs(5));
            }
            std::hint::black_box(&data);
            println!("touched 768 MiB");
        }
        "Sleep" => thread::sleep(Duration::from_millis(value.min(10000).into())),
        "Flood" => {
            println!("{}", "x".repeat(100000));
            eprintln!("{}", "y".repeat(100000));
        }
        _ => return Err(io::Error::other("unknown tool")),
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn main() {}
