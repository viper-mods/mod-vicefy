//! Which wardrobe items are headphones: read from the game's wardrobe catalog (the same
//! signature-checked table the outfit mods use), so "Require headphones" can see what is worn.

#![cfg_attr(test, allow(dead_code))]

#[cfg(not(test))]
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

#[cfg(not(test))]
use viper_rt::engine::rd;
#[cfg(not(test))]
use viper_rt::link::game_addr;
#[cfg(not(test))]
use viper_rt::sys;

/// GTA VI 1.0.2.1 wardrobe catalog (same signature-checked table as the outfit mods).
const PIECES_GLOBAL: u32 = 0x0AB5_66C0;
const PIECES_SITE: u32 = 0x041A_8CA2;
const PIECES_SITE_BYTES: [u8; 7] = [0x48, 0x8b, 0x0d, 0x67, 0x60, 0x85, 0x05];
const PIECE_SIZE: usize = 0x58;
const PIECE_PARENT: usize = 0x04;
const PIECE_KIND: usize = 0x18;
/// Verified GTA VI wardrobe `kind` hash for `"headphones"`.
const KIND_HEADPHONES: u32 = 0xBCC9_A791;

#[cfg(not(test))]
#[derive(Default)]
struct SafeMem {
    lo: usize,
    hi: usize,
}

#[cfg(not(test))]
impl SafeMem {
    fn ok(&mut self, at: usize, len: usize) -> bool {
        if !(0x1_0000..0x7FFF_FFFE_0000).contains(&at) {
            return false;
        }
        let end = at + len;
        let mut p = at;
        while p < end {
            if !(self.lo..self.hi).contains(&p) {
                match sys::query(p) {
                    Some(r) if r.readable() => (self.lo, self.hi) = (r.base, r.base + r.size),
                    _ => return false,
                }
            }
            if self.hi <= p {
                return false;
            }
            p = self.hi;
        }
        true
    }

    fn get<T: Copy>(&mut self, at: usize) -> Option<T> {
        self.ok(at, core::mem::size_of::<T>()).then(|| unsafe { rd(at) })
    }
}

/// Scans GTA VI's read-only wardrobe catalog (`PIECES_GLOBAL`) and returns all verified
/// item hashes whose `kind` (or ancestor `kind`) is `0xBCC9_A791` (`"headphones"`).
#[cfg(not(test))]
pub fn load_headphone_hashes() -> Vec<u32> {
    let mut m = SafeMem::default();
    let Some(site) = m.get::<[u8; 7]>(game_addr(PIECES_SITE)) else {
        return Vec::new();
    };
    if site != PIECES_SITE_BYTES {
        vlog!("vicefy: wardrobe catalog signature mismatch; headphones check disabled");
        return Vec::new();
    }
    let Some(t) = m.get::<usize>(game_addr(PIECES_GLOBAL)) else {
        return Vec::new();
    };
    if m.get::<u8>(t + 0x28) != Some(1) {
        return Vec::new();
    }
    let (Some(records), Some(raw_n), Some(groups)) = (
        m.get::<usize>(t + 0x10),
        m.get::<u32>(t + 0x18),
        m.get::<usize>(t + 0x20),
    ) else {
        return Vec::new();
    };
    let n = (raw_n & 0x0FFF_FFFF) as usize;
    if !n.is_power_of_two() || n > 0x1_0000 {
        return Vec::new();
    }

    let mut recs: BTreeMap<u32, usize> = BTreeMap::new();
    for g in 0..n {
        let base = groups + g * 0xD0;
        let Some(ctrl) = m.get::<[u8; 16]>(base) else {
            break;
        };
        for (i, c) in ctrl.iter().enumerate() {
            if *c >= 0x80 {
                continue;
            }
            let Some([hash, index]) = m.get::<[u32; 2]>(base + 0x10 + 12 * i) else {
                continue;
            };
            let rec = records + index as usize * PIECE_SIZE;
            if (index as usize) < n * 16 && m.get::<u32>(rec) == Some(hash) {
                recs.insert(hash, rec);
            }
        }
    }

    let mut headphones = Vec::new();
    for (&hash, &rec) in &recs {
        let mut at = Some(rec);
        for _ in 0..8 {
            let Some(r) = at else { break };
            if let Some(k) = m.get::<u32>(r + PIECE_KIND) {
                if k != 0 {
                    if k == KIND_HEADPHONES {
                        headphones.push(hash);
                    }
                    break;
                }
            }
            at = m
                .get::<u32>(r + PIECE_PARENT)
                .filter(|h| *h != 0)
                .and_then(|h| recs.get(&h).copied());
        }
    }
    headphones.sort_unstable();
    headphones.dedup();
    headphones
}

#[cfg(test)]
pub fn load_headphone_hashes() -> Vec<u32> {
    Vec::new()
}
