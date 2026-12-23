//! Lists the display adapters Windows reports (DXGI), to diagnose how GPUs are
//! matched to the per-process counters. Run with
//! `cargo run -p gpu-mon-core --example adapters`.

#[cfg(windows)]
fn main() {
    for a in gpu_mon_core::procs::list_adapters().expect("DXGI") {
        println!("{a:?}");
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}
