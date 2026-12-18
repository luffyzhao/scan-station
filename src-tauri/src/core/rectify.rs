//! 条码 ROI 回正：剥边框 → 投影方差估角 → 旋转扩画布 → 内容 mask 裁剪。
//!
//! 输入 RGBA 条状截图，输出回正并裁剪后的图。估值搜索 ±max_angle_deg，
//! 先粗后细，分块取中位数以增强对局部噪声的鲁棒性。

use image::{GrayImage, Luma, Rgba, RgbaImage, imageops};

#[derive(Debug, Clone)]
pub struct RectifyOptions {
    /// 剥边框时，与边缘基准色的灰度差超过该值视为"不再是边框"
    pub border_tol: u8,
    /// 每边最多剥离原尺寸的比例，防止误伤内容
    pub max_strip_ratio: f32,
    /// 角度搜索范围 ±deg
    pub max_angle_deg: f32,
    /// 粗搜索步长
    pub coarse_step: f32,
    /// 细搜索步长
    pub fine_step: f32,
    /// 估角缩略图最大宽
    pub thumb_width: u32,
    /// 估角缩略图最大高（超长图会被等比压到该高度）
    pub thumb_max_height: u32,
    /// 分块估角的块数，1 表示不分块
    pub chunks: u32,
    /// 内容 mask：像素通道与背景的最大差超过该值视为内容
    pub content_tol: u8,
}

impl Default for RectifyOptions {
    fn default() -> Self {
        Self {
            border_tol: 18,
            max_strip_ratio: 0.20,
            max_angle_deg: 12.0,
            coarse_step: 0.5,
            fine_step: 0.1,
            thumb_width: 600,
            thumb_max_height: 3000,
            chunks: 3,
            content_tol: 24,
        }
    }
}

/// 入口：传入 YOLO 裁剪后的条状截图，返回回正并裁剪后的图。
/// 解码器内部走 rectify_with_info；此简化入口与文件版本供独立调用。
#[allow(dead_code)]
pub fn rectify(input: &RgbaImage, opts: &RectifyOptions) -> RgbaImage {
    rectify_with_info(input, opts).image
}

/// 回正附带的位置变换：把输出图像素坐标映射回原输入图坐标。
/// 解码器需要它把 zedbar 在回正图上解出的 bounds 还原到原 ROI。
#[derive(Debug, Clone)]
pub struct RectifyInfo {
    /// 估出的角度（度，OpenCV 约定：正为逆时针）
    pub angle_deg: f32,
    strip_left: u32,
    strip_top: u32,
    /// 旋转 + 平移矩阵的逆（输出画布坐标 → 剥离后图坐标）
    inv_rot: [f32; 6],
    crop_x: u32,
    crop_y: u32,
}

impl RectifyInfo {
    /// 输出图像素坐标 → 原输入图像素坐标。
    pub fn map_back(&self, x: f32, y: f32) -> (f32, f32) {
        let (rx, ry) = apply(
            &self.inv_rot,
            x + self.crop_x as f32,
            y + self.crop_y as f32,
        );
        (rx + self.strip_left as f32, ry + self.strip_top as f32)
    }

    /// 把回正图上的 xyxy 还原到原输入图坐标（四角映射后取包围盒）。
    pub fn map_bounds_back(&self, bounds: [f32; 4]) -> [f32; 4] {
        let corners = [
            (bounds[0], bounds[1]),
            (bounds[2], bounds[1]),
            (bounds[0], bounds[3]),
            (bounds[2], bounds[3]),
        ];
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (x, y) in corners {
            let (rx, ry) = self.map_back(x, y);
            min_x = min_x.min(rx);
            max_x = max_x.max(rx);
            min_y = min_y.min(ry);
            max_y = max_y.max(ry);
        }
        [min_x, min_y, max_x, max_y]
    }
}

pub struct RectifyResult {
    pub image: RgbaImage,
    pub info: RectifyInfo,
}

