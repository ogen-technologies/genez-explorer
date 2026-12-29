//! Suite 0x0309: bounded, independently derived composition, order and gaps.
//! Private child of symmetric; the WASM and JNI targets reuse this exact code.
use super::{SlotsStream, multi_lane_kdf};
use crate::primitives::{MAX_INPUT_LEN, u64le};
use crate::work::CipherWork;
use crate::{Error, Result};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const MATERIAL_BYTES: usize = 32;
const MIN_CHUNKS: usize = 8;
const MAX_CHUNKS: usize = 16;
const MAX_CHUNK_BYTES: usize = 8;
const MAX_DRAWS: usize = 32;

// W[bytes][chunks], public and computed at compile time. Maximum 292695291.
const W: [[u32; MAX_CHUNKS + 1]; MATERIAL_BYTES + 1] = {
    let mut table = [[0; MAX_CHUNKS + 1]; MATERIAL_BYTES + 1];
    table[0][0] = 1;
    let mut n = 1;
    while n <= MATERIAL_BYTES {
        let mut r = 1;
        while r <= MAX_CHUNKS {
            let mut s = 1;
            while s <= MAX_CHUNK_BYTES && s <= n {
                table[n][r] += table[n - s][r - 1];
                s += 1;
            }
            r += 1;
        }
        n += 1;
    }
    table
};

trait Words {
    fn word(&mut self) -> Result<u64>;
}
impl Words for SlotsStream<'_> {
    fn word(&mut self) -> Result<u64> {
        self.next_u64()
    }
}

fn below(stream: &mut impl Words, bound: usize, work: &CipherWork) -> Result<usize> {
    if bound == 0 {
        return Err(Error::InvalidArgument("invalid layout bound"));
    }
    // Transcript contract: deterministic choices consume no stream bytes.
    if bound == 1 {
        return Ok(0);
    }
    let bound = bound as u128;
    let limit = (1u128 << 64) / bound * bound;
    for _ in 0..MAX_DRAWS {
        work.visit(1)?;
        let value = u128::from(stream.word()?);
        if value < limit {
            return Ok((value % bound) as usize);
        }
    }
    Err(Error::Limit("requested cipher work exceeds safety limit"))
}

#[derive(Default, Zeroize, ZeroizeOnDrop)]
struct LayoutPlan {
    count: usize,
    sizes: [usize; MAX_CHUNKS],
    offsets: [usize; MAX_CHUNKS],
    order: [usize; MAX_CHUNKS],
    gaps: [usize; MAX_CHUNKS],
}

impl LayoutPlan {
    fn compose(
        &mut self,
        stream: &mut impl Words,
        payload_length: usize,
        work: &CipherWork,
    ) -> Result<()> {
        self.count = MIN_CHUNKS + below(stream, MAX_CHUNKS - MIN_CHUNKS + 1, work)?;
        if payload_length + 1 < self.count {
            return Err(Error::InvalidArgument("insufficient layout capacity"));
        }
        let mut left = MATERIAL_BYTES;
        for i in 0..self.count {
            let remaining = self.count - i;
            let mut choice = below(stream, W[left][remaining] as usize, work)?;
            for size in 1..=left.min(MAX_CHUNK_BYTES) {
                work.visit(1)?;
                let completions = W[left - size][remaining - 1] as usize;
                if choice < completions {
                    self.sizes[i] = size;
                    self.offsets[i] = MATERIAL_BYTES - left;
                    left -= size;
                    break;
                }
                choice -= completions;
            }
        }
        if left != 0 {
            return Err(Error::Crypto("invalid layout composition"));
        }
        Ok(())
    }

    fn permute(&mut self, stream: &mut impl Words, work: &CipherWork) -> Result<()> {
        for _ in 0..MAX_DRAWS {
            for i in 0..self.count {
                self.order[i] = i;
            }
            for i in (1..self.count).rev() {
                self.order.swap(i, below(stream, i + 1, work)?);
            }
            work.visit(self.count)?;
            if self.order[..self.count]
                .iter()
                .enumerate()
                .any(|(i, &value)| value != i)
            {
                return Ok(());
            }
        }
        Err(Error::Limit("requested cipher work exceeds safety limit"))
    }

    fn place(
        &mut self,
        stream: &mut impl Words,
        payload_length: usize,
        work: &CipherWork,
    ) -> Result<()> {
        let gaps = payload_length + 1;
        for i in 0..self.count {
            let j = gaps - self.count + i;
            let candidate = below(stream, j + 1, work)?;
            work.visit(i + 1)?;
            self.gaps[i] = if self.gaps[..i].contains(&candidate) {
                j
            } else {
                candidate
            };
        }
        self.gaps[..self.count].sort_unstable();
        work.visit(self.count * self.count)
    }
}

