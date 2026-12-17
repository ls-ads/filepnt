//! Bounded candidate search. Membership is for review, never proof of equality.
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug)]
struct Sample {
    hash: u64,
    luma: i16,
}
impl Sample {
    fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            hash: u64::from_str_radix(v["dhash"].as_str()?, 16).ok()?,
            luma: i16::try_from(v["mean_luma"].as_i64()?).ok()?,
        })
    }
    fn informative(self) -> bool {
        (6..=58).contains(&self.hash.count_ones())
    }
    fn close(self, other: Self) -> bool {
        self.informative()
            && other.informative()
            && (self.hash ^ other.hash).count_ones() <= 3
            && self.luma.abs_diff(other.luma) <= 18
    }
}
struct Asset {
    file: i64,
    samples: Vec<Sample>,
    duration: Option<f64>,
}
impl Asset {
    fn similarity(&self, other: &Self, video: bool) -> Option<(&'static str, usize)> {
        if !video {
            return self
                .samples
                .first()?
                .close(*other.samples.first()?)
                .then_some(("similar_photo", 1));
        }
        let (a, b) = (self.duration?, other.duration?);
        if a <= 0.0 || b <= 0.0 {
            return None;
        }
        let min = self.samples.len().min(other.samples.len());
        if min < 3 {
            return None;
        }
        let mut best = 0;
        let mut aligned = 0;
        for (run, reference) in [
            (&self.samples, &other.samples),
            (&other.samples, &self.samples),
        ] {
            for skip in 0..=run.len() - 3 {
                let count = run[skip..]
                    .iter()
                    .zip(reference)
                    .filter(|(x, y)| x.close(**y))
                    .count();
                best = best.max(count);
                if skip == 0 {
                    aligned = count;
                }
            }
        }
        if aligned >= 3 && aligned * 5 >= min * 4 && (a - b).abs() <= 1.0_f64.max(a.max(b) * 0.02) {
            Some(("similar_video", aligned))
        } else if best >= 3 && best * 2 >= min {
            Some(("overlap", best))
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(crate) struct Index {
    buckets: HashMap<(bool, u8, u16), Vec<usize>>,
    assets: Vec<Asset>,
    pub(crate) capped: usize,
}

impl Index {
    pub(crate) fn add(
        &mut self,
        file: i64,
        video: bool,
        duration: Option<f64>,
        samples: &Value,
    ) -> Option<(i64, &'static str, usize)> {
        let asset = Asset {
            file,
            duration,
            samples: samples
                .as_array()?
                .iter()
                .take(12)
                .map(Sample::parse)
                .collect::<Option<Vec<_>>>()?,
        };
        // At most three changed bits leave one of four 16-bit bands untouched.
        let mut keys = BTreeSet::new();
        for s in asset.samples.iter().filter(|s| s.informative()) {
            for band in 0..4 {
                keys.insert((video, band, (s.hash >> (band * 16)) as u16));
            }
        }
        if keys.is_empty() {
            return None;
        }
        let mut candidates = BTreeSet::new();
        for k in &keys {
            if let Some(bucket) = self.buckets.get(k) {
                candidates.extend(bucket.iter().copied());
            }
        }
        let best = candidates
            .into_iter()
            .filter_map(|idx| {
                let other = &self.assets[idx];
                let (kind, votes) = asset.similarity(other, video)?;
                Some((other.file, kind, votes))
            })
            .max_by_key(|&(id, kind, n)| (kind != "overlap", n, std::cmp::Reverse(id)));
        if let Some(hit) = best {
            return Some(hit);
        }
        let mut capped = false;
        for k in keys {
            let bucket = self.buckets.entry(k).or_default();
            if bucket.len() < 64 {
                bucket.push(self.assets.len());
            } else {
                capped = true;
            }
        }
        if capped {
            self.capped += 1;
        }
        self.assets.push(asset);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn frames(hashes: &[u64]) -> Value {
        Value::Array(
            hashes
                .iter()
                .map(|h| json!({"dhash":format!("{h:016x}"),"mean_luma":120}))
                .collect(),
        )
    }
    #[test]
    fn clips_and_stills_have_disjoint_candidates() {
        let mut index = Index::default();
        let a = 0xaaaa5555aaaa5555;
        let b = 0x3333cccc3333cccc;
        let c = 0xeeee1111eeee1111;
        assert!(index.add(1, false, None, &frames(&[a])).is_none());
        assert_eq!(
            index.add(2, false, None, &frames(&[a ^ 7])),
            Some((1, "similar_photo", 1))
        );
        assert!(
            index
                .add(3, true, Some(30.0), &frames(&[a, b, c]))
                .is_none()
        );
        assert_eq!(
            index.add(4, true, Some(30.3), &frames(&[a ^ 1, b, c])),
            Some((3, "similar_video", 3))
        );
        assert_eq!(
            index.add(5, true, Some(41.0), &frames(&[b, a, b, c])),
            Some((3, "overlap", 3))
        );
        assert!(
            index
                .add(6, true, Some(30.0), &frames(&[a, 0, 0]))
                .is_none()
        );
        assert!(index.add(7, false, None, &frames(&[0])).is_none());
    }
}