/// 与 rectify 相同，但额外返回位置变换供解码器还原 bounds。
pub fn rectify_with_info(input: &RgbaImage, opts: &RectifyOptions) -> RectifyResult {
    let (stripped, strip_left, strip_top) = strip_border_detailed(input, opts);
    let thumb = make_thumb(&stripped, opts.thumb_width, opts.thumb_max_height);
    let bin = binarize(&to_gray(&thumb));
    let angle = estimate_angle_robust(&bin, opts);
    let (image, inv_rot, crop_x, crop_y) = rotate_and_crop_detailed(&stripped, angle, opts);
    RectifyResult {
        image,
        info: RectifyInfo {
            angle_deg: angle,
            strip_left,
            strip_top,
            inv_rot,
            crop_x,
            crop_y,
        },
    }
}

/// 便捷的文件版本
#[allow(dead_code)]
pub fn rectify_file(
    input_path: &str,
    output_path: &str,
    opts: &RectifyOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let img = image::open(input_path)?.to_rgba8();
    let out = rectify(&img, opts);
    out.save(output_path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. 剥边框
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn strip_border(img: &RgbaImage, opts: &RectifyOptions) -> RgbaImage {
    strip_border_detailed(img, opts).0
}

/// 同 strip_border，额外返回左侧/上侧剥离量。
fn strip_border_detailed(img: &RgbaImage, opts: &RectifyOptions) -> (RgbaImage, u32, u32) {
    let (w, h) = img.dimensions();
    if w < 8 || h < 8 {
        return (img.clone(), 0, 0);
    }
    let gray = to_gray(img);

    let rows = [h / 3, h / 2, 2 * h / 3];
    let cols = [w / 3, w / 2, 2 * w / 3];

    let mut tops = Vec::new();
    let mut bottoms = Vec::new();
    for &r in &rows {
        let vals: Vec<u8> = (0..w).map(|x| gray.get_pixel(x, r)[0]).collect();
        tops.push(scan_line(&vals, opts.border_tol));
        let rev: Vec<u8> = vals.iter().rev().copied().collect();
        bottoms.push(scan_line(&rev, opts.border_tol));
    }

    let mut lefts = Vec::new();
    let mut rights = Vec::new();
    for &c in &cols {
        let vals: Vec<u8> = (0..h).map(|y| gray.get_pixel(c, y)[0]).collect();
        lefts.push(scan_line(&vals, opts.border_tol));
        let rev: Vec<u8> = vals.iter().rev().copied().collect();
        rights.push(scan_line(&rev, opts.border_tol));
    }

    let max_t = (h as f32 * opts.max_strip_ratio) as u32;
    let max_l = (w as f32 * opts.max_strip_ratio) as u32;

    let top = median_u32(tops).min(max_t);
    let bottom = median_u32(bottoms).min(max_t);
    let left = median_u32(lefts).min(max_l);
    let right = median_u32(rights).min(max_l);

    if left + right >= w || top + bottom >= h {
        return (img.clone(), 0, 0);
    }
    (
        imageops::crop_imm(img, left, top, w - left - right, h - top - bottom).to_image(),
        left,
        top,
    )
}

/// 从一端向内扫描，返回第一个与起始基准色差超过 tol 的位置
fn scan_line(vals: &[u8], tol: u8) -> u32 {
    if vals.is_empty() {
        return 0;
    }
    let n = vals.len().min(7);
    let mut base: Vec<u8> = vals[..n].to_vec();
    base.sort_unstable();
    let base = base[n / 2];
    for (i, &v) in vals.iter().enumerate() {
        if (v as i32 - base as i32).abs() > tol as i32 {
            return i as u32;
        }
    }
    vals.len() as u32
}

// ---------------------------------------------------------------------------
// 2. 缩略 + 二值化
// ---------------------------------------------------------------------------

fn make_thumb(img: &RgbaImage, max_w: u32, max_h: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= max_w && h <= max_h {
        return img.clone();
    }
    let sx = max_w as f32 / w as f32;
    let sy = max_h as f32 / h as f32;
    let s = sx.min(sy).min(1.0);
    let nw = ((w as f32 * s) as u32).max(1);
    let nh = ((h as f32 * s) as u32).max(1);
    imageops::resize(img, nw, nh, imageops::FilterType::Triangle)
}

fn to_gray(img: &RgbaImage) -> GrayImage {
    let (w, h) = img.dimensions();
    GrayImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y);
        let g = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).clamp(0.0, 255.0)
            as u8;
        Luma([g])
    })
}

