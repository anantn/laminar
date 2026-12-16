mod compare;
use anyhow::{Context, Result};
use laminar_live::report::{Row, percentile, render};
use std::{env, fs};

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let path = args.next().context("usage: laminar-live frames.csv [host.log]")?;
    if path == "--compare" {
        for dir in args {
            compare::compare(std::path::Path::new(&dir))?;
        }
        return Ok(());
    }
    let text = fs::read_to_string(path)?;
    let log = args.next().map(fs::read_to_string).transpose()?;
    print!("{}", render(&text, log.as_deref())?.0);
    Ok(())
}
