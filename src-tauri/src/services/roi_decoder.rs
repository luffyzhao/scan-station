use super::decode_debug::debug_dir_from_env;
use super::dedup::TextDeduplicator;
use crate::core::rectify::{RectifyInfo, RectifyOptions, rectify_with_info};
use crate::core::tracker::{Track, track_roi};
use crate::data::frame::RgbFrame;
use crate::data::upload::UploadCandidate;
use image::GrayImage;
use image::imageops::{FilterType, resize};
use imageproc::filter::gaussian_blur_f32;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;
use zedbar::{DecoderConfig, Image as ZedbarImage, Scanner, SymbolType};

/// 自适应横向放大目标：ROI 宽度达到 120px 以上不再放大，120 以下放大到 120px 以上。
const MIN_DECODE_WIDTH: u32 = 120;
/// 最大放大倍数。
const MAX_SCALE: u32 = 4;
/// 模糊判定阈值：ROI 灰度水平梯度均值低于该值视为糊帧，跳过无意义的放大/旋正重试。
const BLUR_GRADIENT_THRESHOLD: f32 = 3.0;
/// 小于该倾角（度）不做旋正：零角度时 rectify 仍会剥边/裁内容，纯属无谓损伤。
const DESKEW_MIN_ANGLE_DEG: f32 = 0.3;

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
    /// 开发调试：识别成功的灰度图保存目录；None = 不保存。
    pub(crate) debug_dir: Option<PathBuf>,
    pub(crate) debug_seq: u64,
    /// 逐 Track 的多帧平均状态：条码静止（ROI 逐帧不变）时累积灰度，
    /// 压掉热敏打印抖动与读出噪声；解码成功即清除。
    avg_states: HashMap<u64, AvgState>,
    /// 逐 Track 的静态解码缓存：ROI 像素哈希不变时直接复用上次结果，
    /// 静态条码不再每帧重跑 zedbar/放大/旋正。
    stable: HashMap<u64, StableDecode>,
}

/// 多帧平均累积窗口：集满 AVG_FRAMES 帧后产出一张平均图并重开窗口。
const AVG_FRAMES: u32 = 6;
/// 平均状态表上限：Track 频繁重建时防止无限增长（超出直接清空重建）。
const AVG_STATE_CAP: usize = 32;
/// 静态解码缓存上限：与平均状态表同量级，避免长期运行内存增长。
const STABLE_CACHE_CAP: usize = 32;

#[derive(Clone)]
struct StableDecode {
    roi: (u32, u32, u32, u32),
    hash: u64,
    decoded: DecodedBarcode,
}

struct AvgState {
    /// 累积所依据的 ROI（像素坐标）；变了说明码在动或 ROI 在收紧，重开窗口。
    roi: (u32, u32, u32, u32),
    acc: Vec<u32>,
    count: u32,
    /// 本窗口内已处理的失败帧数，用于失败调试图节流（第 1 帧必存，之后每 10 帧）。
    fails: u32,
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
            avg_states: HashMap::new(),
            stable: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub fn for_test() -> Self {
        Self {
            scanner: Scanner::with_config(config_with(&LINEAR_SYMBOLS)),
            // 测试不落盘。
            debug_dir: None,
            debug_seq: 0,
            avg_states: HashMap::new(),
            stable: HashMap::new(),
        }
    }

    /// 解码指定 ROI（像素坐标，已夹取到帧内）。
    /// 直接从带 stride 的 RGB slice 生成 ROI 灰度图，只分配 ROI 大小；
    /// 1× 失败且非糊帧时按宽度自适应横向放大重试（一维码只需要横向分辨率）。
    /// 单帧全败且条码静止（ROI 逐帧不变）时，累积 AVG_FRAMES 帧做平均降噪再试：
    /// 热敏打印抖动和读出噪声是逐帧随机的，平均能把有效信噪比提升 √N 倍。
    #[cfg(test)]
    pub fn decode_roi(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
    ) -> Result<DecodedBarcode, String> {
        self.decode_roi_with_debug_corners(frame, roi, track_id, None)
    }