fn otsu_threshold(gray: &GrayImage) -> u8 {
    let mut hist = [0u64; 256];
    for p in gray.pixels() {
        hist[p[0] as usize] += 1;
    }
    let total = gray.width() as u64 * gray.height() as u64;
    if total == 0 {
        return 128;
    }
    let sum_all: f64 = (0..256).map(|i| i as f64 * hist[i] as f64).sum();
    let mut w_b = 0u64;
    let mut sum_b = 0.0f64;
    let mut best = -1.0f64;
    let mut best_t = 128u8;
    for t in 0..256 {
        w_b += hist[t];
        if w_b == 0 {
            continue;
        }
        let w_f = total - w_b;
        if w_f == 0 {
            break;
        }
        sum_b += t as f64 * hist[t] as f64;
        let m_b = sum_b / w_b as f64;
        let m_f = (sum_all - sum_b) / w_f as f64;
        let between = w_b as f64 * w_f as f64 * (m_b - m_f).powi(2);
        if between > best {
            best = between;
            best_t = t as u8;
        }
    }
    best_t
}

/// Otsu 二值化，并保证"少数类 = 前景 = 255"
fn binarize(gray: &GrayImage) -> GrayImage {
    let t = otsu_threshold(gray);
    let mut out = GrayImage::new(gray.width(), gray.height());
    let mut fg = 0u64;
    for (x, y, p) in gray.enumerate_pixels() {
        if p[0] <= t {
            out.put_pixel(x, y, Luma([255]));
            fg += 1;
        } else {
            out.put_pixel(x, y, Luma([0]));
        }
    }
    let total = gray.width() as u64 * gray.height() as u64;
    if total > 0 && fg * 2 > total {
        for p in out.pixels_mut() {
            p[0] = 255 - p[0];
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 3. 投影方差估角
// ---------------------------------------------------------------------------

fn estimate_angle_robust(bin: &GrayImage, opts: &RectifyOptions) -> f32 {
    let n = opts.chunks.max(1);
    let (w, h) = bin.dimensions();
    if n <= 1 || h < 200 {
        return estimate_angle(bin, opts);
    }
    let chunk_h = h / n;
    if chunk_h < 80 {
        return estimate_angle(bin, opts);
    }
    let mut angles = Vec::new();
    for i in 0..n {
        let y0 = i * chunk_h;
        let sub = imageops::crop_imm(bin, 0, y0, w, chunk_h).to_image();
        let fg = sub.pixels().filter(|p| p[0] > 128).count();
        if (fg as f64) / (w as f64 * chunk_h as f64) < 0.001 {
            continue;
        }
        angles.push(estimate_angle(&sub, opts));
    }
    if angles.is_empty() {
        estimate_angle(bin, opts)
    } else {
        median_f32(angles)
    }
}

fn estimate_angle(bin: &GrayImage, opts: &RectifyOptions) -> f32 {
    let (w, h) = bin.dimensions();
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;

    let mut best_angle = 0.0f32;
    let mut best_score = -1.0f64;

    let mut a = -opts.max_angle_deg;
    while a <= opts.max_angle_deg + 1e-3 {
        let s = projection_variance(bin, cx, cy, a);
        if s > best_score {
            best_score = s;
            best_angle = a;
        }
        a += opts.coarse_step;
    }

    let lo = best_angle - opts.coarse_step;
    let hi = best_angle + opts.coarse_step;
    let mut a = lo;
    while a <= hi + 1e-4 {
        let s = projection_variance(bin, cx, cy, a);
        if s > best_score {
            best_score = s;
            best_angle = a;
        }
        a += opts.fine_step;
    }
    best_angle
}

fn projection_variance(bin: &GrayImage, cx: f32, cy: f32, angle_deg: f32) -> f64 {
    let (w, h) = bin.dimensions();
    let m = rotation_matrix(cx, cy, angle_deg);
    let inv = invert(m);

    // 一维码的条是竖直平行线，峰谷出现在「列」投影上：黑条列前景多、白条列少。
    // 统计行投影会得到近乎平坦的分布，极值会随机撞到搜索边界（实测 0° 估成 -12°）。
    let mut cols = vec![0f64; w as usize];
    for x in 0..w {
        let mut sum = 0f64;
        for y in 0..h {
            let (sx, sy) = apply(&inv, x as f32, y as f32);
            if sx >= 0.0 && sy >= 0.0 && sx < w as f32 && sy < h as f32 {
                let px = bin.get_pixel(sx as u32, sy as u32)[0];
                if px > 128 {
                    sum += 1.0;
                }
            }
        }
        cols[x as usize] = sum;
    }
    let mean = cols.iter().sum::<f64>() / w as f64;
    cols.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / w as f64
}

// ---------------------------------------------------------------------------
// 4. 旋转 + 内容 mask 裁剪
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn rotate_and_crop(img: &RgbaImage, angle: f32, opts: &RectifyOptions) -> RgbaImage {
    rotate_and_crop_detailed(img, angle, opts).0
}

/// 同 rotate_and_crop，额外返回旋转矩阵的逆与裁剪原点。
fn rotate_and_crop_detailed(
    img: &RgbaImage,
    angle: f32,
    opts: &RectifyOptions,
) -> (RgbaImage, [f32; 6], u32, u32) {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return (img.clone(), [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 0, 0);
    }
    let (nw, nh) = rotated_size(w, h, angle);

    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let mut m = rotation_matrix(cx, cy, angle);
    m[2] += nw as f32 / 2.0 - w as f32 / 2.0;
    m[5] += nh as f32 / 2.0 - h as f32 / 2.0;
    let inv = invert(m);

    let rot = warp_rgba(img, &m, nw, nh);

    let bg = estimate_bg(img);
    let mask = content_mask(img, &bg, opts.content_tol);
    let mask_rot = warp_mask(&mask, &m, nw, nh);

    let (cropped, crop_x, crop_y) = match bounding_box_nonzero(&mask_rot) {
        Some((x, y, ww, hh)) if ww >= 8 && hh >= 8 => {
            (imageops::crop_imm(&rot, x, y, ww, hh).to_image(), x, y)
        }
        _ => (rot, 0, 0),
    };

    (
        flatten_onto(&cropped, Rgba([bg[0], bg[1], bg[2], 255])),
        inv,
        crop_x,
        crop_y,
    )
}

fn rotated_size(w: u32, h: u32, angle_deg: f32) -> (u32, u32) {
    let a = angle_deg.to_radians();
    let cos = a.cos().abs();
    let sin = a.sin().abs();
    let nw = (h as f32 * sin + w as f32 * cos).ceil() as u32;
    let nh = (h as f32 * cos + w as f32 * sin).ceil() as u32;
    (nw.max(1), nh.max(1))
}

fn estimate_bg(img: &RgbaImage) -> [u8; 3] {
    let (w, h) = img.dimensions();
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();
    let step = ((w.max(h) / 512).max(1)) as u32;
    for x in (0..w).step_by(step as usize) {
        for y in [0, h - 1] {
            let p = img.get_pixel(x, y);
            rs.push(p[0]);
            gs.push(p[1]);
            bs.push(p[2]);
        }
    }
    for y in (0..h).step_by(step as usize) {
        for x in [0, w - 1] {
            let p = img.get_pixel(x, y);
            rs.push(p[0]);
            gs.push(p[1]);
            bs.push(p[2]);
        }
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let n = rs.len();
    if n == 0 {
        return [255, 255, 255];
    }
    [rs[n / 2], gs[n / 2], bs[n / 2]]
}

fn content_mask(img: &RgbaImage, bg: &[u8; 3], tol: u8) -> RgbaImage {
    let (w, h) = img.dimensions();
    RgbaImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y);
        let d = (p[0] as i32 - bg[0] as i32)
            .abs()
            .max((p[1] as i32 - bg[1] as i32).abs())
            .max((p[2] as i32 - bg[2] as i32).abs());
        if d > tol as i32 {
            Rgba([255, 255, 255, 255])
        } else {
            Rgba([0, 0, 0, 0])
        }
    })
}

fn bounding_box_nonzero(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = img.dimensions();
    let mut minx = w;
    let mut miny = h;
    let mut maxx = 0u32;
    let mut maxy = 0u32;
    let mut any = false;
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > 0 {
            any = true;
            if x < minx {
                minx = x;
            }
            if x > maxx {
                maxx = x;
            }
            if y < miny {
                miny = y;
            }
            if y > maxy {
                maxy = y;
            }
        }
    }
    if any {
        Some((minx, miny, maxx - minx + 1, maxy - miny + 1))
    } else {
        None
    }
}

