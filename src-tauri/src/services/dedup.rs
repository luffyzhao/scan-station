//! 识别文本去重：同一 Track 上相同内容在 1 秒窗口内不重复上报。

use super::roi_decoder::DecodedBarcode;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const DUPLICATE_INTERVAL: Duration = Duration::from_secs(1);

/// 按 Track id + 文本 + 格式去重：不同 Track 上的相同内容互不压制。
#[derive(Default)]
pub struct TextDeduplicator {
    recent: HashMap<(u64, String, String), Instant>,
}

impl TextDeduplicator {
    pub fn is_duplicate(&mut self, track_id: u64, decoded: &DecodedBarcode, now: Instant) -> bool {
        let key = (track_id, decoded.text.clone(), decoded.format.clone());
        let duplicate = self
            .recent
            .get(&key)
            .is_some_and(|last| now.duration_since(*last) < DUPLICATE_INTERVAL);
        self.recent.insert(key, now);
        duplicate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_is_scoped_per_track() {
        let decoded = DecodedBarcode {
            text: "ABC123".into(),
            format: "QRCode".into(),
            bounds: None,
        };
        let start = Instant::now();
        let mut deduplicator = TextDeduplicator::default();
        assert!(!deduplicator.is_duplicate(1, &decoded, start));
        assert!(deduplicator.is_duplicate(1, &decoded, start + Duration::from_millis(10)));
        // 相同文本在另一个 Track 上不算重复，避免两个相同码互相压制。
        assert!(!deduplicator.is_duplicate(2, &decoded, start + Duration::from_millis(20)));
        assert!(!deduplicator.is_duplicate(1, &decoded, start + Duration::from_secs(2)));
    }
}
