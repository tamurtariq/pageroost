#[cfg(target_os = "linux")]
mod init;
#[cfg(target_os = "linux")]
mod jobs;
#[cfg(target_os = "linux")]
fn main() {
    if std::process::id() != 1 {
        eprintln!("pr-init is for guest PID 1 only");
        std::process::exit(1)
    }
    if let Err(e) = init::run() {
        eprintln!("pr-init: {e:?}")
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux guest only");
}