fn flatten_onto(img: &RgbaImage, bg: Rgba<u8>) -> RgbaImage {
    RgbaImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y);
        let a = p[3] as f32 / 255.0;
        let blend =
            |c: u8, b: u8| ((c as f32) * a + (b as f32) * (1.0 - a)).clamp(0.0, 255.0) as u8;
        Rgba([
            blend(p[0], bg[0]),
            blend(p[1], bg[1]),
            blend(p[2], bg[2]),
            255,
        ])
    })
}

// ---------------------------------------------------------------------------
// 5. 几何工具
// ---------------------------------------------------------------------------

/// 与 OpenCV getRotationMatrix2D 一致：[a b tx; c d ty]
fn rotation_matrix(cx: f32, cy: f32, angle_deg: f32) -> [f32; 6] {
    let a = angle_deg.to_radians();
    let (s, c) = a.sin_cos();
    [
        c,
        s,
        (1.0 - c) * cx - s * cy,
        -s,
        c,
        s * cx + (1.0 - c) * cy,
    ]
}

fn invert(m: [f32; 6]) -> [f32; 6] {
    let (a, b, tx, c, d, ty) = (m[0], m[1], m[2], m[3], m[4], m[5]);
    let det = a * d - b * c;
    if det.abs() < 1e-12 {
        return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    }
    let ia = d / det;
    let ib = -b / det;
    let ic = -c / det;
    let id = a / det;
    let itx = -(ia * tx + ib * ty);
    let ity = -(ic * tx + id * ty);
    [ia, ib, itx, ic, id, ity]
}