    /// 与 decode_roi 使用完全相同的解码输入；四角点只决定调试图如何旋转裁剪。
    pub(crate) fn decode_roi_with_debug_corners(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        debug_corners: Option<[[f32; 2]; 4]>,
    ) -> Result<DecodedBarcode, String> {
        let (x, y, width, height) = roi;
        let origin = [x as f32, y as f32];
        let gray = gray_roi(frame, x, y, width, height);
        match self.try_decode(&gray, width, height, origin) {
            Ok(decoded) => {
                self.avg_states.remove(&track_id);
                Ok(decoded)
            }
            Err(failure) => {
                let (save_due, averaged) = self.accumulate(track_id, roi, &gray);
                if let Some(avg) = averaged {
                    // 平均后再轻糊一层：压掉残余斑点（尤其静区），否则残余噪声会被当成假条。
                    let attempt = GrayImage::from_raw(width, height, avg)
                        .map(|image| gaussian_blur_f32(&image, 0.6));
                    if let Some(attempt) = attempt {
                        match self.try_decode(attempt.as_raw(), width, height, origin) {
                            Ok(decoded) => {
                                self.avg_states.remove(&track_id);
                                return Ok(decoded);
                            }
                            // 平均帧也失败：保存原帧检测区域（OBB 则旋转裁剪）。
                            Err(_) => {
                                self.save_debug_failure(frame, roi, track_id, "avg", debug_corners);
                            }
                        }
                    }
                }
                // 原始失败帧节流落盘：第 1 帧必存，之后每 10 帧一张
                //（Track 不再因失败被删，不节流会刷爆磁盘）。
                if save_due {
                    self.save_debug_failure(frame, roi, track_id, failure.tag, debug_corners);
                }
                Err(failure.message)
            }
        }
    }

    /// ROI 像素完全未变时复用上次解码结果。静态条码不再每帧重跑
    /// zedbar 扫描、横向放大与旋正；画面一变立刻失效。
    /// 返回（解码结果，是否命中缓存）。
    pub(crate) fn decode_roi_cached(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        debug_corners: Option<[[f32; 2]; 4]>,
    ) -> Result<(DecodedBarcode, bool), String> {
        let hash = roi_hash(frame, roi);
        if let Some(cache) = self.stable.get(&track_id)
            && cache.roi == roi
            && cache.hash == hash
        {
            return Ok((cache.decoded.clone(), true));
        }
        match self.decode_roi_with_debug_corners(frame, roi, track_id, debug_corners) {
            Ok(decoded) => {
                if self.stable.len() > STABLE_CACHE_CAP {
                    self.stable.clear();
                }
                self.stable.insert(
                    track_id,
                    StableDecode {
                        roi,
                        hash,
                        decoded: decoded.clone(),
                    },
                );
                Ok((decoded, false))
            }
            Err(error) => {
                self.stable.remove(&track_id);
                Err(error)
            }
        }
    }

    /// 累积一帧到该 Track 的平均窗口；返回（是否该存原始失败图， 窗口满时的平均图）。
    /// ROI 与窗口记录不一致（码在动/ROI 收紧中）时重开窗口。
    fn accumulate(
        &mut self,
        track_id: u64,
        roi: (u32, u32, u32, u32),
        gray: &[u8],
    ) -> (bool, Option<Vec<u8>>) {
        if self.avg_states.len() > AVG_STATE_CAP {
            self.avg_states.clear();
        }
        let state = self.avg_states.entry(track_id).or_insert_with(|| AvgState {
            roi,
            acc: vec![0; gray.len()],
            count: 0,
            fails: 0,
        });
        if state.roi != roi || state.acc.len() != gray.len() {
            state.roi = roi;
            state.acc = vec![0; gray.len()];
            state.count = 0;
            state.fails = 0;
        }
        state.fails += 1;
        let save_due = state.fails == 1 || state.fails % 10 == 0;
        for (acc, &value) in state.acc.iter_mut().zip(gray) {
            *acc += value as u32;
        }
        state.count += 1;
        let averaged = if state.count >= AVG_FRAMES {
            let avg: Vec<u8> = state
                .acc
                .iter()
                .map(|&sum| (sum / state.count as u32) as u8)
                .collect();
            state.count = 0;
            state.acc.fill(0);
            Some(avg)
        } else {
            None
        };
        (save_due, averaged)
    }

