//! Exact ordinary o200k counts for the local estimator. build.rs packs the
//! read-only vocabulary so no process-local token maps need to be populated.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::LazyLock;

static TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/o200k.bin"));
static PATTERN: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| fancy_regex::Regex::new(env!("O200K_PATTERN")).unwrap());

fn rank(token: &[u8]) -> Option<u32> {
    let (&first, suffix) = token.split_first()?;
    if suffix.len() >= 128 {
        return None;
    }
    let index = (suffix.len() * 256 + usize::from(first)) * 4;
    let offset = |at: usize| u32::from_le_bytes(TABLE[at..at + 4].try_into().unwrap()) as usize;
    let bucket = &TABLE[offset(index)..offset(index + 4)];
    let stride = suffix.len() + 3;
    let (mut lo, mut hi) = (0, bucket.len() / stride);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let item = &bucket[mid * stride..][..stride];
        let (key, value) = item.split_at(suffix.len());
        match key.cmp(suffix) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                return Some(u32::from_le_bytes([value[0], value[1], value[2], 0]))
            }
        }
    }
    None
}

#[derive(Default)]
struct Pairs {
    // Boundaries are byte offsets into one chunk of at most 1024 bytes.
    links: Vec<(u16, u16)>,
    queue: BinaryHeap<Reverse<(u32, u16, u16, u16)>>,
}

impl Pairs {
    fn offer(&mut self, bytes: &[u8], left: u16) {
        let mid = self.links[left as usize].1;
        if (mid as usize) < bytes.len() {
            let end = self.links[mid as usize].1;
            if let Some(priority) = rank(&bytes[left as usize..end as usize]) {
                self.queue.push(Reverse((priority, left, mid, end)));
            }
        }
    }

    fn count(&mut self, bytes: &[u8]) -> usize {
        if bytes.len() <= 1 || rank(bytes).is_some() {
            return 1;
        }
        let n = bytes.len() as u16;
        self.links.clear();
        self.links
            .extend((0..=n).map(|i| (i.saturating_sub(1), i + 1)));
        for i in 0..n - 1 {
            self.offer(bytes, i);
        }
        // Lowest rank first, with equal ranks merged from the left. Ignore
        // stale neighbours after any overlapping merge.
        let mut count = bytes.len();
        while let Some(Reverse((_, left, mid, end))) = self.queue.pop() {
            if self.links[left as usize].1 != mid || self.links[mid as usize].1 != end {
                continue;
            }
            self.links[left as usize].1 = end;
            self.links[mid as usize].1 = u16::MAX;
            self.links[end as usize].0 = left;
            count -= 1;
            if left > 0 {
                self.offer(bytes, self.links[left as usize].0);
            }
            self.offer(bytes, left);
        }
        count
    }
}

pub(super) fn text_tokens(mut text: &str) -> usize {
    let mut pairs = Pairs::default();
    // Exact matches within this call only. Borrowing pieces avoids copying
    // user text or retaining it after the estimate finishes.
    let mut cache = [(&[][..], 0usize); 128];
    let mut total = 0;
    let mut previous = ("", 0);
    while !text.is_empty() {
        let mut end = text.len().min(1024);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let chunk = &text[..end];
        if chunk != previous.0 {
            let count = PATTERN
                .find_iter(chunk)
                .map(|m| {
                    let bytes = m.expect("o200k pattern").as_str().as_bytes();
                    if bytes.len() <= 1 {
                        return 1;
                    }
                    let key =
                        bytes.len() * 31 + bytes[1] as usize * 17 + bytes[bytes.len() - 1] as usize;
                    let slot = &mut cache[key % 128];
                    if slot.0 != bytes {
                        *slot = (bytes, pairs.count(bytes));
                    }
                    slot.1
                })
                .sum::<usize>();
            previous = (chunk, count);
        }
        total += previous.1;
        text = &text[end..];
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ordinary_rank_matches_the_pinned_vocabulary() {
        let reference = tiktoken_rs::o200k_base_singleton();
        for id in 0..199_998 {
            assert_eq!(rank(&reference.decode_bytes(&[id]).unwrap()), Some(id));
        }
        assert!(rank(&[]).is_none());
        assert!(rank(&[0; 129]).is_none());
    }

    #[test]
    fn counts_match_reference_on_unicode_repetition_and_chunk_boundaries() {
        let reference = tiktoken_rs::o200k_base_singleton();
        let check = |mut input: &str| {
            let result = text_tokens(input);
            let mut expected = 0;
            while !input.is_empty() {
                let mut end = input.len().min(1024);
                while !input.is_char_boundary(end) {
                    end -= 1;
                }
                expected += reference.count_ordinary(&input[..end]);
                input = &input[end..];
            }
            assert_eq!(result, expected);
        };
        for text in [
            "",
            "Hello, world! We're #1!\r\n",
            "😁\u{200d}中文 العربية हिन्दी 한국어",
            "a\u{301}ב",
            "<|endoftext|>",
        ] {
            check(text);
            check(&text.repeat(129));
        }
        for text in ["q", " ", "abcabc", "\n", "大", "🧪"] {
            check(&text.repeat(1025));
        }
        use rand::{Rng, SeedableRng};
        let mut random = rand::rngs::StdRng::seed_from_u64(17);
        let alphabet: Vec<_> = "ababABzx\t\r\n   北京𠮷Σπ८ैçΩ-+#!🤔🏽\u{200d}09"
            .chars()
            .collect();
        for len in [4, 16, 64, 255, 1022, 1023, 1024, 1025, 2049] {
            for _ in 0..10 {
                let text: String = (0..len)
                    .map(|_| alphabet[random.gen_range(0..alphabet.len())])
                    .collect();
                check(&text);
            }
        }
    }
}