fn apply(m: &[f32; 6], x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5])
}

fn warp_rgba(src: &RgbaImage, m: &[f32; 6], nw: u32, nh: u32) -> RgbaImage {
    let inv = invert(*m);
    RgbaImage::from_fn(nw, nh, |x, y| {
        let (sx, sy) = apply(&inv, x as f32, y as f32);
        sample_bilinear(src, sx, sy)
    })
}

fn warp_mask(src: &RgbaImage, m: &[f32; 6], nw: u32, nh: u32) -> RgbaImage {
    let inv = invert(*m);
    let (sw, sh) = src.dimensions();
    RgbaImage::from_fn(nw, nh, |x, y| {
        let (sx, sy) = apply(&inv, x as f32, y as f32);
        if sx >= 0.0 && sy >= 0.0 && sx < sw as f32 && sy < sh as f32 {
            *src.get_pixel(sx as u32, sy as u32)
        } else {
            Rgba([0, 0, 0, 0])
        }
    })
}

fn sample_bilinear(src: &RgbaImage, x: f32, y: f32) -> Rgba<u8> {
    let (w, h) = src.dimensions();
    if w == 0 || h == 0 {
        return Rgba([0, 0, 0, 0]);
    }
    if x < -1.0 || y < -1.0 || x > w as f32 || y > h as f32 {
        return Rgba([0, 0, 0, 0]);
    }
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let get = |xx: i32, yy: i32| -> [f32; 4] {
        if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 {
            [0.0; 4]
        } else {
            let p = src.get_pixel(xx as u32, yy as u32);
            [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]
        }
    };
    let p00 = get(x0, y0);
    let p10 = get(x0 + 1, y0);
    let p01 = get(x0, y0 + 1);
    let p11 = get(x0 + 1, y0 + 1);
    let mut out = [0u8; 4];
    for i in 0..4 {
        let top = p00[i] * (1.0 - fx) + p10[i] * fx;
        let bottom = p01[i] * (1.0 - fx) + p11[i] * fx;
        out[i] = (top * (1.0 - fy) + bottom * fy).clamp(0.0, 255.0) as u8;
    }
    Rgba(out)
}

// ---------------------------------------------------------------------------
// 6. 小工具
// ---------------------------------------------------------------------------

fn median_u32(mut v: Vec<u32>) -> u32 {
    v.sort_unstable();
    v[v.len() / 2]
}

fn median_f32(mut v: Vec<f32>) -> f32 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