fn layout_plan(
    payload_length: usize,
    total_bytes: usize,
    label: &str,
    materials: &[&[u8]],
    lane_keys: &[&[u8]],
    work: &CipherWork,
) -> Result<LayoutPlan> {
    if total_bytes != MATERIAL_BYTES
        || payload_length > MAX_INPUT_LEN
        || !matches!(label, "IV" | "SALT")
    {
        return Err(Error::InvalidArgument("invalid layout dimensions"));
    }
    let mut plan = LayoutPlan::default();
    let payload_le = u64le(payload_length as u64);
    let total_le = u64le(total_bytes as u64);
    let mut context = materials.to_vec();
    context.extend_from_slice(&[&payload_le, &total_le]);
    {
        let seed = Zeroizing::new(multi_lane_kdf(
            32,
            &format!("slots:{label}:chunk-plan"),
            &context,
            lane_keys,
            Some(work),
        )?);
        plan.compose(
            &mut SlotsStream::new(&seed, Some(work))?,
            payload_length,
            work,
        )?;
    }
    let count_le = Zeroizing::new(u64le(plan.count as u64));
    context.push(&*count_le);
    {
        let seed = Zeroizing::new(multi_lane_kdf(
            32,
            &format!("slots:{label}:chunk-order"),
            &context,
            lane_keys,
            Some(work),
        )?);
        plan.permute(&mut SlotsStream::new(&seed, Some(work))?, work)?;
    }
    {
        let seed = Zeroizing::new(multi_lane_kdf(
            32,
            &format!("slots:{label}:anchors"),
            &context,
            lane_keys,
            Some(work),
        )?);
        plan.place(
            &mut SlotsStream::new(&seed, Some(work))?,
            payload_length,
            work,
        )?;
    }
    Ok(plan)
}

pub(super) fn embed_dispersed_chunked(
    payload: &[u8],
    bytes: &[u8],
    label: &str,
    materials: &[&[u8]],
    lane_keys: &[&[u8]],
    work: &CipherWork,
) -> Result<Vec<u8>> {
    let output_length = payload
        .len()
        .checked_add(bytes.len())
        .filter(|n| *n <= MAX_INPUT_LEN)
        .ok_or(Error::Limit("dispersed layout output too large"))?;
    let plan = layout_plan(
        payload.len(),
        bytes.len(),
        label,
        materials,
        lane_keys,
        work,
    )?;
    let mut output = Zeroizing::new(Vec::with_capacity(output_length));
    let mut read = 0;
    for i in 0..plan.count {
        let gap = plan.gaps[i];
        let index = plan.order[i];
        let offset = plan.offsets[index];
        let size = plan.sizes[index];
        work.visit(gap - read + size)?;
        output.extend_from_slice(&payload[read..gap]);
        output.extend_from_slice(&bytes[offset..offset + size]);
        read = gap;
    }
    work.visit(payload.len() - read)?;
    output.extend_from_slice(&payload[read..]);
    Ok(std::mem::take(&mut *output))
}