    /// 用整套 rectify 流程回正 ROI：剥边框 → 投影方差估角 → 旋转扩画布 → 内容裁剪。
    /// 灰图转成 RGBA 三通道送入；倾角过小时跳过（rectify 仍会剥边/裁剪，无谓损伤）。
    /// 返回回正后的灰图与位置变换，供把 bounds 还原到原 ROI。
    fn deskew(gray: &[u8], width: u32, height: u32) -> Option<(GrayImage, RectifyInfo)> {
        let rgba = image::RgbaImage::from_fn(width, height, |x, y| {
            let value = gray[(y as usize * width as usize) + x as usize];
            image::Rgba([value, value, value, 255])
        });
        let result = rectify_with_info(&rgba, &RectifyOptions::default());
        if result.info.angle_deg.abs() < DESKEW_MIN_ANGLE_DEG {
            return None;
        }
        let (rw, rh) = result.image.dimensions();
        let out = GrayImage::from_fn(rw, rh, |x, y| {
            image::Luma([result.image.get_pixel(x, y)[0]])
        });
        Some((out, result.info))
    }

    /// 把回正图上解出的 bounds 还原到原 ROI 坐标，再映射到全帧。
    /// scale 是回正后额外横向放大的倍数（1.0 = 没放大）。
    fn map_deskewed(
        decoded: DecodedBarcode,
        info: &RectifyInfo,
        origin: [f32; 2],
        scale: f32,
    ) -> DecodedBarcode {
        let mut decoded = map_bounds(decoded, [0.0, 0.0], 1.0 / scale, 1.0);
        decoded.bounds = decoded.bounds.map(|bounds| info.map_bounds_back(bounds));
        map_bounds(decoded, origin, 1.0, 1.0)
    }

    fn try_decode(
        &mut self,
        gray: &[u8],
        width: u32,
        height: u32,
        origin: [f32; 2],
    ) -> Result<DecodedBarcode, DecodeFailure> {
        // ① 原尺寸 1× 直接扫（正条码走这条，零额外开销）。
        if let Some(decoded) = self.scan_gray(gray, width, height) {
            return Ok(map_bounds(decoded, origin, 1.0, 1.0));
        }

        let blurry = is_blurry(gray, width, height);
        let scale = if blurry { 1 } else { adaptive_scale(width) };

        // ② 只横着放大：条码信息全在横向条空里，纵向放大纯属浪费算力。
        if scale > 1 {
            if let Some(image) = GrayImage::from_raw(width, height, gray.to_vec()) {
                let scaled = resize(
                    &image,
                    width.saturating_mul(scale),
                    height,
                    FilterType::CatmullRom,
                );
                let (sw, sh) = scaled.dimensions();
                if let Some(decoded) = self.scan_gray(scaled.as_raw(), sw, sh) {
                    return Ok(map_bounds(decoded, origin, 1.0 / scale as f32, 1.0));
                }
            }
        }

        // ③ 剥边框 + 估倾角 + 回正 + 重扫：糊帧连边缘都看不清，回正只会放大噪声，跳过。
        if !blurry {
            if let Some((deskewed, info)) = Self::deskew(gray, width, height) {
                let (dw, dh) = deskewed.dimensions();
                if let Some(decoded) = self.scan_gray(deskewed.as_raw(), dw, dh) {
                    return Ok(Self::map_deskewed(decoded, &info, origin, 1.0));
                }
                // 回正后仍可能因横向分辨率不足失败，再放大一次。
                if scale > 1 {
                    let scaled = resize(
                        &deskewed,
                        dw.saturating_mul(scale),
                        dh,
                        FilterType::CatmullRom,
                    );
                    let (sw, sh) = scaled.dimensions();
                    if let Some(decoded) = self.scan_gray(scaled.as_raw(), sw, sh) {
                        return Ok(Self::map_deskewed(
                            decoded,
                            &info,
                            origin,
                            1.0 / scale as f32,
                        ));
                    }
                    return Err(DecodeFailure::new(
                        "deskew-scaled",
                        "回正放大后仍未识别到条码",
                    ));
                }
                return Err(DecodeFailure::new("deskew", "回正后仍未识别到条码"));
            }
        }

        // 全部重试失败：按原因归类。
        if blurry {
            return Err(DecodeFailure::new("blurry", "画面模糊，跳过一次解码"));
        }
        if GrayImage::from_raw(width, height, gray.to_vec()).is_none() {
            return Err(DecodeFailure::new("badbuf", "ROI 灰度缓冲大小不匹配"));
        }
        Err(DecodeFailure::new("nodecode", "未识别到可解码条码"))
    }

