//! The scheduler charges each call before making its output visible.
use crate::{calibration as cal, probes::*, raw, source::Image};
use anyhow::{Result, bail, ensure};
use laminar_laminar::{
    Delivery, Rx, Tx,
    api::{self, Capture, Costs, Endpoint, MAX, Op, Receiver, Sender, Stats, Stream},
};

pub enum Engine {
    Live(Box<Tx>, Delivery),
    Fixture(Box<dyn Sender>),
    Viewer(Box<dyn Receiver>, Stream),
}
pub enum Call<'a> {
    Frame(u64, &'a Image),
    Packet(u64, Vec<u8>),
    Poll(u64),
    Wake,
    Present(u64),
    Stats,
}
pub enum Output {
    Done,
    Packet(Vec<u8>),
    Wake(u64),
    Frame(Option<(Vec<u8>, u32, u32)>),
    Stats(Stats),
}
pub struct Reply {
    pub output: Output,
    pub ops: Vec<Op>,
}
fn reply(output: Output, c: Costs) -> Reply {
    Reply { output, ops: c.ops }
}
fn check<T>(r: api::Result<T>) -> Result<T> {
    r.map_err(|n| anyhow::anyhow!("engine status {n}"))
}
impl Engine {
    pub fn pair(name: &str, params: &[u8], s: Stream) -> Result<[(Self, Reply); 2]> {
        let mut a = Costs::default();
        let mut b = Costs::default();
        macro_rules! fixture {
            ($tx:ty, $rx:ty) => {
                (
                    Self::Fixture(Box::new(check(<$tx>::create(params, &mut a))?)),
                    Box::new(check(<$rx>::create(s, &mut b))?) as Box<dyn Receiver>,
                )
            };
            ($mode:ident) => {
                fixture!(cal::Sender<{ cal::$mode }>, cal::Receiver<{ cal::$mode }>)
            };
        }
        let (tx, rx) = match name {
            "laminar" => {
                let mut tx = check(Tx::create(params, &mut a))?;
                tx.start_stream(s.width, s.height, true, true, true);
                tx.planar_batches(true);
                tx.moved_text(true);
                tx.glyphs(true);
                tx.spare_packets(true);
                if !tx.start_capture(true) {
                    eprintln!("No video encoder here: the engine sends its exact squares only (docs/harness.md).");
                }
                let mut rx = check(Rx::create(s, &mut b))?;
                rx.glyphs(true);

                (
                    Self::Live(Box::new(tx), Delivery::default()),
                    Box::new(rx) as Box<dyn Receiver>,
                )
            }
            "null" => fixture!(Null, Black),
            "liar" => fixture!(Liar, Black),
            "cbr-probe" => fixture!(Probe, Black),
            "raw" => fixture!(raw::Tx, raw::Rx),
            "blur" => fixture!(BLUR),
            "delay-k" => fixture!(DELAY),
            "freeze" => fixture!(FREEZE),
            "fps5" => fixture!(FPS5),
            "chroma420" => fixture!(CHROMA),
            _ => bail!("unknown engine {name}"),
        };
        Ok([
            (tx, reply(Output::Done, a)),
            (Self::Viewer(rx, s), reply(Output::Done, b)),
        ])
    }
    fn endpoint(&mut self) -> &mut dyn Endpoint {
        match self {
            Self::Live(tx, _) => tx.as_mut(),
            Self::Fixture(tx) => tx.as_mut(),
            Self::Viewer(rx, _) => rx.as_mut(),
        }
    }
    pub fn call(&mut self, call: Call<'_>) -> Result<Reply> {
        let mut c = Costs::default();
        let out = match call {
            Call::Frame(t, f) => {
                let tx: &mut dyn Sender = match self {
                    Self::Live(tx, _) => tx.as_mut(),
                    Self::Fixture(tx) => tx.as_mut(),
                    _ => bail!("frame at receiver"),
                };
                check(tx.frame(
                    t,
                    Capture {
                        info: &f.view(),
                        pixels: f.pixels(),
                        dirty: &f.dirty,
                    },
                    &mut c,
                ))?;
                Output::Done
            }
            Call::Packet(t, b) => {
                check(match self {
                    Self::Live(tx, delivery) => delivery.feedback(tx, t, &b, &mut c),
                    _ => self.endpoint().packet(t, &b, 0, &mut c),
                })?;
                Output::Done
            }
            Call::Wake => Output::Wake(self.endpoint().next_wakeup(&mut c)),
            Call::Stats => Output::Stats(self.endpoint().stats(&mut c)),
            Call::Poll(t) => {
                let mut b = [0; MAX];
                let n = check(self.endpoint().poll(t, &mut b, &mut c))?;
                ensure!(n <= MAX, "oversize payload: {n} > {MAX}");
                Output::Packet(b[..n].to_vec())
            }
            Call::Present(t) => {
                let Self::Viewer(rx, s) = self else {
                    bail!("present at sender")
                };
                let stride = s.width as usize * 4;
                let mut frame = vec![0; stride * s.height as usize];
                Output::Frame(match check(rx.present(t, &mut frame, stride, &mut c))? {
                    Some(colour @ (api::SRGB | api::P3)) => Some((frame, colour, rx.generation())),
                    None => None,
                    _ => bail!("invalid presentation"),
                })
            }
        };
        Ok(reply(out, c))
    }
}
