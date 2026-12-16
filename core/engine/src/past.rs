//! Copies that leave the processor's cache to others. A picture of a game is as
//! large as the whole cache. Copied the ordinary way at 60 a second it pushes the
//! game's own data out, and a game that one core limits then ran 7% slower.

/// Copies `from` to `to`, and adds it to the sum while it is at hand.
pub fn copy(to: &mut [u8], from: &[u8], sum: &mut crc32fast::Hasher) {
    assert_eq!(to.len(), from.len());
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        const STEP: usize = 256;
        const AHEAD: usize = 1024;
        let head = to.as_ptr().align_offset(16).min(to.len());
        let whole = (to.len() - head) / STEP * STEP;
        let (to_head, to_rest) = to.split_at_mut(head);
        let (from_head, from_rest) = from.split_at(head);
        to_head.copy_from_slice(from_head);
        sum.update(from_head);
        // AMD's Zen 2 takes a read for one that follows a write to the same place in another page,
        // and waits: 5 times as long where the copy begins 16 bytes further into a page. So each
        // step is read whole for the sum first, and copied from the end that keeps clear of that.
        let back = (to_rest.as_ptr() as usize).wrapping_sub(from_rest.as_ptr() as usize) % 4096 < 2048;
        for (to, from) in to_rest[..whole].chunks_exact_mut(STEP).zip(from_rest[..whole].chunks_exact(STEP)) {
            // SAFETY: both have STEP bytes, and `to` begins at 16. What is fetched ahead may be anywhere.
            unsafe {
                for i in 0..STEP / 64 {
                    _mm_prefetch::<_MM_HINT_NTA>(from.as_ptr().wrapping_add(AHEAD + 64 * i).cast());
                }
            }
            sum.update(from);
            unsafe {
                for i in 0..STEP / 16 {
                    let i = if back { STEP / 16 - 1 - i } else { i };
                    let v = _mm_loadu_si128(from.as_ptr().cast::<__m128i>().add(i));
                    _mm_stream_si128(to.as_mut_ptr().cast::<__m128i>().add(i), v);
                }
            }
        }
        to_rest[whole..].copy_from_slice(&from_rest[whole..]);
        sum.update(&from_rest[whole..]);
        // Before anybody hears that the copy is done.
        unsafe { _mm_sfence() };
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        to.copy_from_slice(from);
        sum.update(from);
    }
}

/// The CRC-32 of `from`, whose bytes don't take the place of others in the cache.
pub(crate) fn sum(from: &[u8]) -> u32 {
    let mut sum = crc32fast::Hasher::new();
    #[cfg(target_arch = "x86_64")]
    for step in from.chunks(256) {
        for i in 0..4 {
            // SAFETY: what is fetched ahead may be anywhere.
            unsafe {
                use std::arch::x86_64::*;
                _mm_prefetch::<_MM_HINT_NTA>(step.as_ptr().wrapping_add(1024 + 64 * i).cast());
            }
        }
        sum.update(step);
    }
    #[cfg(not(target_arch = "x86_64"))]
    sum.update(from);
    sum.finalize()
}

/// The picture captured last: a copy of its own, or the host's memory for as long
/// as the host leaves it alone.
#[derive(Default)]
pub(crate) struct Latest {
    own: Vec<u8>,
    lent: Option<&'static [u8]>,
    band: usize,
    /// The bands in which `own` is older than what is lent.
    behind: Vec<bool>,
}
impl Latest {
    /// # Safety
    /// `pixels` must stay as they are until the next `lend` or `settle`.
    pub unsafe fn lend(&mut self, pixels: &[u8], band: usize, changed: &[bool]) {
        self.band = band;
        self.behind.resize(changed.len(), true);
        for (behind, changed) in self.behind.iter_mut().zip(changed) {
            *behind |= changed;
        }
        self.lent = Some(unsafe { std::slice::from_raw_parts(pixels.as_ptr(), pixels.len()) });
    }
    /// The host needs its memory again: copies what `own` lacks.
    pub fn settle(&mut self) {
        let Some(lent) = self.lent.take() else { return };
        self.own.resize(lent.len(), 0);
        let bands = self.own.chunks_mut(self.band).zip(lent.chunks(self.band));
        for ((own, lent), behind) in bands.zip(&mut self.behind) {
            if std::mem::take(behind) {
                own.copy_from_slice(lent);
            }
        }
    }
    pub fn own(&mut self) -> &mut Vec<u8> {
        self.settle();
        &mut self.own
    }
}
impl From<Vec<u8>> for Latest {
    fn from(own: Vec<u8>) -> Self {
        Self { own, ..Self::default() }
    }
}
impl std::ops::Deref for Latest {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.lent.unwrap_or(&self.own)
    }
}
impl std::ops::DerefMut for Latest {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.own()
    }
}

#[cfg(test)]
impl std::fmt::Debug for Latest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.len())
    }
}
#[cfg(test)]
impl PartialEq<Latest> for Vec<u8> {
    fn eq(&self, other: &Latest) -> bool {
        self[..] == other[..]
    }
}
#[cfg(test)]
impl PartialEq<Vec<u8>> for Latest {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self[..] == other[..]
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_copy_past_the_cache_is_the_same_wherever_it_begins() {
        let from: Vec<u8> = (0..3000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        for (at, start, len) in [(0, 0, 2560), (1, 3, 2777), (24, 8, 2900), (8, 24, 2900), (16, 5, 15), (7, 0, 0), (15, 1, 257), (0, 9, 512)] {
            let (mut to, mut sum) = (vec![7u8; 3000], crc32fast::Hasher::new());
            super::copy(&mut to[at..at + len], &from[start..start + len], &mut sum);
            assert!(to[at..at + len] == from[start..start + len]);
            assert!(to[..at].iter().chain(&to[at + len..]).all(|&b| b == 7));
            assert_eq!(sum.finalize(), crc32fast::hash(&from[start..start + len]));
        }
    }
}
