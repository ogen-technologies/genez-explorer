//! Variable 7–13 step schedules with bounded, public base catalogues.
//! Rank selection is secret-dependent; scheduling is not constant-time.
use crate::{Error, Result, work::CipherWork};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum AlgoName {
    Rotate,
    Substitute,
    Xor,
    Permute,
    Addition,
    Diffusion,
    Shuffle,
    DiagonalUpRight,
    DiagonalUpLeft,
}
impl AlgoName {
    pub(crate) const ALL: [Self; 9] = [
        Self::Rotate,
        Self::Substitute,
        Self::Xor,
        Self::Permute,
        Self::Addition,
        Self::Diffusion,
        Self::Shuffle,
        Self::DiagonalUpRight,
        Self::DiagonalUpLeft,
    ];
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Rotate => "rotate",
            Self::Substitute => "substitute",
            Self::Xor => "xor",
            Self::Permute => "permute",
            Self::Addition => "addition",
            Self::Diffusion => "diffusion",
            Self::Shuffle => "shuffle",
            Self::DiagonalUpRight => "diagonal-up-right",
            Self::DiagonalUpLeft => "diagonal-up-left",
        }
    }
}

pub(crate) const MIN_STEPS_PER_LANE_ROUND: usize = 7;
pub(crate) const MAX_STEPS_PER_LANE_ROUND: usize = 13;
pub(crate) const MAX_VISITS: usize = 8192;
const CORE: u16 = 0b0_0011_0111;
const ALL: u16 = 511;
const MOVEMENTS: [u8; 4] = [3, 6, 7, 8];
const PAIRS: [u16; 6] = [
    0b0_0100_1000,
    0b0_1000_1000,
    0b1_0000_1000,
    0b0_1100_0000,
    0b1_0100_0000,
    0b1_1000_0000,
];

pub(crate) fn coverage_mask(pair: usize, round: usize) -> Result<u16> {
    let selected = *PAIRS
        .get(pair)
        .ok_or(Error::InvalidArgument("invalid schedule coverage"))?;
    Ok(CORE
        | if round & 1 == 0 {
            selected
        } else {
            (ALL ^ CORE) ^ selected
        })
}

fn valid(path: &[u8], before: u8, after: u8) -> bool {
    path.first() != Some(&before)
        && path.last() != Some(&after)
        && path.last().is_some_and(|last| *last < 7)
        && path.windows(2).any(|p| p == [1, 0])
        && path
            .windows(2)
            .all(|p| p[0] != p[1] && (p[0] < 7 || matches!(p[1], 0 | 1 | 5)))
}

struct Catalogue {
    orders: Vec<Vec<u8>>,
    profiles: Vec<Vec<u16>>,
}
static CATALOGUES: OnceLock<Vec<Option<Catalogue>>> = OnceLock::new();
fn catalogues() -> &'static [Option<Catalogue>] {
    CATALOGUES.get_or_init(|| {
        fn enumerate(mask: u16, used: u16, path: &mut Vec<u8>, orders: &mut Vec<Vec<u8>>) {
            if used == mask {
                if valid(path, 9, 9) {
                    orders.push(path.clone());
                }
                return;
            }
            for next in 0u8..9 {
                if mask & (1 << next) == 0 || used & (1 << next) != 0 {
                    continue;
                }
                if path.last().is_some_and(|last| *last >= 7) && !matches!(next, 0 | 1 | 5) {
                    continue;
                }
                path.push(next);
                enumerate(mask, used | (1 << next), path, orders);
                path.pop();
            }
        }
        (0u16..=ALL)
            .map(|mask| {
                if mask & CORE != CORE || mask.count_ones() < 7 {
                    return None;
                }
                let mut orders = Vec::new();
                enumerate(mask, 0, &mut Vec::new(), &mut orders);
                let mut profiles = Vec::with_capacity(80);
                for before in 0u8..8 {
                    for after in 0u8..10 {
                        let indexes: Vec<u16> = orders
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| valid(p, if before == 7 { 9 } else { before }, after))
                            .map(|(i, _)| u16::try_from(i).expect("public catalogue < u16::MAX"))
                            .collect();
                        assert_ne!(indexes.len(), 0, "missing compatible order");
                        profiles.push(indexes);
                    }
                }
                Some(Catalogue { orders, profiles })
            })
            .collect()
    })
}

fn draw<F: FnMut(usize) -> Result<usize>>(next: &mut F, bound: usize) -> Result<usize> {
    let rank = next(bound)?;
    if rank >= bound {
        return Err(Error::InvalidArgument("invalid schedule draw"));
    }
    Ok(rank)
}

