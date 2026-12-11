use super::types::RgbFrame;
use image::GrayImage;
use image::imageops::{FilterType, resize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use zedbar::{DecoderConfig, Image as ZedbarImage, Scanner, SymbolType};

/// 冷启动 ROI 外扩比例（检测框四周）。
pub const COLD_PADDING_RATIO: f32 = 0.15;
/// 解码失败一次后 ROI 外扩比例。
pub const RETRY_PADDING_RATIO: f32 = 0.30;
/// 解码成功后基于 zedbar bounds 的纵向收紧比例。
pub const TIGHT_MARGIN_RATIO: f32 = 0.04;
/// 一维码左右静区（quiet zone）比例下限：横向留白不足会导致无法解码。
pub const QUIET_ZONE_RATIO: f32 = 0.10;
/// 自适应横向放大目标：ROI 宽度达到 120px 以上不再放大，120 以下放大到 120px 以上。
const MIN_DECODE_WIDTH: u32 = 120;
/// 最大放大倍数。
const MAX_SCALE: u32 = 4;
/// 模糊判定阈值：ROI 灰度水平梯度均值低于该值视为糊帧，跳过无意义的放大重试。
const BLUR_GRADIENT_THRESHOLD: f32 = 3.0;
const DUPLICATE_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedBarcode {
    pub text: String,
    pub format: String,
    /// 码体在原图中的边界（xyxy），依赖 zedbar position_tracking。
    pub bounds: Option<[f32; 4]>,
}

/// 单 ROI 解码器：在 worker 生命周期内复用同一个 zedbar Scanner，
/// 只启用模型类别对应的码制，开启位置跟踪与未解码区域重试。
pub struct RoiDecoder {
    scanner: Scanner,
    /// 开发调试：识别成功的 ROI 灰度图保存目录；None = 不保存。
    debug_dir: Option<PathBuf>,
    debug_seq: u64,
}

/// 调试图像保存目录：环境变量 WORKSTATION_DEBUG_DIR 指定路径（置空则强制关闭）；
/// 未设置时 debug 构建默认保存到 target/debug-decodes/（不能放 src-tauri 根目录下：
/// tauri dev 的文件监视器会把每张新图当成代码变更触发重编译），release 构建默认关闭。
fn debug_dir_from_env() -> Option<PathBuf> {
    let dir = match std::env::var("WORKSTATION_DEBUG_DIR") {
        Ok(dir) if dir.is_empty() => return None,
        Ok(dir) => PathBuf::from(dir),
        Err(_) if cfg!(debug_assertions) => PathBuf::from("target/debug-decodes"),
        Err(_) => return None,
    };
    // 监听启动时就建好目录并打印绝对路径：让"保存到哪"在终端可观测，
    // 避免惰性创建导致用户分不清"没触发保存"和"存到了别处"。
    match std::fs::create_dir_all(&dir) {
        Ok(()) => {
            let absolute = std::env::current_dir()
                .map(|cwd| cwd.join(&dir))
                .unwrap_or_else(|_| dir.clone());
            eprintln!("条码调试图像保存目录：{}", absolute.display());
            Some(dir)
        }
        Err(error) => {
            eprintln!("创建调试图像目录 {} 失败：{error}", dir.display());
            None
        }
    }
}

/// 全部已编译的一维码制：二维码（QR / SQ Code）整体关闭，
/// 类别名无法映射时也回退到这份清单，不会启用二维解码。
const LINEAR_SYMBOLS: [SymbolType; 9] = [
    SymbolType::Ean13,
    SymbolType::Ean8,
    SymbolType::I25,
    SymbolType::Databar,
    SymbolType::DatabarExp,
    SymbolType::Codabar,
    SymbolType::Code39,
    SymbolType::Code93,
    SymbolType::Code128,
];

fn config_with(symbols: &[SymbolType]) -> DecoderConfig {
    let mut config = DecoderConfig::new();
    for &sym in symbols {
        config = config.enable_type(sym);
    }
    config.position_tracking(true).retry_undecoded_regions(true)
}

/// 解码失败：tag 是调试图文件名用的 ASCII 标签，message 展示在 UI。
struct DecodeFailure {
    tag: &'static str,
    message: String,
}

impl DecodeFailure {
    fn new(tag: &'static str, message: &str) -> Self {
        Self {
            tag,
            message: message.into(),
        }
    }
}

impl RoiDecoder {
    /// 按 YOLO 模型类别名推导需要启用的码制；存在无法映射的类别名时
    /// 回退到全部一维码制（LINEAR_SYMBOLS），避免漏解。
    pub fn new(class_names: &HashMap<usize, String>) -> Self {
        let mut symbols = Vec::new();
        let mut mapped_all = !class_names.is_empty();
        for name in class_names.values() {
            let mapped = symbologies_for_class(name);
            if mapped.is_empty() {
                mapped_all = false;
                break;
            }
            for sym in mapped {
                if !symbols.contains(&sym) {
                    symbols.push(sym);
                }
            }
        }
        let config = if mapped_all {
            config_with(&symbols)
        } else {
            config_with(&LINEAR_SYMBOLS)
        };
        Self {
            scanner: Scanner::with_config(config),
            debug_dir: debug_dir_from_env(),
            debug_seq: 0,
        }
    }

    #[cfg(test)]
    pub fn for_test() -> Self {
        Self {
            scanner: Scanner::with_config(config_with(&LINEAR_SYMBOLS)),
            // 测试不落盘。
            debug_dir: None,
            debug_seq: 0,
        }
    }

    /// 解码指定 ROI（像素坐标，已夹取到帧内）。
    /// 直接从带 stride 的 RGB slice 生成 ROI 灰度图，只分配 ROI 大小；
    /// 1× 失败且非糊帧时按宽度自适应横向放大重试（一维码只需要横向分辨率）。
    /// 失败帧（糊帧/未识别）同样落盘调试图，便于排查解码失败原因。
    pub fn decode_roi(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
    ) -> Result<DecodedBarcode, String> {
        let (x, y, width, height) = roi;
        let gray = gray_roi(frame, x, y, width, height);
        match self.try_decode(&gray, width, height, [x as f32, y as f32]) {
            Ok(decoded) => Ok(decoded),
            Err(failure) => {
                self.save_debug_failure(track_id, failure.tag, &gray, width, height);
                Err(failure.message)
            }
        }
    }

    fn try_decode(
        &mut self,
        gray: &[u8],
        width: u32,
        height: u32,
        origin: [f32; 2],
    ) -> Result<DecodedBarcode, DecodeFailure> {
        if let Some(decoded) = self.scan_gray(gray, width, height) {
            return Ok(map_bounds(decoded, origin, 1.0, 1.0));
        }

        // 糊帧不做无意义放大：放大只会放大模糊，不会改变解码结果。
        if is_blurry(gray, width, height) {
            return Err(DecodeFailure::new("blurry", "画面模糊，跳过一次解码"));
        }
        // 只横着放大：条码信息全在横向条空里，纵向放大纯属浪费算力。
        let scale = adaptive_scale(width);
        if scale <= 1 {
            return Err(DecodeFailure::new("nodecode", "未识别到可解码条码"));
        }
        let Some(image) = GrayImage::from_raw(width, height, gray.to_vec()) else {
            return Err(DecodeFailure::new("badbuf", "ROI 灰度缓冲大小不匹配"));
        };
        let scaled = resize(
            &image,
            width.saturating_mul(scale),
            height,
            FilterType::CatmullRom,
        );
        let (scaled_width, scaled_height) = scaled.dimensions();
        self.scan_gray(scaled.as_raw(), scaled_width, scaled_height)
            .map(|decoded| map_bounds(decoded, origin, 1.0 / scale as f32, 1.0))
            .ok_or_else(|| DecodeFailure::new("nodecode", "未识别到可解码条码"))
    }

    /// 开发调试：把识别成功的 ROI 灰度图（解码器实际看到的画面）保存为 PNG，
    /// 仅在 debug_dir 启用时生效；文件名带自增序号，排序即时间序。
    pub(crate) fn save_debug_roi(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        decoded: &DecodedBarcode,
    ) {
        if self.debug_dir.is_none() {
            return;
        }
        let (x, y, width, height) = roi;
        let gray = gray_roi(frame, x, y, width, height);
        let text: String = decoded
            .text
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        self.write_debug_png(
            &gray,
            width,
            height,
            format!("t{track_id}_{}_{text}", decoded.format),
        );
    }

    /// 解码失败帧落盘：t{id}_FAIL-{tag}.png（糊帧/未识别等）。
    fn save_debug_failure(&mut self, track_id: u64, tag: &str, gray: &[u8], width: u32, height: u32) {
        self.write_debug_png(gray, width, height, format!("t{track_id}_FAIL-{tag}"));
    }

    fn write_debug_png(&mut self, gray: &[u8], width: u32, height: u32, name: String) {
        let Some(dir) = &self.debug_dir else {
            return;
        };
        let Some(image) = GrayImage::from_raw(width, height, gray.to_vec()) else {
            return;
        };
        let path = dir.join(format!("{:05}_{name}.png", self.debug_seq));
        self.debug_seq += 1;
        if let Err(error) = image.save(&path) {
            eprintln!("保存调试图像失败：{error}");
        }
    }

    fn scan_gray(&mut self, gray: &[u8], width: u32, height: u32) -> Option<DecodedBarcode> {
        let mut image = ZedbarImage::from_gray(gray, width, height).ok()?;
        self.scanner
            .scan(&mut image)
            .into_symbols()
            .into_iter()
            .find_map(|symbol| {
                let text = symbol.data_string()?;
                if text.is_empty() {
                    return None;
                }
                let bounds = symbol.bounds().map(|bounds| {
                    let x = bounds.x as f32;
                    let y = bounds.y as f32;
                    [x, y, x + bounds.width as f32, y + bounds.height as f32]
                });
                Some(DecodedBarcode {
                    text: text.to_string(),
                    format: format!("{:?}", symbol.symbol_type()),
                    bounds,
                })
            })
    }
}

/// 按模型类别名推导 zedbar 码制（只含一维码）；无法确定时
/// （如泛指 "barcode" 或已关闭的二维码类别）返回空，由调用方回退。
fn symbologies_for_class(name: &str) -> Vec<SymbolType> {
    let lower = name.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if compact.contains("code128") {
        return vec![SymbolType::Code128];
    }
    if compact.contains("code93") {
        return vec![SymbolType::Code93];
    }
    if compact.contains("code39") {
        return vec![SymbolType::Code39];
    }
    if compact.contains("codabar") {
        return vec![SymbolType::Codabar];
    }
    if compact.contains("i25") || compact.contains("interleaved") || compact.contains("itf") {
        return vec![SymbolType::I25];
    }
    if compact.contains("databar") {
        return vec![SymbolType::Databar, SymbolType::DatabarExp];
    }
    if compact.contains("ean13") || compact.contains("isbn") || compact.contains("upc") {
        return vec![SymbolType::Ean13];
    }
    if compact.contains("ean8") {
        return vec![SymbolType::Ean8];
    }
    if compact.contains("ean") {
        return vec![SymbolType::Ean13, SymbolType::Ean8];
    }
    Vec::new()
}

/// 从带 stride 的 RGB 帧中直接提取 ROI 灰度图（BT.601），只分配 ROI 大小。
fn gray_roi(frame: &RgbFrame, x: u32, y: u32, width: u32, height: u32) -> Vec<u8> {
    let stride = frame.width as usize * 3;
    let mut gray = Vec::with_capacity((width * height) as usize);
    for row in y..y + height {
        let base = row as usize * stride + x as usize * 3;
        for column in 0..width as usize {
            let index = base + column * 3;
            let r = frame.data[index] as u32;
            let g = frame.data[index + 1] as u32;
            let b = frame.data[index + 2] as u32;
            gray.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
        }
    }
    gray
}

/// 根据 ROI 宽度选择 1×/2×/4×，目标是把码宽抬到 120px 以上（只横向放大）。
fn adaptive_scale(width: u32) -> u32 {
    if width >= MIN_DECODE_WIDTH {
        1
    } else if width >= MIN_DECODE_WIDTH / 2 {
        2
    } else {
        MAX_SCALE
    }
}

/// 简单模糊度判断：水平灰度梯度均值过低说明画面糊或失焦。
/// 只统计中央 1/2 × 1/2 区域：ROI 上下多为背景、左右是静区，
/// 用整 ROI 平均会把清晰条码的梯度稀释成"糊帧"。
fn is_blurry(gray: &[u8], width: u32, height: u32) -> bool {
    if width < 2 || height == 0 {
        return true;
    }
    let (w, h) = (width as usize, height as usize);
    let row_start = h / 4;
    let row_end = (h * 3 / 4).max(row_start + 1);
    let col_start = w / 4;
    let col_end = (w * 3 / 4).max(col_start + 2).min(w);
    let mut total = 0u64;
    let mut count = 0u64;
    for row in row_start..row_end {
        let base = row * w;
        for column in col_start..col_end - 1 {
            let diff = gray[base + column] as i32 - gray[base + column + 1] as i32;
            total += diff.unsigned_abs() as u64;
            count += 1;
        }
    }
    count == 0 || (total as f32 / count as f32) < BLUR_GRADIENT_THRESHOLD
}

/// 把 ROI 内（可能横向放大过的）bounds 映射回原图坐标。
fn map_bounds(
    mut decoded: DecodedBarcode,
    origin: [f32; 2],
    scale_x: f32,
    scale_y: f32,
) -> DecodedBarcode {
    if let Some(bounds) = &mut decoded.bounds {
        bounds[0] = bounds[0] * scale_x + origin[0];
        bounds[1] = bounds[1] * scale_y + origin[1];
        bounds[2] = bounds[2] * scale_x + origin[0];
        bounds[3] = bounds[3] * scale_y + origin[1];
    }
    decoded
}

/// 按 Track id + 文本 + 格式去重：不同 Track 上的相同内容互不压制。
#[derive(Default)]
pub struct TextDeduplicator {
    recent: HashMap<(u64, String, String), Instant>,
}

impl TextDeduplicator {
    pub fn is_duplicate(
        &mut self,
        track_id: u64,
        decoded: &DecodedBarcode,
        now: Instant,
    ) -> bool {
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
pub(crate) mod test_util {
    use super::RgbFrame;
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
}

#[cfg(test)]
mod tests {
    use super::test_util::{frame_from_rgb, i25_frame, i25_image};
    use super::*;
    use image::RgbImage;

    #[test]
    fn decodes_generated_i25() {
        let frame = i25_frame("12345670", 2, 64);
        let mut decoder = RoiDecoder::for_test();
        let decoded = decoder
            .decode_roi(&frame, (0, 0, frame.width, frame.height), 1)
            .unwrap();
        assert_eq!(decoded.text, "12345670");
        assert_eq!(decoded.format, "I25");
        assert!(decoded.bounds.is_some());
    }

    #[test]
    fn blank_roi_returns_decode_error() {
        let frame = frame_from_rgb(RgbImage::new(64, 64));
        let mut decoder = RoiDecoder::for_test();
        assert!(decoder.decode_roi(&frame, (0, 0, 64, 64), 1).is_err());
    }

    #[test]
    fn failed_decode_saves_debug_image_when_enabled() {
        let dir = std::env::temp_dir().join(format!("ws-debug-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap(); // 目录由构造时创建，写盘时假定已存在
        // 全黑帧：梯度为 0 → 糊帧失败。
        let frame = frame_from_rgb(RgbImage::new(64, 64));
        let mut decoder = RoiDecoder::for_test();
        decoder.debug_dir = Some(dir.clone());
        assert!(decoder.decode_roi(&frame, (0, 0, 64, 64), 7).is_err());
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].contains("t7_FAIL-blurry"), "unexpected file: {}", names[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_i25_from_larger_frame_roi() {
        // 360x160 帧中把条码放在 (48,32) 起，验证 strided 提取正确。
        let mut rgb = RgbImage::from_pixel(360, 160, image::Rgb([255, 255, 255]));
        let barcode = i25_image("87654321", 2, 64);
        let barcode_width = barcode.width();
        let barcode_height = barcode.height();
        image::imageops::overlay(&mut rgb, &barcode, 48, 32);
        let frame = frame_from_rgb(rgb);
        let mut decoder = RoiDecoder::for_test();
        let decoded = decoder.decode_roi(&frame, (24, 16, 320, 128), 1).unwrap();
        assert_eq!(decoded.text, "87654321");
        let bounds = decoded.bounds.unwrap();
        assert!(bounds[0] >= 24.0 && bounds[1] >= 16.0);
        assert!(bounds[2] <= 48.0 + barcode_width as f32 + 24.0);
        assert!(bounds[3] <= 32.0 + barcode_height as f32 + 16.0);
    }

    #[test]
    fn blurry_roi_skips_upscale_retry() {
        // 全灰帧梯度为 0，判定为糊帧。
        let gray = vec![128u8; 64 * 64];
        assert!(is_blurry(&gray, 64, 64));
        // 中央高对比条纹不判定为糊，即使四周全是空白背景。
        let mut sharp_center = vec![128u8; 64 * 64];
        for row in 16..48 {
            for column in (16..48).step_by(2) {
                sharp_center[row * 64 + column] = 255;
            }
        }
        assert!(!is_blurry(&sharp_center, 64, 64));
        // 反过来：只有边缘清晰、中央平坦，仍判定为糊（不能用整 ROI 平均）。
        let mut sharp_edges = vec![128u8; 64 * 64];
        for row in 0..8 {
            for column in (0..64).step_by(2) {
                sharp_edges[row * 64 + column] = 255;
            }
        }
        assert!(is_blurry(&sharp_edges, 64, 64));
    }

    #[test]
    fn adaptive_scale_targets_120px_width() {
        assert_eq!(adaptive_scale(200), 1);
        assert_eq!(adaptive_scale(120), 1);
        assert_eq!(adaptive_scale(80), 2);
        assert_eq!(adaptive_scale(30), 4);
    }

    #[test]
    fn class_names_map_to_linear_symbologies() {
        // 二维码已关闭：QR 类别映射为空，触发一维码全量回退。
        assert!(symbologies_for_class("qr").is_empty());
        assert!(symbologies_for_class("QR Code").is_empty());
        assert_eq!(symbologies_for_class("code128"), vec![SymbolType::Code128]);
        assert_eq!(symbologies_for_class("EAN-13"), vec![SymbolType::Ean13]);
        assert!(symbologies_for_class("barcode").is_empty());
    }

    #[test]
    fn maps_scaled_bounds_back_to_the_full_frame() {
        let decoded = DecodedBarcode {
            text: "ABC123".into(),
            format: "Code128".into(),
            bounds: Some([3.0, 6.0, 15.0, 18.0]),
        };
        // 只横向放大过 4×：x 除以 4，y 不变。
        let mapped = map_bounds(decoded, [20.0, 40.0], 1.0 / 4.0, 1.0);
        assert_eq!(mapped.bounds, Some([20.75, 46.0, 23.75, 58.0]));
    }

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

#[cfg(test)]
mod scratch2 {
    use super::{RoiDecoder, gray_roi};
    use crate::monitor::types::RgbFrame;
    use image::ImageReader;
    use image::imageops::{FilterType, resize};
    use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center_no_crop};

    #[test]
    fn diagnose_1080p_frame() {
        let dir = std::path::Path::new("target/debug-decodes");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        files.sort_by_key(|e| e.file_name());
        let path = files.last().unwrap().path();
        let image = ImageReader::open(&path).unwrap().decode().unwrap().to_luma8();
        let (w, h) = image.dimensions();
        eprintln!("loaded {:?} {}x{}", path.file_name().unwrap(), w, h);
        for deg10 in (-450..=450).step_by(25) {
            let deg = deg10 as f32 / 10.0;
            let rotated = if deg == 0.0 {
                image.clone()
            } else {
                rotate_about_center_no_crop(
                    &image,
                    deg.to_radians(),
                    Interpolation::Bilinear,
                    Border::Constant(image::Luma([255])),
                )
            };
            let (rw, rh) = rotated.dimensions();
            let mut result = RoiDecoder::for_test().scan_gray(rotated.as_raw(), rw, rh);
            if result.is_none() {
                let up = resize(&rotated, rw * 2, rh * 2, FilterType::CatmullRom);
                result = RoiDecoder::for_test().scan_gray(up.as_raw(), rw * 2, rh * 2);
            }
            if let Some(d) = result {
                eprintln!("deg {deg}: OK text={} format={}", d.text, d.format);
            }
        }
        eprintln!("done");
    }
}

#[cfg(test)]
mod scratch3 {
    use image::ImageReader;
    use image::imageops::{FilterType, resize};

    #[test]
    fn zoom_bar_region() {
        let image = ImageReader::open("target/debug-decodes/00043_t1_FAIL-nodecode.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, h) = image.dimensions();
        // 中央条区裁一块放大看采样质量
        let crop = image::imageops::crop_imm(&image, w / 4, h / 4, w / 2, h / 2).to_image();
        let zoomed = resize(&crop, w, h, FilterType::Nearest);
        zoomed.save("target/debug-decodes/_zoom.png").unwrap();
        // 沿主方向取几行剖面，数暗段宽度分布
        for row_frac in [0.35f32, 0.5, 0.65] {
            let y = (h as f32 * row_frac) as usize;
            let row: Vec<u8> = (0..w as usize).map(|x| image.get_pixel(x as u32, y as u32)[0]).collect();
            let mean: u32 = row.iter().map(|&v| v as u32).sum::<u32>() / w;
            let threshold = mean as u8;
            let mut runs = Vec::new();
            let mut last = row[0] < threshold;
            let mut len = 1usize;
            for &v in &row[1..] {
                let dark = v < threshold;
                if dark == last { len += 1; } else { runs.push((last, len)); last = dark; len = 1; }
            }
            runs.push((last, len));
            let dark_runs: Vec<usize> = runs.iter().filter(|(d, _)| *d).map(|(_, l)| *l).collect();
            eprintln!("row {row_frac}: dark run widths = {dark_runs:?}");
        }
    }
}

#[cfg(test)]
mod scratch4 {
    use super::RoiDecoder;
    use image::{GrayImage, ImageReader, Luma};
    use image::imageops::{FilterType, resize};
    use imageproc::contrast::{ThresholdType, equalize_histogram, otsu_level, threshold};
    use imageproc::filter::sharpen_gaussian;
    use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center_no_crop};

    #[test]
    fn combo_bruteforce() {
        let image = ImageReader::open("target/debug-decodes/00043_t1_FAIL-nodecode.png")
            .unwrap().decode().unwrap().to_luma8();
        let eq = equalize_histogram(&image);
        let level = otsu_level(&image);
        let bin: GrayImage = threshold(&image, level, ThresholdType::Binary);
        let sharp = sharpen_gaussian(&image, 1.0, 1.5);
        let variants: Vec<(&str, GrayImage)> = vec![
            ("raw", image),
            ("equalized", eq),
            ("binary", bin),
            ("sharp", sharp),
        ];
        let mut hits = 0;
        for (name, img) in &variants {
            for deg10 in (-450..=450).step_by(25) {
                let deg = deg10 as f32 / 10.0;
                let rotated = if deg == 0.0 {
                    img.clone()
                } else {
                    rotate_about_center_no_crop(
                        img,
                        deg.to_radians(),
                        Interpolation::Bilinear,
                        Border::Constant(Luma([255])),
                    )
                };
                let (rw, rh) = rotated.dimensions();
                for scale in [1u32, 2] {
                    let (sw, sh) = (rw * scale, rh * scale);
                    let work = if scale == 1 {
                        rotated.clone()
                    } else {
                        resize(&rotated, sw, sh, FilterType::CatmullRom)
                    };
                    if let Some(d) = RoiDecoder::for_test().scan_gray(work.as_raw(), sw, sh) {
                        eprintln!("HIT {name} deg={deg} scale={scale}: text={} format={}", d.text, d.format);
                        hits += 1;
                    }
                }
            }
        }
        eprintln!("total hits: {hits}");
    }
}

#[cfg(test)]
mod scratch5 {
    use image::{GrayImage, ImageReader, Luma};
    use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center_no_crop};

    /// 沿水平方向的梯度能量（转正程度指标：条越竖直，水平梯度越大）。
    fn hgrad(img: &GrayImage) -> u64 {
        let (w, h) = img.dimensions();
        let mut total = 0u64;
        for y in 0..h {
            for x in 0..w - 1 {
                total += (img.get_pixel(x, y)[0] as i32 - img.get_pixel(x + 1, y)[0] as i32).unsigned_abs() as u64;
            }
        }
        total
    }

    #[test]
    fn extract_bar_profile() {
        let image = ImageReader::open("target/debug-decodes/00043_t1_FAIL-nodecode.png")
            .unwrap().decode().unwrap().to_luma8();
        // 1) 细扫角度找最大水平梯度（条完全竖直时最大）
        let mut best_deg = 0.0f32;
        let mut best_score = 0u64;
        let mut best_img = image.clone();
        for deg10 in -900..=900 {
            let deg = deg10 as f32 / 10.0;
            if deg % 5.0 != 0.0 { continue; }
            let rotated = rotate_about_center_no_crop(&image, deg.to_radians(), Interpolation::Bilinear, Border::Constant(Luma([255])));
            let score = hgrad(&rotated);
            if score > best_score { best_score = score; best_deg = deg; best_img = rotated; }
        }
        eprintln!("coarse best deg={best_deg} score={best_score}");
        for deg10 in ((best_deg - 5.0) * 10.0) as i32..=((best_deg + 5.0) * 10.0) as i32 {
            let deg = deg10 as f32 / 10.0;
            let rotated = rotate_about_center_no_crop(&image, deg.to_radians(), Interpolation::Bilinear, Border::Constant(Luma([255])));
            let score = hgrad(&rotated);
            if score > best_score { best_score = score; best_deg = deg; best_img = rotated; }
        }
        eprintln!("fine best deg={best_deg}");
        let (w, h) = best_img.dimensions();
        best_img.save("target/debug-decodes/_deskewed.png").unwrap();
        // 2) 在竖直方向找条带（暗像素最多的行区间），取中位行做剖面
        let row_darkness: Vec<u64> = (0..h).map(|y| {
            (0..w).map(|x| 255u64 - best_img.get_pixel(x, y)[0] as u64).sum()
        }).collect();
        let mid = (h / 2) as usize;
        let y = (mid.max(20)..(h as usize).saturating_sub(20).max(mid + 1))
            .max_by_key(|&y| row_darkness[y]).unwrap_or(mid);
        eprintln!("profile row y={y} of h={h}");
        // 3) 多取几行平均降噪，然后二值化出 run 序列
        let cols: Vec<u32> = (0..w).map(|x| {
            let mut acc = 0u32;
            for dy in -2i32..=2 {
                let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as u32;
                acc += best_img.get_pixel(x, yy)[0] as u32;
            }
            acc / 5
        }).collect();
        // 自适应阈值：剖面中位数
        let mut sorted = cols.clone();
        sorted.sort();
        let thr = sorted[sorted.len() / 2];
        let mut runs: Vec<(bool, u32)> = Vec::new();
        let mut cur_dark = cols[0] < thr;
        let mut len = 1u32;
        for &v in &cols[1..] {
            let dark = v < thr;
            if dark == cur_dark { len += 1; } else { runs.push((cur_dark, len)); cur_dark = dark; len = 1; }
        }
        runs.push((cur_dark, len));
        let s: String = runs.iter().map(|(d, l)| format!("{}{} ", if *d { "B" } else { "W" }, l)).collect();
        eprintln!("runs: {s}");
    }
}

#[cfg(test)]
mod scratch6 {
    use super::RoiDecoder;
    use image::ImageReader;

    #[test]
    fn decode_deskewed() {
        let img = ImageReader::open("target/debug-decodes/_deskewed.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, h) = img.dimensions();
        let r = RoiDecoder::for_test().scan_gray(img.as_raw(), w, h);
        eprintln!("deskewed decode: {r:?}");
    }
}

#[cfg(test)]
mod scratch7 {
    use super::RoiDecoder;
    use image::{GrayImage, ImageReader};

    #[test]
    fn profile_and_crop_decode() {
        let img = ImageReader::open("target/debug-decodes/_deskewed.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, h) = img.dimensions();
        eprintln!("deskewed {}x{}", w, h);
        // 目测条带：y 280..390, x 160..540；按行暗度自动定位条带
        let dark_per_row: Vec<u64> = (0..h).map(|y| {
            (150..550u32).map(|x| 255u64 - img.get_pixel(x, y)[0] as u64).sum()
        }).collect();
        let mut best_y = 0usize;
        let mut best_v = 0u64;
        for y in 200..450usize {
            let v: u64 = dark_per_row[y.saturating_sub(2)..=(y + 2).min(h as usize - 1)].iter().sum();
            if v > best_v { best_v = v; best_y = y; }
        }
        eprintln!("bar band row ~{best_y}");
        // 剖面：条带内 5 行平均
        let cols: Vec<u32> = (0..w).map(|x| {
            let mut acc = 0u32;
            for dy in -2i32..=2 {
                let y = (best_y as i32 + dy).clamp(0, h as i32 - 1) as u32;
                acc += img.get_pixel(x, y)[0] as u32;
            }
            acc / 5
        }).collect();
        let mut sorted = cols.clone();
        sorted.sort();
        let thr = (sorted[sorted.len() / 3]) as i32; // 条码区偏白，取 1/3 分位
        let mut runs: Vec<(bool, u32)> = Vec::new();
        let mut cur = cols[0] < thr as u32;
        let mut len = 1u32;
        for &v in &cols[1..] {
            let d = v < thr as u32;
            if d == cur { len += 1; } else { runs.push((cur, len)); cur = d; len = 1; }
        }
        runs.push((cur, len));
        let s: String = runs.iter().map(|(d, l)| format!("{}{}", if *d { "B" } else { "W" }, l)).collect::<Vec<_>>().join(" ");
        eprintln!("runs: {s}");
        // 裁条带（含上下静区）后解码
        let crop = image::imageops::crop_imm(&img, 120, 250, 460, 160).to_image();
        crop.save("target/debug-decodes/_band.png").unwrap();
        let (cw, ch) = crop.dimensions();
        let r = RoiDecoder::for_test().scan_gray(crop.as_raw(), cw, ch);
        eprintln!("band decode: {:?}", r.map(|d| (d.text, d.format)));
        let _: GrayImage = img;
    }
}

#[cfg(test)]
mod scratch8 {
    use super::RoiDecoder;
    use image::{GrayImage, ImageReader};
    use image::imageops::{FilterType, resize};
    use imageproc::contrast::{ThresholdType, otsu_level, threshold};
    use imageproc::filter::sharpen_gaussian;

    #[test]
    fn band_analysis() {
        let band = ImageReader::open("target/debug-decodes/_band.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, h) = band.dimensions();
        eprintln!("band {}x{}", w, h);
        // 多行剖面，找量化质量最好的一行
        for y in (50..120u32).step_by(5) {
            let cols: Vec<u32> = (0..w).map(|x| band.get_pixel(x, y)[0] as u32).collect();
            let mut sorted = cols.clone();
            sorted.sort();
            let lo = sorted[sorted.len() / 4] as i32;
            let hi = sorted[sorted.len() * 3 / 4] as i32;
            let thr = ((lo + hi) / 2) as u32;
            let mut runs: Vec<(bool, u32)> = Vec::new();
            let mut cur = cols[0] < thr;
            let mut len = 1u32;
            for &v in &cols[1..] {
                let d = v < thr;
                if d == cur { len += 1; } else { runs.push((cur, len)); cur = d; len = 1; }
            }
            runs.push((cur, len));
            // 只保留条码段（连续小 run 的最长区间）
            let s: String = runs.iter().map(|(d, l)| format!("{}{}", if *d { "B" } else { "W" }, l)).collect::<Vec<_>>().join(" ");
            eprintln!("y={y}: {s}");
        }
        // 解码尝试：原带 / 锐化 / 二值化，各配 1x/2x/3x
        let level = otsu_level(&band);
        let variants: Vec<(&str, GrayImage)> = vec![
            ("raw", band.clone()),
            ("sharp", sharpen_gaussian(&band, 1.0, 2.0)),
            ("sharp2", sharpen_gaussian(&band, 0.6, 3.0)),
            ("bin", threshold(&band, level, ThresholdType::Binary)),
        ];
        for (name, img) in &variants {
            for scale in [1u32, 2, 3] {
                let (sw, sh) = (w * scale, h * scale);
                let work = if scale == 1 { img.clone() } else { resize(img, sw, sh, FilterType::CatmullRom) };
                if let Some(d) = RoiDecoder::for_test().scan_gray(work.as_raw(), sw, sh) {
                    eprintln!("HIT {name} x{scale}: {} {}", d.text, d.format);
                }
            }
        }
        eprintln!("done");
    }
}

#[cfg(test)]
mod scratch9 {
    use image::ImageReader;

    #[test]
    fn blob_waveform() {
        let band = ImageReader::open("target/debug-decodes/_band.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, _h) = band.dimensions();
        // y=85 剖面原始灰度值：W60 之后码区从 x≈60 开始
        let y = 85u32;
        let vals: Vec<u32> = (0..w).map(|x| band.get_pixel(x, y)[0] as u32).collect();
        // B47 黑块大概在 runs 中部；打印 x=200..320 的原始灰度
        let s: String = (200..330).map(|x| format!("{:3}", vals[x])).collect::<Vec<_>>().join(" ");
        eprintln!("x200..330: {s}");
        let s2: String = (60..200).map(|x| format!("{:3}", vals[x])).collect::<Vec<_>>().join(" ");
        eprintln!("x60..200: {s2}");
    }
}

#[cfg(test)]
mod scratch10 {
    use super::RoiDecoder;
    use image::ImageReader;
    use image::imageops::{FilterType, resize};
    use imageproc::contrast::{ThresholdType, adaptive_threshold, otsu_level, threshold};
    use imageproc::filter::gaussian_blur_f32;

    #[test]
    fn flatfield_decode() {
        let band = ImageReader::open("target/debug-decodes/_band.png")
            .unwrap().decode().unwrap().to_luma8();
        let (w, h) = band.dimensions();
        // 平场校正：I' = I - blur(I) + 128，去掉慢变光照、提升局部对比
        let bg = gaussian_blur_f32(&band, 8.0);
        let mut flat = band.clone();
        for (p, b) in flat.pixels_mut().zip(bg.pixels()) {
            let v = p[0] as i32 - b[0] as i32 + 128;
            p[0] = v.clamp(0, 255) as u8;
        }
        flat.save("target/debug-decodes/_flat.png").unwrap();
        let at = adaptive_threshold(&band, 6, 5);
        at.save("target/debug-decodes/_at.png").unwrap();
        // 对整幅转正图也做平场，避免条带裁剪的运气成分
        let full = ImageReader::open("target/debug-decodes/_deskewed.png")
            .unwrap().decode().unwrap().to_luma8();
        let fbg = gaussian_blur_f32(&full, 8.0);
        let mut fflat = full.clone();
        for (p, b) in fflat.pixels_mut().zip(fbg.pixels()) {
            let v = p[0] as i32 - b[0] as i32 + 128;
            p[0] = v.clamp(0, 255) as u8;
        }
        let variants: Vec<(&str, _)> = vec![
            ("band-flat", flat.clone()),
            ("band-adaptiveth", at),
            ("full-flat", fflat),
        ];
        for (name, img) in &variants {
            let (iw, ih) = img.dimensions();
            for scale in [1u32, 2] {
                let (sw, sh) = (iw * scale, ih * scale);
                let work = if scale == 1 { img.clone() } else { resize(img, sw, sh, FilterType::CatmullRom) };
                if let Some(d) = RoiDecoder::for_test().scan_gray(work.as_raw(), sw, sh) {
                    eprintln!("HIT {name} x{scale}: text={} format={}", d.text, d.format);
                }
            }
        }
        // 平场后再二值化
        let lv = otsu_level(&flat);
        let bf = threshold(&flat, lv, ThresholdType::Binary);
        if let Some(d) = RoiDecoder::for_test().scan_gray(bf.as_raw(), w, h) {
            eprintln!("HIT band-flat-bin: text={} format={}", d.text, d.format);
        }
        eprintln!("done");
    }
}
