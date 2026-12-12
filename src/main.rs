#![forbid(unsafe_code)]

use clap::Parser;
use std::{fs, path::PathBuf, process::ExitCode};

/// Generate status dashboards from the observability registry.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Path to registry.json
    #[arg(long)]
    registry: PathBuf,
    /// Output directory; `dashboards/` is created below it
    #[arg(long)]
    out: PathBuf,
}

fn run(a: &Args) -> Result<usize, String> {
    let bytes = fs::read(&a.registry).map_err(|e| format!("read {}: {e}", a.registry.display()))?;
    let files = cgrf::generate(&bytes)?;
    for (path, content) in &files {
        let p = a.out.join(path);
        fs::create_dir_all(p.parent().expect("parent")).map_err(|e| format!("mkdir: {e}"))?;
        fs::write(&p, content).map_err(|e| format!("write {}: {e}", p.display()))?;
    }
    Ok(files.len())
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(n) => {
            println!("cgrf: wrote {n} files");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cgrf: {e}");
            ExitCode::FAILURE
        }
    }
}
