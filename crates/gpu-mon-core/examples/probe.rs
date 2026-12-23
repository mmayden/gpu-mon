//! Takes two samples from the real GPU and prints the second as JSON.
//! Run with `cargo run -p gpu-mon-core --example probe`.

use gpu_mon_core::{NvmlSource, Source};

fn main() {
    let mut src = NvmlSource::new();
    // The first tick primes the Windows rate counters.
    let _ = src.sample();
    std::thread::sleep(std::time::Duration::from_secs(1));
    match src.sample() {
        Ok(gpus) => println!(
            "{}",
            serde_json::to_string_pretty(&gpus).expect("serialisable")
        ),
        Err(e) => eprintln!("error: {e}"),
    }
}