// ---------------------------------------------------------------------------
// 7. 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::i25_image;
    use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};

    fn to_rgba(rgb: &image::RgbImage) -> RgbaImage {
        RgbaImage::from_fn(rgb.width(), rgb.height(), |x, y| {
            let p = rgb.get_pixel(x, y);
            Rgba([p[0], p[1], p[2], 255])
        })
    }

    /// 列投影版方差：条码条竖直时列投影才有峰谷。
    fn column_projection_variance(bin: &GrayImage, cx: f32, cy: f32, angle_deg: f32) -> f64 {
        let (w, h) = bin.dimensions();
        let inv = invert(rotation_matrix(cx, cy, angle_deg));
        let mut cols = vec![0f64; w as usize];
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = apply(&inv, x as f32, y as f32);
                if sx >= 0.0
                    && sy >= 0.0
                    && sx < w as f32
                    && sy < h as f32
                    && bin.get_pixel(sx as u32, sy as u32)[0] > 128
                {
                    cols[x as usize] += 1.0;
                }
            }
        }
        let mean = cols.iter().sum::<f64>() / w as f64;
        cols.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / w as f64
    }

    #[test]
    fn probe_row_vs_column_variance() {
        let base = i25_image("12345670", 3, 96);
        let rotated = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let rgba = to_rgba(&rotated);
        let stripped = strip_border(&rgba, &RectifyOptions::default());
        let thumb = make_thumb(&stripped, 600, 3000);
        let bin = binarize(&to_gray(&thumb));
        let (w, h) = bin.dimensions();
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        tracing::debug!("stripped size = {w}x{h}, tilt=+12deg");
        for a in [-12.0f32, -8.0, -4.0, 0.0, 4.0, 8.0, 12.0] {
            tracing::debug!(
                "a={a:+.0}  row_var={:.1}  col_var={:.1}",
                projection_variance(&bin, cx, cy, a),
                column_projection_variance(&bin, cx, cy, a)
            );
        }
    }

    /// 决定性验证：倾斜条码经 rectify 回正后，zedbar 必须能读出原文。
    #[test]
    fn rectified_barcode_is_decodable() {
        use crate::services::roi_decoder::RoiDecoder;
        use crate::test_util::frame_from_rgb;

        let base = i25_image("12345670", 3, 96);
        let rotated = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let rgba = to_rgba(&rotated);
        let out = rectify(&rgba, &RectifyOptions::default());
        let (w, h) = out.dimensions();
        let rgb = image::RgbImage::from_fn(w, h, |x, y| {
            let p = out.get_pixel(x, y);
            image::Rgb([p[0], p[1], p[2]])
        });
        let frame = frame_from_rgb(rgb);
        let mut decoder = RoiDecoder::for_test();
        let decoded = decoder
            .decode_roi(&frame, (0, 0, w, h), 1)
            .expect("rectify 回正后的图必须可解码");
        assert_eq!(decoded.text, "12345670");
    }

    /// 端到端：倾斜条码经 rectify 回正后，尺寸与方向应保持横向长条。
    #[test]
    fn rectify_keeps_barcode_landscape() {
        let base = i25_image("12345670", 3, 96);
        let rotated = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let rgba = to_rgba(&rotated);
        let out = rectify(&rgba, &RectifyOptions::default());
        let (w, h) = out.dimensions();
        tracing::debug!(
            "rectified = {w}x{h} (input {}x{})",
            rotated.width(),
            rotated.height()
        );
        assert!(w > h, "回正后应仍是横向长条，实际 {w}x{h}");
    }

    /// 打印不同倾角下这套算法估出的角度，判断方向是否正确。
    #[test]
    fn probe_projection_variance_angle() {
        for &tilt in &[0.0f32, 5.0, -5.0, 12.0] {
            let base = i25_image("12345670", 3, 96);
            let rotated = rotate_about_center(
                &base,
                tilt.to_radians(),
                Interpolation::Nearest,
                Border::Constant(image::Rgb([255, 255, 255])),
            );
            let rgba = to_rgba(&rotated);
            let stripped = strip_border(&rgba, &RectifyOptions::default());
            let thumb = make_thumb(&stripped, 600, 3000);
            let bin = binarize(&to_gray(&thumb));
            let angle = estimate_angle_robust(&bin, &RectifyOptions::default());
            tracing::debug!("tilt={tilt:+.1}° -> estimated={angle:+.1}°");
        }
    }
}