/// Uniform individual draws, not uniform complete calendars. Variable work and
/// secret-dependent selection are not constant-time. All cached data is public.
pub(crate) fn derive<F: FnMut(usize) -> Result<usize>>(
    mut next: F,
    previous: Option<AlgoName>,
    following: Option<AlgoName>,
    work: &CipherWork,
    target_count: usize,
    required_mask: u16,
) -> Result<Vec<AlgoName>> {
    let before = previous.map_or(9, |name| name as u8);
    let after = following.map_or(9, |name| name as u8);
    if matches!(before, 7 | 8) {
        return Err(Error::InvalidArgument("invalid schedule boundary"));
    }
    if !(MIN_STEPS_PER_LANE_ROUND..=MAX_STEPS_PER_LANE_ROUND).contains(&target_count)
        || !PAIRS.iter().any(|p| CORE | p == required_mask)
    {
        return Err(Error::InvalidArgument("invalid schedule dimensions"));
    }
    work.visit(MAX_VISITS)?;
    let mut mask = if target_count >= 9 {
        ALL
    } else {
        required_mask
    };
    if target_count == 8 {
        let missing: Vec<u8> = MOVEMENTS
            .iter()
            .copied()
            .filter(|i| mask & (1 << i) == 0)
            .collect();
        mask |= 1 << missing[draw(&mut next, missing.len())?];
    }
    let catalogue = catalogues()[usize::from(mask)]
        .as_ref()
        .expect("valid public subset");
    let profile = &catalogue.profiles
        [usize::from(if before == 9 { 7 } else { before }) * 10 + usize::from(after)];
    // Reserve before copying the secret-selected order. Growing a Vec could
    // otherwise release an old allocation before Zeroizing gets to erase it.
    let mut path = zeroize::Zeroizing::new(Vec::with_capacity(MAX_STEPS_PER_LANE_ROUND));
    path.extend_from_slice(
        &catalogue.orders[usize::from(profile[draw(&mut next, profile.len())?])],
    );
    let mut repeated = 0u16;
    while path.len() < target_count {
        let mut candidates = zeroize::Zeroizing::new(Vec::with_capacity(
            AlgoName::ALL.len() * (MAX_STEPS_PER_LANE_ROUND + 1),
        ));
        for family in 0u8..9 {
            if repeated & (1 << family) != 0 {
                continue;
            }
            for gap in 0..=path.len() {
                path.insert(gap, family);
                if valid(&path, before, after) {
                    candidates.push(usize::from(family) * 16 + gap);
                }
                path.remove(gap);
            }
        }
        if candidates.is_empty() {
            return Err(Error::Crypto("invalid schedule extension"));
        }
        let choice = candidates[draw(&mut next, candidates.len())?];
        let family = u8::try_from(choice >> 4).expect("family < 9");
        path.insert(choice & 15, family);
        repeated |= 1 << family;
    }
    Ok(path
        .iter()
        .map(|i| AlgoName::ALL[usize::from(*i)])
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subsets_boundaries_lengths_and_extensions() {
        for pair in 0..6 {
            for round in 0..2 {
                let mask = coverage_mask(pair, round).unwrap();
                assert_eq!(mask | coverage_mask(pair, round + 1).unwrap(), ALL);
                for count in 7..=13 {
                    for before in 0..8 {
                        for after in 0..10 {
                            for sample in 0u32..16 {
                                let previous = (before < 7).then(|| AlgoName::ALL[before]);
                                let following = (after < 9).then(|| AlgoName::ALL[after]);
                                let mut state = sample + 1;
                                let names = derive(
                                    |bound| {
                                        state = state
                                            .wrapping_mul(1_664_525)
                                            .wrapping_add(1_013_904_223);
                                        Ok(usize::try_from(state).unwrap() % bound)
                                    },
                                    previous,
                                    following,
                                    &CipherWork::default(),
                                    count,
                                    mask,
                                )
                                .unwrap();
                                let ids: Vec<u8> = names.iter().map(|n| *n as u8).collect();
                                assert!(valid(
                                    &ids,
                                    previous.map_or(9, |v| v as u8),
                                    following.map_or(9, |v| v as u8)
                                ));
                                assert_eq!(ids.len(), count);
                                for i in 0..9 {
                                    let occurrences =
                                        ids.iter().filter(|v| usize::from(**v) == i).count();
                                    assert!(occurrences <= 2);
                                    if (if count >= 9 { ALL } else { mask }) & (1 << i) != 0 {
                                        assert!(occurrences >= 1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn invalid_requests_fail_closed() {
        let work = CipherWork::default();
        let mask = coverage_mask(0, 0).unwrap();
        assert!(derive(Ok, None, None, &work, 7, mask).is_err());
        assert!(
            derive(
                |_| Ok(0),
                Some(AlgoName::DiagonalUpLeft),
                None,
                &work,
                7,
                mask
            )
            .is_err()
        );
        for count in [0, 6, 14, usize::MAX] {
            assert!(derive(|_| Ok(0), None, None, &work, count, mask).is_err());
        }
        assert!(derive(|_| Ok(0), None, None, &work, 7, CORE).is_err());
        let work = CipherWork::default();
        work.visit(usize::try_from(crate::work::MAX_WORK_ITERATIONS).unwrap())
            .unwrap();
        assert!(matches!(
            derive(|_| Ok(0), None, None, &work, 7, mask),
            Err(Error::Limit(_))
        ));
    }
}
