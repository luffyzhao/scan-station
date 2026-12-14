use super::rectify::{RectifyInfo, RectifyOptions, rectify_with_info};
use super::rotation::{crop_obb, expand_obb};
use super::types::RgbFrame;
use image::imageops::{FilterType, resize};
use image::{GrayImage, RgbImage};
use imageproc::filter::gaussian_blur_f32;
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
/// 模糊判定阈值：ROI 灰度水平梯度均值低于该值视为糊帧，跳过无意义的放大/旋正重试。
const BLUR_GRADIENT_THRESHOLD: f32 = 3.0;
/// 小于该倾角（度）不做旋正：零角度时 rectify 仍会剥边/裁内容，纯属无谓损伤。
const DESKEW_MIN_ANGLE_DEG: f32 = 0.3;
/// OBB 调试截图沿四个方向各外扩的原图像素数。
const DEBUG_OBB_PADDING_PX: f32 = 10.0;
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
    /// 开发调试：识别成功的灰度图保存目录；None = 不保存。
    debug_dir: Option<PathBuf>,
    debug_seq: u64,
    /// 逐 Track 的多帧平均状态：条码静止（ROI 逐帧不变）时累积灰度，
    /// 压掉热敏打印抖动与读出噪声；解码成功即清除。
    avg_states: HashMap<u64, AvgState>,
}

/// 多帧平均累积窗口：集满 AVG_FRAMES 帧后产出一张平均图并重开窗口。
const AVG_FRAMES: u32 = 6;
/// 平均状态表上限：Track 频繁重建时防止无限增长（超出直接清空重建）。
const AVG_STATE_CAP: usize = 32;

struct AvgState {
    /// 累积所依据的 ROI（像素坐标）；变了说明码在动或 ROI 在收紧，重开窗口。
    roi: (u32, u32, u32, u32),
    acc: Vec<u32>,
    count: u32,
    /// 本窗口内已处理的失败帧数，用于失败调试图节流（第 1 帧必存，之后每 10 帧）。
    fails: u32,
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
            avg_states: HashMap::new(),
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

    /// 开发调试：保存 YOLO 检测区域的原帧彩色图。
    /// OBB 使用四角点旋转裁剪，与前端 polygon 一致；普通框保留原矩形 ROI。
    /// 解码输入不受此影响，仍保留一维码静区与失败重试边距。
    /// 仅在 debug_dir 启用时生效；文件名带自增序号，排序即时间序。
    pub(crate) fn save_debug_roi(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        decoded: &DecodedBarcode,
        corners: Option<[[f32; 2]; 4]>,
    ) {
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
        self.write_debug_crop(
            frame,
            roi,
            format!("t{track_id}_{}_{text}", decoded.format),
            corners,
        );
    }

    /// 解码失败帧落盘：t{id}_FAIL-{tag}.png；OBB 同样按四角点旋转裁剪。
    fn save_debug_failure(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        tag: &str,
        corners: Option<[[f32; 2]; 4]>,
    ) {
        self.write_debug_crop(frame, roi, format!("t{track_id}_FAIL-{tag}"), corners);
    }

    /// 从原帧截 RGB 彩色图落盘；OBB 四角先外扩 10px，再旋转裁剪。
    fn write_debug_crop(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        name: String,
        corners: Option<[[f32; 2]; 4]>,
    ) {
        let Some(dir) = &self.debug_dir else {
            return;
        };
        let corners =
            corners.map(|corners| expand_obb(corners, DEBUG_OBB_PADDING_PX).unwrap_or(corners));
        let (x, y, width, height) = if let Some(corners) = corners {
            // 保存图只服从 OBB，不复用可能已收紧或外扩的解码 ROI。
            let min = |axis: usize| {
                corners
                    .iter()
                    .map(|point| point[axis])
                    .fold(f32::INFINITY, f32::min)
            };
            let max = |axis: usize| {
                corners
                    .iter()
                    .map(|point| point[axis])
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            let x = min(0)
                .floor()
                .clamp(0.0, frame.width.saturating_sub(1) as f32) as u32;
            let y = min(1)
                .floor()
                .clamp(0.0, frame.height.saturating_sub(1) as f32) as u32;
            let right = max(0).ceil().clamp((x + 1) as f32, frame.width as f32) as u32;
            let bottom = max(1).ceil().clamp((y + 1) as f32, frame.height as f32) as u32;
            (
                x,
                y,
                right.saturating_sub(x).max(1),
                bottom.saturating_sub(y).max(1),
            )
        } else {
            roi
        };
        let stride = frame.width as usize * 3;
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for row in y..y + height {
            let base = row as usize * stride + x as usize * 3;
            pixels.extend_from_slice(&frame.data[base..base + width as usize * 3]);
        }
        let Some(image) = RgbImage::from_raw(width, height, pixels) else {
            return;
        };
        let image = image::DynamicImage::ImageRgb8(image);
        let image = if let Some(corners) = corners {
            let local_corners = corners.map(|point| [point[0] - x as f32, point[1] - y as f32]);
            let rgba = image.to_rgba8();
            crop_obb(&rgba, local_corners).map_or(image, image::DynamicImage::ImageRgba8)
        } else {
            image
        };
        let path = dir.join(format!("{:05}_{name}.png", self.debug_seq));
        self.debug_seq += 1;
        if let Err(error) = image.save(&path) {
            eprintln!("保存调试图像失败：{error}");
        }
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