pub(super) fn extract_dispersed_chunked(
    payload: &[u8],
    total_bytes: usize,
    label: &str,
    materials: &[&[u8]],
    lane_keys: &[&[u8]],
    work: &CipherWork,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let rest_length = payload
        .len()
        .checked_sub(total_bytes)
        .ok_or(Error::Authentication)?;
    let plan = layout_plan(rest_length, total_bytes, label, materials, lane_keys, work)?;
    let mut extracted = Zeroizing::new(vec![0; total_bytes]);
    let mut rest = Zeroizing::new(Vec::with_capacity(rest_length));
    let mut read = 0;
    for i in 0..plan.count {
        let gap = plan.gaps[i];
        let index = plan.order[i];
        let offset = plan.offsets[index];
        let size = plan.sizes[index];
        let span = gap - rest.len();
        work.visit(span + size)?;
        rest.extend_from_slice(&payload[read..read + span]);
        read += span;
        extracted[offset..offset + size].copy_from_slice(&payload[read..read + size]);
        read += size;
    }
    work.visit(rest_length - rest.len())?;
    rest.extend_from_slice(&payload[read..]);
    Ok((std::mem::take(&mut *extracted), std::mem::take(&mut *rest)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn frozen_layouts_match_javascript_and_recover_original_order() {
        let fixtures: Value =
            serde_json::from_str(include_str!("../tests/vectors/layout-suite-0309.json")).unwrap();
        let mut counts = std::collections::BTreeSet::new();
        for f in fixtures["cases"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let payload = bytes("payload");
            let material = bytes("material");
            let label = f["label"].as_str().unwrap();
            let list = |name: &str| {
                f[name]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| hex::decode(v.as_str().unwrap()).unwrap())
                    .collect::<Vec<_>>()
            };
            let materials = list("materials");
            let keys = list("laneKeys");
            let materials = materials.iter().map(Vec::as_slice).collect::<Vec<_>>();
            let keys = keys.iter().map(Vec::as_slice).collect::<Vec<_>>();
            let work = CipherWork::default();
            let mut plan = layout_plan(payload.len(), 32, label, &materials, &keys, &work).unwrap();
            counts.insert(plan.count);
            assert!((8..=16).contains(&plan.count));
            for (name, actual) in [
                ("sizes", plan.sizes),
                ("offsets", plan.offsets),
                ("order", plan.order),
                ("gaps", plan.gaps),
            ] {
                let expected: Vec<usize> = f[name]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| usize::try_from(v.as_u64().unwrap()).unwrap())
                    .collect();
                assert_eq!(&actual[..plan.count], expected, "{}: {name}", f["id"]);
            }
            assert!(plan.sizes[..plan.count].iter().all(|s| (1..=8).contains(s)));
            assert_eq!(plan.sizes.iter().sum::<usize>(), 32);
            assert!(
                plan.order[..plan.count]
                    .iter()
                    .enumerate()
                    .any(|(i, &v)| i != v)
            );
            let mut order = plan.order[..plan.count].to_vec();
            order.sort_unstable();
            assert_eq!(order, (0..plan.count).collect::<Vec<_>>());
            assert!(plan.gaps[..plan.count].windows(2).all(|a| a[0] < a[1]));
            assert!(plan.gaps[plan.count - 1] <= payload.len());
            plan.zeroize();
            assert_eq!(plan.count, 0);
            assert_eq!(plan.order, [0; 16]);
            let body =
                embed_dispersed_chunked(&payload, &material, label, &materials, &keys, &work)
                    .unwrap();
            assert_eq!(body, bytes("body"));
            let (extracted, rest) =
                extract_dispersed_chunked(&body, 32, label, &materials, &keys, &work).unwrap();
            assert_eq!(extracted, material);
            assert_eq!(rest, payload);
        }
        assert_eq!(counts, (8..=16).collect());
        assert_eq!(W.iter().flatten().max().copied(), Some(292_695_291));
    }

    struct Constant {
        value: u64,
        draws: usize,
    }
    impl Words for Constant {
        fn word(&mut self) -> Result<u64> {
            self.draws += 1;
            Ok(self.value)
        }
    }

    #[test]
    fn rejection_bounds_and_deterministic_choices_are_frozen() {
        let work = CipherWork::default();
        let mut stream = Constant {
            value: u64::MAX,
            draws: 0,
        };
        assert_eq!(below(&mut stream, 1, &work).unwrap(), 0);
        assert_eq!(stream.draws, 0);
        assert!(matches!(below(&mut stream, 9, &work), Err(Error::Limit(_))));
        assert_eq!(stream.draws, 32);
        assert!(below(&mut stream, 0, &work).is_err());
    }

    #[test]
    fn identity_order_retries_are_bounded() {
        struct Identity(usize);
        impl Words for Identity {
            fn word(&mut self) -> Result<u64> {
                let word = 7 - self.0 % 7;
                self.0 += 1;
                Ok(word as u64)
            }
        }
        let mut plan = LayoutPlan {
            count: 8,
            ..LayoutPlan::default()
        };
        let mut stream = Identity(0);
        assert!(matches!(
            plan.permute(&mut stream, &CipherWork::default()),
            Err(Error::Limit(_))
        ));
        assert_eq!(stream.0, 32 * 7);
    }

    #[test]
    fn no_capacity_fallback_and_no_unaccounted_layout_work() {
        let materials: &[&[u8]] = &[&[1; 32], &[2; 64], &[3; 64]];
        let keys: &[&[u8]] = &[&[4; 64]];
        for (length, size) in [(0, 32), (6, 32), (128, 31), (128, 33)] {
            assert!(
                layout_plan(length, size, "IV", materials, keys, &CipherWork::default()).is_err()
            );
        }
        let work = CipherWork::default();
        work.visit(256 * 1024 * 1024).unwrap();
        assert!(matches!(
            embed_dispersed_chunked(&[5; 128], &[6; 32], "IV", materials, keys, &work),
            Err(Error::Limit(_))
        ));
        assert!(
            embed_dispersed_chunked(
                &[5; 128],
                &[6; 32],
                "IV",
                materials,
                keys,
                &CipherWork::default()
            )
            .is_ok()
        );
    }
}
