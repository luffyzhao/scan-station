//! 测试专用：合成 I25 条码图与帧。仅测试构建可见。

use crate::data::frame::RgbFrame;
use image::RgbImage;

/// ITF（Interleaved 2 of 5）数字图案：5 个元素中 2 宽 3 窄（1 = 宽）。
/// 权重 1-2-4-7-0 自校验：宽元素位置权重和即数字本身。
const I25_PATTERNS: [[u8; 5]; 10] = [
    [0, 0, 1, 1, 0], // 0
    [1, 0, 0, 0, 1], // 1
    [0, 1, 0, 0, 1], // 2
    [1, 1, 0, 0, 0], // 3
    [0, 0, 1, 0, 1], // 4
    [1, 0, 1, 0, 0], // 5
    [0, 1, 1, 0, 0], // 6
    [0, 0, 0, 1, 1], // 7
    [1, 0, 0, 1, 0], // 8
    [0, 1, 0, 1, 0], // 9
];

/// 渲染 I25 条码图（白底黑条，含左右各 10 倍窄条的静区与上下留白）。
/// digits 必须为偶数位数字：I25 把两位数字交织进一组条空。
pub(crate) fn i25_image(digits: &str, narrow: u32, bar_height: u32) -> RgbImage {
    assert!(digits.len() >= 6 && digits.len() % 2 == 0);
    assert!(digits.bytes().all(|b| b.is_ascii_digit()));
    let wide = narrow * 2 + narrow / 2; // 2.5:1 宽窄比
    let quiet = narrow * 10;
    let vpad = narrow * 4;

    // 元素序列：起始 窄条/窄空/窄条/窄空，终止 宽条/窄空/窄条。
    let mut runs: Vec<(bool, u32)> = vec![
        (true, narrow),
        (false, narrow),
        (true, narrow),
        (false, narrow),
    ];
    for pair in digits.as_bytes().chunks_exact(2) {
        let bars = I25_PATTERNS[(pair[0] - b'0') as usize];
        let spaces = I25_PATTERNS[(pair[1] - b'0') as usize];
        for index in 0..5 {
            runs.push((true, if bars[index] == 1 { wide } else { narrow }));
            runs.push((false, if spaces[index] == 1 { wide } else { narrow }));
        }
    }
    runs.extend_from_slice(&[(true, wide), (false, narrow), (true, narrow)]);

    let bars_width: u32 = runs.iter().map(|(_, w)| w).sum();
    let width = quiet * 2 + bars_width;
    let height = vpad * 2 + bar_height;
    let mut image = RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    let mut cursor = quiet;
    for (is_bar, run_width) in runs {
        if is_bar {
            for column in cursor..cursor + run_width {
                for row in vpad..vpad + bar_height {
                    image.put_pixel(column, row, image::Rgb([0, 0, 0]));
                }
            }
        }
        cursor += run_width;
    }
    image
}

pub(crate) fn frame_from_rgb(image: RgbImage) -> RgbFrame {
    let (width, height) = image.dimensions();
    RgbFrame {
        width,
        height,
        data: image.into_raw().into(),
    }
}

pub(crate) fn i25_frame(digits: &str, narrow: u32, bar_height: u32) -> RgbFrame {
    frame_from_rgb(i25_image(digits, narrow, bar_height))
}
