#[cfg(target_os = "linux")]
mod controller;
#[cfg(target_os = "linux")]
mod placement;
#[cfg(all(target_os = "linux", test))]
mod tests;
#[cfg(target_os = "linux")]
mod transport;
#[cfg(target_os = "linux")]
mod vm;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    vm::run()
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("pageroost requires a Linux KVM host");
    std::process::exit(1)
}