    fn scan_gray(&mut self, gray: &[u8], width: u32, height: u32) -> Option<DecodedBarcode> {
        let mut image = ZedbarImage::from_gray(gray, width, height).ok()?;
        let decoded = self
            .scanner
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
            });
        decoded
    }
}

/// 按模型类别名推导 zedbar 码制（只含一维码）；无法确定时
/// （如泛指 "barcode" 或已关闭的二维码类别）返回空，由调用方回退。
fn symbologies_for_class(name: &str) -> Vec<SymbolType> {
    let lower = name.to_ascii_lowercase();
    let compact: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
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

/// ROI 像素的 FNV-1a 哈希：只做一次线性扫描，比解码/放大/旋正便宜得多。
/// 用于判断静态条码的 ROI 是否逐像素未变。
fn roi_hash(frame: &RgbFrame, roi: (u32, u32, u32, u32)) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0001_0000_01b3;
    let (x, y, width, height) = roi;
    let stride = frame.width as usize * 3;
    let mut hash = FNV_OFFSET;
    for row in y..y + height {
        let base = row as usize * stride + x as usize * 3;
        for column in 0..width as usize {
            let index = base + column * 3;
            for &byte in &frame.data[index..index + 3] {
                hash ^= byte as u64;
                hash = hash.wrapping_mul(FNV_PRIME);
            }
        }
    }
    hash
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

/// 对单个 Track 做 ROI 解码并原地更新内容字段；与其它 Track 完全独立。
/// 解码只负责"读出内容"，永远不影响 Track 存亡：成功写 text/format 并按
/// bounds 收紧 ROI；失败保留 bbox 与旧文本、标记 stale，并逐级放大 ROI。
/// 返回上传候选：仅在"新解码成功"（Ok 且 !duplicate 且 !reused）时为 Some；
/// 失败、stale 保留旧文本、静态缓存复用、短窗去重命中都不是新事件，不上报。
/// source/device_name 由投递方（监听线程/扫码命令）盖章，这里不知道来源。
pub fn track_decode(
    decoder: &mut RoiDecoder,
    frame: &RgbFrame,
    track: &mut Track,
    deduplicator: &mut TextDeduplicator,
    now: Instant,
) -> Option<UploadCandidate> {
    track.age = track.age.saturating_add(1);
    let roi = track_roi(track, frame.width, frame.height);
    let decode_started = Instant::now();
    let mut candidate = None;
    match decoder.decode_roi_cached(frame, roi, track.id, track.detection.corners) {
        Ok((decoded, reused)) => {
            track.fail_streak = 0;
            track.roi_level = 0;
            // 一维码信任 zedbar bounds：直接收紧 ROI，不做二维码残留的
            // 面积突变/2D IoU 审核（扁长码与 YOLO 框形状差异大，必被误杀）。
            // bounds 只进 tight_bounds 驱动 ROI，不回写对外 bbox（位置归 YOLO 管）。
            if decoded.bounds.is_some() {
                track.tight_bounds = decoded.bounds;
            }
            let duplicate = deduplicator.is_duplicate(track.id, &decoded, now);
            // 开发调试：每次新识别保存一张 YOLO 框处的原帧彩色截图；
            // 静态缓存命中不是新识别，不重复落盘。
            if !duplicate && !reused {
                decoder.save_debug_roi(frame, roi, track.id, &decoded, track.detection.corners);
                candidate = Some(UploadCandidate::new(
                    decoded.text.clone(),
                    decoded.format.clone(),
                    track.id,
                    track.detection.confidence,
                    frame.width,
                    frame.height,
                    [
                        track.detection.x,
                        track.detection.y,
                        track.detection.width,
                        track.detection.height,
                    ],
                ));
            }
            track.detection.duplicate = duplicate;
            track.detection.text = Some(decoded.text);
            track.detection.format = Some(decoded.format);
            track.detection.stale = false;
            track.detection.decode_error = None;
        }
        Err(error) => {
            track.fail_streak += 1;
            // 失败逐级放大 ROI：30% → 回原 bbox 冷启动；Track 本身不删。
            track.roi_level = track.fail_streak.min(2) as u8;
            // 保留上一帧成功文本并标记 stale，不直接清空。
            track.detection.stale = track.detection.text.is_some();
            track.detection.decode_error = Some(error);
        }
    }
    let latency = decode_started.elapsed().as_millis() as u64;
    track.detection.decode_latency_ms = Some(latency);
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tracker::lost_reason;
    use crate::test_util::{frame_from_rgb, i25_frame, i25_image};
    use image::RgbImage;

    fn track_detection(
        xyxy: [f32; 4],
        width: u32,
        height: u32,
    ) -> crate::data::monitor_types::BarcodeDetection {
        crate::data::monitor_types::BarcodeDetection::from_xyxy(
            xyxy,
            0.8,
            7,
            "i25".into(),
            width,
            height,
        )
    }

    /// 256x128 帧：左半放 I25 条码（16,16 起，约 185x80），右半留白。
    fn i25_left_blank_right_frame() -> RgbFrame {
        let mut rgb = RgbImage::from_pixel(256, 128, image::Rgb([255, 255, 255]));
        image::imageops::overlay(&mut rgb, &i25_image("12345670", 2, 64), 16, 16);
        frame_from_rgb(rgb)
    }

    #[test]
    fn single_track_failure_does_not_affect_others() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut good = Track::new(1, track_detection([8.0, 8.0, 208.0, 104.0], 256, 128));
        let mut bad = Track::new(2, track_detection([216.0, 32.0, 248.0, 96.0], 256, 128));

        track_decode(
            &mut decoder,
            &frame,
            &mut good,
            &mut deduplicator,
            Instant::now(),
        );
        track_decode(
            &mut decoder,
            &frame,
            &mut bad,
            &mut deduplicator,
            Instant::now(),
        );

        // 好的 Track 正常解码，坏的 Track 失败但互不影响。
        assert_eq!(good.detection.text.as_deref(), Some("12345670"));
        assert!(!good.detection.stale);
        assert_eq!(good.fail_streak, 0);
        assert!(lost_reason(&good).is_none());

        assert_eq!(bad.fail_streak, 1);
        assert_eq!(bad.roi_level, 1);
        assert!(bad.detection.decode_error.is_some());
        // 解码失败永远不会成为删除条件。
        assert!(lost_reason(&bad).is_none());
    }

    #[test]
    fn consecutive_failures_request_relocation_without_dropping() {
        let frame = frame_from_rgb(RgbImage::from_pixel(128, 128, image::Rgb([255, 255, 255])));
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut track = Track::new(1, track_detection([16.0, 16.0, 112.0, 112.0], 128, 128));
        track.detection.text = Some("OLD-TEXT".into());

        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        assert!(!track.wants_relocate());
        assert!(lost_reason(&track).is_none());
        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        // 连续 2 次失败：只请求 YOLO 重定位，不删 Track；保留旧文本并标记 stale。
        assert!(track.wants_relocate());
        assert!(lost_reason(&track).is_none());
        assert_eq!(track.detection.text.as_deref(), Some("OLD-TEXT"));
        assert!(track.detection.stale);
    }

    #[test]
    fn roi_tightens_after_successful_decode() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut track = Track::new(1, track_detection([8.0, 8.0, 208.0, 104.0], 256, 128));

        let cold_roi = track_roi(&track, frame.width, frame.height);
        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        assert!(track.tight_bounds.is_some());
        let tight_roi = track_roi(&track, frame.width, frame.height);
        // 成功收紧：横向 10% 静区 + 纵向 4% 仍小于冷启动 15% 外扩的 ROI。
        assert!(tight_roi.2 < cold_roi.2);
        assert!(tight_roi.3 < cold_roi.3);

        // 失败一次后 ROI 放大到 30%。
        let blank = frame_from_rgb(RgbImage::from_pixel(256, 128, image::Rgb([255, 255, 255])));
        track_decode(
            &mut decoder,
            &blank,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        let retry_roi = track_roi(&track, blank.width, blank.height);
        assert!(retry_roi.2 >= tight_roi.2);
    }

    /// 回归：条码不动、YOLO 框比码体松得多时，外框不应消失。
    /// 解码问题（bounds 与 YOLO 框尺度差异）不影响 Track 存亡。
    #[test]
    fn loose_yolo_box_first_decode_is_accepted() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        // 松垮的 YOLO 框：256x128 全幅，码体 bounds 面积不到它的 30%。
        let mut track = Track::new(1, track_detection([0.0, 0.0, 256.0, 128.0], 256, 128));

        let start = Instant::now();
        for i in 0..10u64 {
            let now = start + std::time::Duration::from_millis(i * 33);
            track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
            assert!(
                lost_reason(&track).is_none(),
                "iter {i}: Track 被误杀，detection={:?}",
                track.detection
            );
        }
        assert!(track.tight_bounds.is_some());
    }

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
    fn static_roi_reuses_decode_and_invalidates_on_pixel_change() {
        let frame = i25_frame("12345670", 2, 64);
        let roi = (0, 0, frame.width, frame.height);
        let mut decoder = RoiDecoder::for_test();

        let (first, reused) = decoder.decode_roi_cached(&frame, roi, 1, None).unwrap();
        assert!(!reused, "首次必须真解码");
        let (second, reused) = decoder.decode_roi_cached(&frame, roi, 1, None).unwrap();
        assert!(reused, "同一 ROI 未变应命中缓存");
        assert_eq!(second.text, first.text);
        assert_eq!(second.bounds, first.bounds);

        // 静区一个像素变化也要让缓存失效（重新解码仍应成功）。
        let mut data = frame.data.to_vec();
        data[0] = data[0].wrapping_add(1);
        let changed = RgbFrame {
            width: frame.width,
            height: frame.height,
            data: data.into(),
        };
        let (third, reused) = decoder.decode_roi_cached(&changed, roi, 1, None).unwrap();
        assert!(!reused, "像素变化后必须重新解码");
        assert_eq!(third.text, "12345670");
    }

    #[test]
    fn blank_roi_returns_decode_error() {
        let frame = frame_from_rgb(RgbImage::new(64, 64));
        let mut decoder = RoiDecoder::for_test();
        assert!(decoder.decode_roi(&frame, (0, 0, 64, 64), 1).is_err());
    }

    #[test]
    fn accumulate_averages_stable_roi_and_throttles_failure_saves() {
        let mut decoder = RoiDecoder::for_test();
        let roi = (0, 0, 4, 2);
        let gray = vec![10u8; 8];
        // 窗口内前 5 帧：只有第 1 帧该存图，无平均图产出。
        for i in 1..AVG_FRAMES {
            let (save_due, avg) = decoder.accumulate(1, roi, &gray);
            assert!(avg.is_none());
            assert_eq!(save_due, i == 1, "fails={i}");
        }
        // 第 6 帧：窗口满，产出平均图。
        let (save_due, avg) = decoder.accumulate(1, roi, &gray);
        assert!(!save_due);
        assert_eq!(avg, Some(vec![10u8; 8]));
        // ROI 变了（码在动）→ 重开窗口：视为第 1 帧，必存图、无平均图。
        let moved = (1, 0, 4, 2);
        let (save_due, avg) = decoder.accumulate(1, moved, &gray);
        assert!(save_due);
        assert!(avg.is_none());
        // 失败节流：第 10 帧再次落盘。
        for _ in 2..10 {
            decoder.accumulate(1, moved, &gray);
        }
        let (save_due, _) = decoder.accumulate(1, moved, &gray);
        assert!(save_due);
    }

    /// 端到端：同一位置的条码叠加逐帧独立噪声，单帧解码失败，
    /// 6 帧平均后噪声被压掉，恢复可读。
    #[test]
    fn stationary_noise_recovers_via_frame_averaging() {
        let base = i25_image("12345670", 2, 64);
        let (width, height) = base.dimensions();
        let mut rng = 0x1234_5678u32;
        const AMP: i32 = 120;
        let mut noisy_frame = || {
            let mut img = base.clone();
            for pixel in img.pixels_mut() {
                for channel in pixel.0.iter_mut() {
                    // LCG 伪随机，确定可复现；每帧噪声独立（rng 持续推进）。
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (rng >> 24) as i32 % (2 * AMP) - AMP;
                    *channel = (*channel as i32 + noise).clamp(0, 255) as u8;
                }
            }
            frame_from_rgb(img)
        };
        let mut decoder = RoiDecoder::for_test();
        let roi = (0, 0, width, height);
        // 首帧：噪声下单帧应失败（否则噪声不够，测试前提不成立）。
        let first = noisy_frame();
        assert!(
            decoder.decode_roi(&first, roi, 1).is_err(),
            "noise too weak: single frame decoded, test premise broken"
        );
        // 持续送同一位置的加噪帧：平均窗口集满后应恢复解码。
        let mut recovered = None;
        for _ in 0..(AVG_FRAMES * 2) {
            let frame = noisy_frame();
            if let Ok(decoded) = decoder.decode_roi(&frame, roi, 1) {
                recovered = Some(decoded.text);
                break;
            }
        }
        assert_eq!(recovered.as_deref(), Some("12345670"));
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
        assert!(
            names[0].contains("t7_FAIL-blurry"),
            "unexpected file: {}",
            names[0]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_decode_saves_the_yolo_roi_crop() {
        let dir = std::env::temp_dir().join(format!("ws-debug-fail-crop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 60px 宽 < 120 → 1× 失败后横向放大 2× 再试；
        // 1:1 交错条纹梯度很高（不会判糊），但宽窄比不构成任何有效码字。
        let (width, height) = (60u32, 64u32);
        let mut rgb = RgbImage::from_pixel(width, height, image::Rgb([128, 128, 128]));
        for row in 0..height {
            for column in (0..width).step_by(2) {
                rgb.put_pixel(column, row, image::Rgb([255, 255, 255]));
            }
        }
        let frame = frame_from_rgb(rgb);
        let mut decoder = RoiDecoder::for_test();
        decoder.debug_dir = Some(dir.clone());
        assert!(
            decoder
                .decode_roi(&frame, (0, 0, width, height), 9)
                .is_err()
        );
        // 首帧必存原始失败图；窗口未满 6 帧，此时还没有 avg 图。
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "unexpected files: {files:?}");
        let saved = image::open(&files[0]).unwrap().to_rgb8();
        assert_eq!(
            saved.dimensions(),
            (width, height),
            "失败图应是 YOLO ROI 处的原帧彩色截图，而不是放大图"
        );
        // 彩色：条纹处 RGB 三通道同行同值，但确为 RGB 图而非灰度。
        assert_eq!(saved.get_pixel(0, 0).0, [255, 255, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_decode_with_obb_saves_rotated_crop() {
        let dir = std::env::temp_dir().join(format!("ws-debug-obb-crop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut rgb = RgbImage::from_pixel(64, 64, image::Rgb([128, 128, 128]));
        for row in 0..64 {
            for column in (0..64).step_by(2) {
                rgb.put_pixel(column, row, image::Rgb([255, 255, 255]));
            }
        }
        let frame = frame_from_rgb(rgb);
        let mut decoder = RoiDecoder::for_test();
        decoder.debug_dir = Some(dir.clone());
        // 原 OBB 为 20×10，四边各外扩 10px 后应保存为 40×30。
        let corners = [[30.0, 20.0], [30.0, 10.0], [10.0, 10.0], [10.0, 20.0]];
        assert!(
            decoder
                .decode_roi_with_debug_corners(&frame, (0, 0, 64, 64), 10, Some(corners))
                .is_err()
        );

        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let saved = image::open(&files[0]).unwrap();
        assert_eq!(saved.width(), 40);
        assert_eq!(saved.height(), 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 把条码顺时针倾斜 tilt，返回同尺寸的 RGB 图和对应灰度缓冲。
    fn tilted_barcode(
        digits: &str,
        narrow: u32,
        bar_height: u32,
        tilt_deg: f32,
    ) -> (RgbImage, Vec<u8>) {
        use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};
        let base = i25_image(digits, narrow, bar_height);
        let tilted = rotate_about_center(
            &base,
            tilt_deg.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255u8, 255, 255])),
        );
        let gray = image::DynamicImage::ImageRgb8(tilted.clone()).to_luma8();
        (tilted, gray.into_raw())
    }

    /// rectify 集成测试：倾斜条码经 deskew 后 zedbar 能读出原文本，
    /// 且 bounds 能被 RectifyInfo 还原到接近原 ROI 的位置。
    #[test]
    fn deskewed_roi_becomes_decodable_and_bounds_map_back() {
        let (_, gray) = tilted_barcode("12345670", 3, 96, 12.0);
        let (width, height) = i25_image("12345670", 3, 96).dimensions();
        let (deskewed, info) = RoiDecoder::deskew(&gray, width, height).unwrap();
        assert!(info.angle_deg > 0.0, "顺时针倾斜应估出正角度");
        let (dw, dh) = deskewed.dimensions();
        let mut decoder = RoiDecoder::for_test();
        // 回正后按 1× 直接扫，zedbar 必须能读出原文本。
        let decoded = decoder
            .scan_gray(deskewed.as_raw(), dw, dh)
            .expect("回正后的 ROI 应可解码");
        assert_eq!(decoded.text, "12345670");
        // bounds 还原后应落在原 ROI 范围内（允许少量插值/裁剪误差）。
        if let Some(bounds) = decoded.bounds {
            let mapped = info.map_bounds_back(bounds);
            assert!(mapped[0] >= -2.0 && mapped[1] >= -2.0, "mapped={mapped:?}");
            assert!(
                mapped[2] <= width as f32 + 2.0 && mapped[3] <= height as f32 + 2.0,
                "mapped={mapped:?}"
            );
        }
    }

    #[test]
    fn failed_tilted_decode_saves_deskewed_image() {
        use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};
        let dir = std::env::temp_dir().join(format!("ws-debug-deskew-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 白底 + 居中的 1:1 黑条纹块：四周留白让凸包能反映倾角，中央梯度够高（不判糊），
        // 但宽窄比 1:1 不构成任何有效码字，zedbar 必定解不出。倾斜 12°。
        let (width, height) = (120u32, 96u32);
        let mut base = RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
        for row in 16..(height - 16) {
            for column in (16..(width - 16)).step_by(2) {
                base.put_pixel(column, row, image::Rgb([0, 0, 0]));
            }
        }
        let tilted = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255u8, 255, 255])),
        );
        let frame = frame_from_rgb(tilted);
        let mut decoder = RoiDecoder::for_test();
        decoder.debug_dir = Some(dir.clone());
        assert!(
            decoder
                .decode_roi(&frame, (0, 0, width, height), 11)
                .is_err()
        );
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1, "unexpected files: {names:?}");
        assert!(
            names[0].contains("t11_FAIL-deskew"),
            "失败原因标签应指向旋正分支: {}",
            names[0]
        );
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
}
