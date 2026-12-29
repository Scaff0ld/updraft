use anyhow::Result;

fn main() -> Result<()> {
    let worker = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(updraft::cli::run)
        .expect("spawn CLI thread");
    worker.join().expect("CLI thread panicked")
}
