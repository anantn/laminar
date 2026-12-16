//! Self-contained exact transactions. These are allowed to pass a hole
//! for display, but never advance the ordered predictor past that hole.
use crate::api::Result;
use crate::canvas::{Canvas, FRAME_HEADER, Grid, Staging, short, take, word};
use crate::codec;

pub const GROUP: u8 = 128;
pub const COMPACT: u32 = 1 << 27;

// Only a complete, self-contained capture may pass a hole. Mixed or
// fragmented sets stay ordered through END, even the independent records.
pub fn standalone(frame: &[u8], capacity: usize) -> Result<Option<Vec<u8>>> {
    let mut rest = &frame[FRAME_HEADER..];
    if rest.is_empty() || rest.len() + 8 > capacity {
        return Ok(None);
    }
    let mut count = 0;
    while !rest.is_empty() {
        count += 1;
        short(&mut rest)?;
        let len = short(&mut rest)?;
        if count > 12 || !codec::independent(take(&mut rest, len)?) {
            return Ok(None);
        }
    }
    let mut group = frame[..8].to_vec();
    group.extend(&frame[FRAME_HEADER..]);
    Ok(Some(group))
}

pub struct Group {
    generation: u32,
    colour: u32,
    pub tiles: Vec<(usize, Vec<u8>)>,
}

impl Group {
    pub fn read(g: Grid, mut data: &[u8]) -> Result<(Self, u64)> {
        let generation = word(&mut data)?;
        let colour = word(&mut data)? & !crate::video::VIDEO;
        let mut tiles = vec![];
        let mut cost = 0;
        while !data.is_empty() {
            let i = short(&mut data)?;
            let n = short(&mut data)?;
            let payload = take(&mut data, n)?;
            if tiles.len() >= 12 || i >= g.len() || !codec::independent(payload) {
                return Err(-1);
            }
            let (_, _, w, h) = g.rect(i);
            tiles.push((i, codec::decode(payload, &vec![0; w * h * 4], 0, None)?));
            cost += w * h;
        }
        Ok((
            Self {
                generation,
                colour,
                tiles,
            },
            cost as u64,
        ))
    }

    pub fn apply(self, canvas: &mut Canvas, staging: &mut Staging, end: bool) -> Result<()> {
        if end && Some(self.generation) != canvas.generation.checked_add(1) {
            return Err(-1);
        }
        for (i, tile) in self.tiles {
            if self.generation > canvas.versions[i] {
                canvas.apply(i, &tile, self.generation);
                staging.reveal(i);
            }
        }
        if end {
            canvas.generation = self.generation;
            canvas.colour = self.colour;
        }
        Ok(())
    }
}

// Receipt of a complete group is durable even if its generation's
// ordered tail is subsequently cancelled.
pub fn confirm(mut b: &[u8], versions: &mut [u32]) -> Result<()> {
    let generation = word(&mut b)?;
    word(&mut b)?;
    while !b.is_empty() {
        let i = short(&mut b)?;
        let n = short(&mut b)?;
        take(&mut b, n)?;
        versions[i] = versions[i].max(generation);
    }
    Ok(())
}
