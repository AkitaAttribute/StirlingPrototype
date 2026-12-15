//! Fog classifier bounds repair adapted from LARP #2998, #6302.
//! Only the exact matching compute program is rewritten. New instructions
//! fit their original spans; the PC-relative table and all barriers stay put.
use crate::native::{HwStage, NativeProgram};

const PROGRAM_BYTES: usize = 2240;
const PROGRAM_FNV: u64 = 0x344d95a200f626b7;
// The container's BLAKE3 prefix used by the shader logs (LARP #2998).
const CONTAINER_PREFIX: [u8; 8] = [0x02, 0x2e, 0xb4, 0x53, 0x1d, 0xa1, 0x42, 0x1b];

pub fn applies(container: &[u8]) -> bool {
    blake3::hash(container).as_bytes()[..8] == CONTAINER_PREFIX
}

fn fingerprint(code: &[u8]) -> u64 {
    code.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

// Authored replacement instructions, not original guest shader bytes.
// EXEC-empty exit, grid dimensions, unsigned lane bounds, list selection,
// coordinate packing, and the width*height stride. All spans are exact.
const SPANS: &[(usize, &[u32])] = &[
    (0x708, &[0xBF88_002A, 0xF424_0318, 0xFA00_0B90, 0xBF8C_C07F]),
    (0x750, &[0x7DA8_000C, 0x7DA8_0A0D, 0xBF88_0016]),
    (0x76c, &[0xD501_0002, 0x0011_0081, 0xD76F_0000, 0x0415_2100, 0x7E02_0280]),
    (0x798, &[0x9304_0D0C]),
];

fn patch(code: &mut [u8]) {
    for &(start, words) in SPANS {
        for (i, word) in words.iter().enumerate() {
            code[start + 4*i..start + 4*i + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}
fn rewrite_code(code: &mut [u8]) -> bool {
    if code.len() != PROGRAM_BYTES || fingerprint(code) != PROGRAM_FNV { return false; }
    patch(code);
    true
}
pub(super) fn rewrite(container: &[u8], native: &mut NativeProgram) {
    if native.stage == HwStage::Cs && applies(container) {
        rewrite_code(&mut native.code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fog_classifier_patch_spans_and_exit_targets_are_exact() {
        let mut code = vec![0xA5; PROGRAM_BYTES];
        assert!(!rewrite_code(&mut code));
        assert!(code.iter().all(|&b| b == 0xA5));
        patch(&mut code);
        let spans = [(0x708, 0x718), (0x750, 0x75c), (0x76c, 0x780), (0x798, 0x79c)];
        for ((start, words), (lo, hi)) in SPANS.iter().zip(spans) {
            assert_eq!((*start, *start + 4*words.len()), (lo, hi));
            for (i, word) in words.iter().enumerate() {
                assert_eq!(&code[lo+4*i..lo+4*i+4], &word.to_le_bytes());
            }
        }
        for i in 0..code.len() {
            if !spans.iter().any(|&(a,b)| a <= i && i < b) { assert_eq!(code[i], 0xA5); }
        }
        let word = |at: usize| u32::from_le_bytes(code[at..at+4].try_into().unwrap());
        for at in [0x708usize, 0x758] {
            assert_eq!(word(at) >> 16, 0xBF88);
            assert_eq!(at + 4 + 4 * (word(at) & 0xffff) as usize, 0x7b4);
        }
        assert_eq!(word(0x750), 0x7DA8_000C);
        assert_eq!(word(0x754), 0x7DA8_0A0D);
        assert_eq!(word(0x798), 0x9304_0D0C);
        assert!(!applies(b"synthetic unrelated shader"));
    }
    #[test]
    fn fog_classifier_unsigned_bounds_exclude_padding_and_preserve_list_capacity() {
        // Decode the actual compare words, then apply their unsigned EXEC
        // predicates to synthetic 2x2 groups, including wholly padded groups.
        let words = SPANS[1].1;
        assert_eq!(words[0] >> 16, 0x7DA8);
        assert_eq!(words[1] >> 16, 0x7DA8);
        let operands = words[..2].iter().map(|w| (w & 0xff, (w >> 9) & 0x7f)).collect::<Vec<_>>();
        assert_eq!(operands, vec![(12, 0), (13, 5)]);
        let visible = |x: u32, y: u32, w: u32, h: u32| {
            operands.iter().all(|&(scalar, vector)| {
                let dim = if scalar == 12 { w } else { h };
                let coord = if vector == 0 { x } else { y };
                dim > coord
            })
        };
        for w in [1u32, 2, 159, 160, 161] {
            for h in [1u32, 2, 159, 160, 161] {
                for axis in 0..2 {
                    let n = [w,h][axis];
                    for split in [0, 1, n.saturating_sub(1), n, n + 1] {
                        let mut seen = vec![false; (w*h) as usize];
                        let mut counts = [0u32; 2];
                        for y in (0..h+2).step_by(2) {
                            for x in (0..w+2).step_by(2) {
                                for (x,y) in [(x,y),(x+1,y),(x,y+1),(x+1,y+1)] {
                                    if visible(x,y,w,h) {
                                        let slot = (y*w+x) as usize;
                                        assert!(!seen[slot]); seen[slot] = true;
                                        counts[usize::from([x,y][axis] < split)] += 1;
                                    }
                                }
                            }
                        }
                        assert!(seen.iter().all(|&s| s));
                        assert_eq!(counts[0]+counts[1], w*h);
                        assert_eq!(counts[1], split.min(n)*[h,w][axis]);
                    }
                }
            }
        }
        assert!(!visible(u32::MAX,0,160,160));
        assert!(!visible(0,1<<31,160,160));
        assert_eq!(2*2048*2048-1, 8_388_607);
    }
}
