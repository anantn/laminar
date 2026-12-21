//! The page for several computers at once, or for working on the page. A host
//! serves its own with `--page` (core/live/src/page.rs).
use anyhow::{Context, Result, bail, ensure};
use laminar_web::{Door, Site};
use std::net::TcpListener;

const USAGE: &str =
    "laminar-web [--listen 127.0.0.1:8790] [--name PUBLIC_NAME] [--user LOGIN] [--page DIR] NAME=HOST:PORT...

Browsers only allow the decoder on https or on this computer. To use the page
from another device, put an https front such as `tailscale serve` before it and
give that name with --name. With --user, only that Tailscale account gets
anything from here, not even the names. `tailscale serve` says who is asking.";

fn main() -> Result<()> {
    let mut listen = "127.0.0.1:8790".to_owned();
    let mut site = Site::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().context(USAGE);
        match &a[..] {
            "--listen" => listen = value()?,
            "--name" => site.names.push(value()?),
            "--user" => site.users.push(value()?),
            "--page" => site.page = Some(value()?.into()),
            _ => match a.split_once('=') {
                Some((name, address)) => site.hosts.push((name.into(), address.into())),
                None => bail!(USAGE),
            },
        }
    }
    ensure!(
        !site.hosts.is_empty() && site.users.iter().all(|u| !u.is_empty()),
        USAGE
    );
    ensure!(
        laminar_web::built() || site.page.is_some(),
        "run clients/web/build.sh first, then build this again"
    );
    let listener =
        TcpListener::bind(&listen).with_context(|| format!("can't listen on {listen}"))?;
    let local = listener.local_addr()?;
    site.names.push(local.to_string());
    if local.ip().is_loopback() {
        site.names.push(format!("localhost:{}", local.port()));
    }
    println!(
        "Laminar for browsers: http://{}",
        site.names.last().unwrap()
    );
    let _door = Door::open(listener, site)?;
    loop {
        std::thread::park();
    }
}
