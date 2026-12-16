use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand};
use laminar_harness::{
    runner::{Options, run},
    viewer,
};
use std::{env, path::PathBuf, process::Command, sync::Mutex, thread};

#[derive(Parser)]
#[command(name = "laminar-harness", version)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Run one deterministic cell.
    Run(Inputs),
    /// Comma-separated engines, sources, profiles and seeds.
    Matrix {
        #[command(flatten)]
        inputs: Inputs,
        #[arg(long, default_value_t = 1)]
        workers: usize,
    },
    /// Compare two cell reports or matrices, showing B minus A.
    Compare { a: PathBuf, b: PathBuf },
    /// Rebuild local HTML and matrix aggregates from existing reports.
    Render { dir: PathBuf },
}
#[derive(Args)]
struct Inputs {
    #[arg(long, alias = "engines", value_delimiter = ',', required = true)]
    engine: Vec<String>,
    /// KIND[:WIDTHxHEIGHT[:FPS]] or trace:DIR
    #[arg(long, alias = "sources", value_delimiter = ',', required = true)]
    source: Vec<String>,
    #[arg(long, alias = "profiles", value_delimiter = ',', required = true)]
    profile: Vec<String>,
    #[arg(long, alias = "seeds", value_delimiter = ',', required = true)]
    seed: Vec<u64>,
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value = "")]
    params: String,
    /// Defaults to the complete trace or 2000 ms of synthetic input.
    #[arg(long)]
    duration_ms: Option<u64>,
    #[arg(long, default_value_t = 500)]
    settle_ms: u64,
    #[arg(long, default_value_t = 60)]
    hz: u64,
    /// Skip movie encoding, keeping metrics and inspector images.
    #[arg(long)]
    no_video: bool,
    #[arg(long, hide = true)]
    cell: bool,
}
impl Inputs {
    fn cells(&self) -> Result<Vec<Options>> {
        let mut cells = vec![];
        for engine in &self.engine {
            for source in &self.source {
                let duration_ms = match (self.duration_ms, source.strip_prefix("trace:")) {
                    (Some(ms), _) => ms,
                    (None, Some(dir)) => laminar_trace::Manifest::load(dir)?
                        .duration_ns
                        .div_ceil(laminar_harness::MS),
                    (None, None) => 2000,
                };
                for profile in &self.profile {
                    for &seed in &self.seed {
                        cells.push(Options {
                            engine: engine.clone(),
                            source: source.clone(),
                            profile: profile.clone(),
                            seed,
                            params: self.params.clone(),
                            duration_ms,
                            settle_ms: self.settle_ms,
                            hz: self.hz,
                        });
                    }
                }
            }
        }
        Ok(cells)
    }
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Compare { a, b } => {
            print!("{}", viewer::compare(&a, &b)?);
            Ok(())
        }
        Action::Render { dir } => viewer::render(&dir),
        Action::Run(inputs) => {
            let mut cells = inputs.cells()?;
            ensure!(cells.len() == 1, "use matrix for multiple cells");
            let out = run(
                cells.pop().unwrap(),
                &inputs.out,
                inputs.cell,
                !inputs.no_video,
            )?;
            println!("{}", out.display());
            Ok(())
        }
        Action::Matrix { inputs, workers } => {
            ensure!(workers > 0, "workers must be positive");
            let pending = Mutex::new(inputs.cells()?.into_iter());
            let dirs = Mutex::new(vec![]);
            thread::scope(|scope| -> Result<()> {
                let work = || -> Result<()> {
                    loop {
                        let Some(o) = pending.lock().unwrap().next() else {
                            break;
                        };
                        let output = Command::new(env::current_exe()?)
                            .args([
                                "run",
                                "--cell",
                                "--engine",
                                &o.engine,
                                "--source",
                                &o.source,
                                "--profile",
                                &o.profile,
                                "--seed",
                                &o.seed.to_string(),
                                "--params",
                                &o.params,
                                "--duration-ms",
                                &o.duration_ms.to_string(),
                                "--settle-ms",
                                &o.settle_ms.to_string(),
                                "--hz",
                                &o.hz.to_string(),
                                "--out",
                            ])
                            .arg(&inputs.out)
                            .args(inputs.no_video.then_some("--no-video"))
                            .output()?;
                        ensure!(
                            output.status.success(),
                            "matrix cell failed {} {} {} {}: {}",
                            o.engine,
                            o.source,
                            o.profile,
                            o.seed,
                            String::from_utf8_lossy(&output.stderr)
                        );
                        let path = String::from_utf8(output.stdout)?;
                        println!("{}", path.trim());
                        dirs.lock().unwrap().push(PathBuf::from(path.trim()));
                    }
                    Ok(())
                };
                let jobs: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
                for job in jobs {
                    job.join().unwrap()?;
                }
                Ok(())
            })?;
            viewer::index(&inputs.out, dirs.into_inner().unwrap())
        }
    }
}
