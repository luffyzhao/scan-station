//! OpenCV 风格条码回正两套算法的纯 Rust 实现。
//!
//! 不依赖 `opencv` crate：Windows 上它要求本地 OpenCV C++/CMake 工具链，
//! 与项目现有的纯 Rust 构建链冲突。这里用 `image` / `imageproc` 实现等价流程：
//!
//! 1. **透视变换**（`rectify_by_perspective`）：二值化 → 前景凸包 → Douglas-Peucker
//!    简化出四个角点 → 解 8 元线性方程组求 3×3 单应矩阵 → 反向 warp 到标准矩形。
//!    对应 OpenCV 的 `findContours` + `approxPolyDP` + `getPerspectiveTransform` + `warpPerspective`。
//! 2. **旋转校正**（`deskew_by_min_area_rect`）：最小外接矩形取长边倾角 →
//!    OpenCV `getRotationMatrix2D` 同构矩阵 → 扩画布反向 warp 摆正。
//!    对应 OpenCV 的 `minAreaRect` + `getRotationMatrix2D` + `warpAffine`。
//!
//! 两者都只处理「图已裁到单个条码」的场景（YOLO ROI），不做检测。

use image::{GrayImage, RgbaImage};
use imageproc::geometry::{approximate_polygon_dp, convex_hull, min_area_rect};
use imageproc::point::Point;

/// 顺时针排列的四角：左上、右上、右下、左下。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub tl: [f32; 2],
    pub tr: [f32; 2],
    pub br: [f32; 2],
    pub bl: [f32; 2],
}

impl Quad {
    fn as_array(self) -> [[f32; 2]; 4] {
        [self.tl, self.tr, self.br, self.bl]
    }

    /// 输出标准矩形的边长：取上下边、左右边的较大者，避免透视校正后裁掉内容。
    fn output_size(self) -> (u32, u32) {
        let d = |a: [f32; 2], b: [f32; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        let w = d(self.tl, self.tr).max(d(self.bl, self.br)).round().max(1.0) as u32;
        let h = d(self.tl, self.bl).max(d(self.tr, self.br)).round().max(1.0) as u32;
        (w, h)
    }
}

/// 算法 1 结果：回正图 + 用于变换的四角。
#[derive(Debug, Clone)]
pub struct PerspectiveResult {
    pub image: RgbaImage,
    pub quad: Quad,
    /// 估出的旋转角（度）；透视四角退化成纯旋转时可直接读它。
    pub angle_deg: f32,
}

/// 算法 2 结果：回正图 + 最小外接矩形角度（度，OpenCV 约定：逆时针为正）。
#[derive(Debug, Clone)]
pub struct DeskewResult {
    pub image: RgbaImage,
    pub angle_deg: f32,
    pub rect: Quad,
}

// ---------------------------------------------------------------------------
// 公共入口
// ---------------------------------------------------------------------------

/// 透视变换回正：从二值轮廓取四角，映射到正立矩形。
/// 适合有梯形畸变（近大远小）的条码；纯旋转时退化为相似变换，同样能摆正。
pub fn rectify_by_perspective(input: &RgbaImage) -> Option<PerspectiveResult> {
    let gray = to_gray(input);
    let bin = binarize_otsu(&gray);
    let points = foreground_points(&bin);
    let quad = quad_from_hull(&points)?;
    let (w, h) = quad.output_size();
    let h_mat = get_perspective_transform(quad, w, h)?;
    let image = warp_perspective(input, &h_mat, w, h);
    Some(PerspectiveResult {
        image,
        quad,
        angle_deg: quad_angle_deg(quad),
    })
}

/// 旋转校正：最小外接矩形估角，反向 `warpAffine` 摆正（扩画布，不裁切）。
pub fn deskew_by_min_area_rect(input: &RgbaImage) -> Option<DeskewResult> {
    let gray = to_gray(input);
    let bin = binarize_otsu(&gray);
    let points = foreground_points(&bin);
    let (rect, angle_deg) = rect_from_min_area_rect(&points)?;
    // minAreaRect 给出的角已排序；角度是右下边相对水平的夹角，折到 ±45° 后
    // 反向旋转相同度数即可把长边摆水平（条码是长条，方向模 180°）。
    let (w, h) = input.dimensions();
    let (nw, nh) = rotated_size(w, h, -angle_deg as f64);
    let image = rotate_warp(input, -angle_deg, nw, nh);
    Some(DeskewResult {
        image,
        angle_deg,
        rect,
    })
}

// ---------------------------------------------------------------------------
// 1. 灰度 + Otsu 二值化 + 前景筛选
// ---------------------------------------------------------------------------

fn to_gray(input: &RgbaImage) -> GrayImage {
    GrayImage::from_fn(input.width(), input.height(), |x, y| {
        let p = input.get_pixel(x, y);
        let g = 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
        image::Luma([g.clamp(0.0, 255.0) as u8])
    })
}

fn otsu_level(gray: &GrayImage) -> u8 {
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

/// 二值化：暗像素（条码条 / 文字）为前景 255。
fn binarize_otsu(gray: &GrayImage) -> GrayImage {
    let level = otsu_level(gray);
    let mut out = GrayImage::new(gray.width(), gray.height());
    for (x, y, p) in gray.enumerate_pixels() {
        out.put_pixel(x, y, image::Luma([if p[0] <= level { 255 } else { 0 }]));
    }
    out
}

/// 前景点集，带横向密度筛选：条码条是整列方向的长黑条，列投影远高于下方的小字，
/// 只保留投影达峰值的列区间内的前景点，避免文字污染凸包角点。
fn foreground_points(bin: &GrayImage) -> Vec<Point<f32>> {
    let (w, h) = bin.dimensions();
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let mut col_counts = vec![0u32; w as usize];
    for (x, y, p) in bin.enumerate_pixels() {
        if p[0] > 128 {
            col_counts[x as usize] += 1;
        }
    }
    let max_count = *col_counts.iter().max().unwrap_or(&0);
    let threshold = (max_count / 3).max(1);
    let mut x0 = w;
    let mut x1 = 0;
    for (x, &count) in col_counts.iter().enumerate() {
        if count >= threshold {
            x0 = x0.min(x as u32);
            x1 = x1.max(x as u32);
        }
    }
    if x0 > x1 {
        // 退化：全图都没有明显列峰，退回全部前景点。
        x0 = 0;
        x1 = w - 1;
    }

    let mut points = Vec::new();
    for y in 0..h {
        for x in x0..=x1 {
            if bin.get_pixel(x, y)[0] > 128 {
                points.push(Point::new(x as f32, y as f32));
            }
        }
    }
    points
}

// ---------------------------------------------------------------------------
// 2. 四角提取：凸包 + Douglas-Peucker
// ---------------------------------------------------------------------------

/// 从点集凸包简化出四个角点。用几何增长的 epsilon 搜索，取恰好 4 点的第一次命中；
/// 否则取点数最接近 4 的那次（允许 3/5 点时退化处理）。
fn quad_from_hull(points: &[Point<f32>]) -> Option<Quad> {
    if points.len() < 4 {
        return None;
    }
    let hull = convex_hull(points.to_vec());
    if hull.len() < 4 {
        return None;
    }
    let xs: Vec<f32> = hull.iter().map(|p| p.x).collect();
    let ys: Vec<f32> = hull.iter().map(|p| p.y).collect();
    let diag = (xs.iter().copied().fold(f32::MIN, f32::max)
        - xs.iter().copied().fold(f32::MAX, f32::min))
    .hypot(ys.iter().copied().fold(f32::MIN, f32::max)
        - ys.iter().copied().fold(f32::MAX, f32::min));

    let mut fallback: Vec<Point<f32>> = Vec::new();
    let mut fallback_diff = usize::MAX;
    let mut epsilon = (diag * 0.002).max(0.5) as f64;
    for _ in 0..40 {
        let approx = approximate_polygon_dp(&hull, epsilon, false);
        if approx.len() == 4 {
            return Some(order_quad(approx));
        }
        let diff = (approx.len() as i32 - 4).unsigned_abs() as usize;
        if diff < fallback_diff {
            fallback_diff = diff;
            fallback = approx;
        }
        epsilon *= 1.4;
        if epsilon > diag as f64 * 0.5 {
            break;
        }
    }

    if fallback.len() == 4 {
        return Some(order_quad(fallback));
    }
    if fallback.len() > 4 {
        // 多了点：按到四极点的距离合并（很少走，保底不 panic）。
        let mut chosen = [fallback[0]; 4];
        let sum = |p: &Point<f32>| p.x + p.y;
        let diff = |p: &Point<f32>| p.x - p.y;
        chosen[0] = *fallback.iter().min_by(|a, b| sum(a).total_cmp(&sum(b))).unwrap();
        chosen[2] = *fallback.iter().max_by(|a, b| sum(a).total_cmp(&sum(b))).unwrap();
        chosen[1] = *fallback.iter().max_by(|a, b| diff(a).total_cmp(&diff(b))).unwrap();
        chosen[3] = *fallback.iter().min_by(|a, b| diff(a).total_cmp(&diff(b))).unwrap();
        return Some(order_quad(chosen.to_vec()));
    }
    None
}

/// 按 x+y / x-y 四极点排成 tl, tr, br, bl。
fn order_quad(mut pts: Vec<Point<f32>>) -> Quad {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x));
    let sum = |p: &Point<f32>| p.x + p.y;
    let diff = |p: &Point<f32>| p.x - p.y;
    let tl = *pts.iter().min_by(|a, b| sum(a).total_cmp(&sum(b))).unwrap();
    let br = *pts.iter().max_by(|a, b| sum(a).total_cmp(&sum(b))).unwrap();
    let tr = *pts.iter().max_by(|a, b| diff(a).total_cmp(&diff(b))).unwrap();
    let bl = *pts.iter().min_by(|a, b| diff(a).total_cmp(&diff(b))).unwrap();
    Quad {
        tl: [tl.x, tl.y],
        tr: [tr.x, tr.y],
        br: [br.x, br.y],
        bl: [bl.x, bl.y],
    }
}

/// 从 minAreaRect 四角取角度。imageproc 返回 [tl, tr, br, bl]，
/// 以 tl→tr 长边为准（条码是长条），折到 ±45° 得到方向角。
fn rect_from_min_area_rect(points: &[Point<f32>]) -> Option<(Quad, f32)> {
    if points.len() < 4 {
        return None;
    }
    let rect = min_area_rect(points);
    let quad = Quad {
        tl: [rect[0].x, rect[0].y],
        tr: [rect[1].x, rect[1].y],
        br: [rect[2].x, rect[2].y],
        bl: [rect[3].x, rect[3].y],
    };
    let mut angle = (rect[1].y - rect[0].y).atan2(rect[1].x - rect[0].x).to_degrees();
    // 方向模 180°：折到 (-90, 90]，再折到 ±45°（条码长边摆水平）。
    while angle > 90.0 {
        angle -= 180.0;
    }
    while angle <= -90.0 {
        angle += 180.0;
    }
    if angle > 45.0 {
        angle -= 90.0;
    } else if angle < -45.0 {
        angle += 90.0;
    }
    Some((quad, angle))
}

/// 四角方向角（tl→tr 边），供透视结果复用。
fn quad_angle_deg(quad: Quad) -> f32 {
    let mut angle = (quad.tr[1] - quad.tl[1])
        .atan2(quad.tr[0] - quad.tl[0])
        .to_degrees();
    while angle > 90.0 {
        angle -= 180.0;
    }
    while angle <= -90.0 {
        angle += 180.0;
    }
    if angle > 45.0 {
        angle -= 90.0;
    } else if angle < -45.0 {
        angle += 90.0;
    }
    angle
}

// ---------------------------------------------------------------------------
// 3. 透视变换：getPerspectiveTransform + warpPerspective
// ---------------------------------------------------------------------------

/// 解 n 元线性方程组（部分主元高斯消元）。
fn solve_linear<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    let n = b.len();
    for col in 0..n {
        let mut pivot = col;
        for row in col + 1..n {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..n {
            let factor = a[row][col] / a[col][col];
            for c in col..n {
                a[row][c] -= factor * a[col][c];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0f64; N];
    for row in (0..n).rev() {
        let mut sum = b[row];
        for col in row + 1..n {
            sum -= a[row][col] * x[col];
        }
        x[row] = sum / a[row][row];
    }
    Some(x)
}

/// OpenCV `getPerspectiveTransform`：4 对点求 3×3 单应矩阵（h33 固定为 1）。
fn get_perspective_transform(quad: Quad, out_w: u32, out_h: u32) -> Option<[f64; 9]> {
    let dst = [
        [0.0f64, 0.0],
        [out_w as f64, 0.0],
        [out_w as f64, out_h as f64],
        [0.0, out_h as f64],
    ];
    let src = quad.as_array();
    let mut a = [[0.0f64; 8]; 8];
    let mut b = [0.0f64; 8];
    for (i, (s, d)) in src.iter().zip(dst.iter()).enumerate() {
        let (x, y) = (s[0] as f64, s[1] as f64);
        let (u, v) = (d[0], d[1]);
        a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y];
        a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y];
        b[2 * i] = u;
        b[2 * i + 1] = v;
    }
    let h = solve_linear(a, b)?;
    Some([
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 1.0,
    ])
}

fn invert_3x3(m: [f64; 9]) -> Option<[f64; 9]> {
    let [a, b, c, d, e, f, g, h, i] = m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    Some([
        (e * i - f * h) * inv_det,
        (c * h - b * i) * inv_det,
        (b * f - c * e) * inv_det,
        (f * g - d * i) * inv_det,
        (a * i - c * g) * inv_det,
        (c * d - a * f) * inv_det,
        (d * h - e * g) * inv_det,
        (b * g - a * h) * inv_det,
        (a * e - b * d) * inv_det,
    ])
}

/// 反向 warp：输出每点经 H⁻¹ 映回输入，双线性采样；越界填白。
fn warp_perspective(src: &RgbaImage, h: &[f64; 9], out_w: u32, out_h: u32) -> RgbaImage {
    let inv = match invert_3x3(*h) {
        Some(inv) => inv,
        None => return RgbaImage::from_pixel(out_w, out_h, image::Rgba([255, 255, 255, 255])),
    };
    let (sw, sh) = src.dimensions();
    RgbaImage::from_fn(out_w, out_h, |x, y| {
        let (u, v) = (x as f64 + 0.5, y as f64 + 0.5);
        let w = inv[6] * u + inv[7] * v + inv[8];
        if w.abs() < 1e-12 {
            return image::Rgba([255, 255, 255, 255]);
        }
        let sx = (inv[0] * u + inv[1] * v + inv[2]) / w;
        let sy = (inv[3] * u + inv[4] * v + inv[5]) / w;
        sample_bilinear(src, sx - 0.5, sy - 0.5)
    })
}

fn sample_bilinear(src: &RgbaImage, x: f64, y: f64) -> image::Rgba<u8> {
    let (w, h) = src.dimensions();
    if x < 0.0 || y < 0.0 || x > (w - 1) as f64 || y > (h - 1) as f64 {
        return image::Rgba([255, 255, 255, 255]);
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let get = |px: u32, py: u32| -> [f64; 4] {
        let p = src.get_pixel(px, py);
        [p[0] as f64, p[1] as f64, p[2] as f64, p[3] as f64]
    };
    let (p00, p10) = (get(x0, y0), get(x1, y0));
    let (p01, p11) = (get(x0, y1), get(x1, y1));
    let mut out = [0u8; 4];
    for c in 0..4 {
        let top = p00[c] * (1.0 - fx) + p10[c] * fx;
        let bottom = p01[c] * (1.0 - fx) + p11[c] * fx;
        out[c] = (top * (1.0 - fy) + bottom * fy).clamp(0.0, 255.0) as u8;
    }
    image::Rgba(out)
}

// ---------------------------------------------------------------------------
// 4. 旋转校正：getRotationMatrix2D + warpAffine
// ---------------------------------------------------------------------------

/// OpenCV `getRotationMatrix2D` 同构矩阵（正角度逆时针，图像坐标原点左上）。
fn rotation_matrix(cx: f64, cy: f64, angle_deg: f64) -> [f64; 6] {
    let angle = angle_deg.to_radians();
    let (s, c) = angle.sin_cos();
    [
        c,
        s,
        (1.0 - c) * cx - s * cy,
        -s,
        c,
        s * cx + (1.0 - c) * cy,
    ]
}

fn invert_affine(m: [f64; 6]) -> Option<[f64; 6]> {
    let [a, b, tx, c, d, ty] = m;
    let det = a * d - b * c;
    if det.abs() < 1e-12 {
        return None;
    }
    Some([
        d / det,
        -b / det,
        -(d / det * tx - b / det * ty),
        -c / det,
        a / det,
        -(-c / det * tx + a / det * ty),
    ])
}

fn rotated_size(w: u32, h: u32, angle_deg: f64) -> (u32, u32) {
    let angle = angle_deg.to_radians();
    let (s, c) = (angle.sin().abs(), angle.cos().abs());
    let nw = (h as f64 * s + w as f64 * c).ceil().max(1.0) as u32;
    let nh = (h as f64 * c + w as f64 * s).ceil().max(1.0) as u32;
    (nw, nh)
}

/// 绕图心旋转并扩画布，平移使四角都落在画布内，反向 warp + 双线性采样。
fn rotate_warp(src: &RgbaImage, angle_deg: f32, out_w: u32, out_h: u32) -> RgbaImage {
    let (w, h) = src.dimensions();
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let mut m = rotation_matrix(cx, cy, angle_deg as f64);
    // 把旋转中心的落点挪到新画布中心，避免图像被裁掉一角。
    m[2] += out_w as f64 / 2.0 - cx;
    m[5] += out_h as f64 / 2.0 - cy;
    let inv = match invert_affine(m) {
        Some(inv) => inv,
        None => return src.clone(),
    };
    RgbaImage::from_fn(out_w, out_h, |x, y| {
        let sx = inv[0] * x as f64 + inv[1] * y as f64 + inv[2];
        let sy = inv[3] * x as f64 + inv[4] * y as f64 + inv[5];
        sample_bilinear(src, sx, sy)
    })
}

// ---------------------------------------------------------------------------
// 5. 测试：加载真实 debug-decodes 图片，验证两套算法效果
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use zedbar::{Image as ZedbarImage, Scanner};

    /// 仓库内固定样本：倾斜的一维码 YOLO 裁剪图。用 CARGO_MANIFEST_DIR 拼绝对路径，
    /// 避免硬编码盘符；样本不存在时跳过而非失败，便于其他环境运行测试。
    fn sample_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/debug-decodes/00000_t1_FAIL-deskew.png")
    }

    fn decode_text(img: &RgbaImage) -> Vec<String> {
        let gray = to_gray(img);
        let (w, h) = gray.dimensions();
        let mut zimage = match ZedbarImage::from_gray(gray.as_raw(), w, h) {
            Ok(image) => image,
            Err(_) => return Vec::new(),
        };
        let mut scanner = Scanner::new();
        scanner
            .scan(&mut zimage)
            .into_symbols()
            .into_iter()
            .filter_map(|symbol| symbol.data_string().map(|s| s.to_string()))
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn save_out(img: &RgbaImage, name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug-rectify");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        img.save(&path).unwrap();
        path
    }

    #[test]
    fn rectify_real_debug_sample_both_algorithms() {
        let path = sample_path();
        if !path.exists() {
            eprintln!("跳过：样本不存在 {}", path.display());
            return;
        }
        let input = image::open(&path).unwrap().to_rgba8();
        let (w, h) = input.dimensions();
        eprintln!("样本：{} ({}x{})", path.display(), w, h);
        eprintln!("原图解码：{:?}", decode_text(&input));

        // 算法 1：透视变换
        let perspective = rectify_by_perspective(&input).expect("透视变换应产出四角");
        eprintln!(
            "透视四角：tl={:?} tr={:?} br={:?} bl={:?}，角度={:.2}°",
            perspective.quad.tl,
            perspective.quad.tr,
            perspective.quad.br,
            perspective.quad.bl,
            perspective.angle_deg
        );
        eprintln!(
            "透视输出：{}x{}，解码：{:?}",
            perspective.image.width(),
            perspective.image.height(),
            decode_text(&perspective.image)
        );
        eprintln!("透视结果已存：{}", save_out(&perspective.image, "perspective.png").display());

        // 算法 2：旋转校正
        let deskew = deskew_by_min_area_rect(&input).expect("旋转校正应产出矩形");
        eprintln!(
            "minAreaRect 角度={:.2}°，输出 {}x{}，解码：{:?}",
            deskew.angle_deg,
            deskew.image.width(),
            deskew.image.height(),
            decode_text(&deskew.image)
        );
        eprintln!("旋转结果已存：{}", save_out(&deskew.image, "min_area_rect.png").display());
    }

    /// 构造已知倾角的合成图，验证两套算法都把长边摆回水平。
    #[test]
    fn rectifies_synthetic_tilted_barcode() {
        use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};

        let base = crate::monitor::decoder::test_util::i25_image("12345670", 3, 96);
        let tilted = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let rgba = RgbaImage::from_fn(tilted.width(), tilted.height(), |x, y| {
            let p = tilted.get_pixel(x, y);
            image::Rgba([p[0], p[1], p[2], 255])
        });

        let perspective = rectify_by_perspective(&rgba).expect("合成图应能取四角");
        let deskew = deskew_by_min_area_rect(&rgba).expect("合成图应能取最小外接矩形");
        eprintln!(
            "合成图：透视角={:.2}°，minAreaRect 角={:.2}°（真值 +12°）",
            perspective.angle_deg, deskew.angle_deg
        );
        // 两种估角都应在真值附近（允许几度误差）。
        assert!(
            (perspective.angle_deg - 12.0).abs() < 6.0,
            "透视估角偏差过大：{}",
            perspective.angle_deg
        );
        assert!(
            (deskew.angle_deg - 12.0).abs() < 6.0,
            "minAreaRect 估角偏差过大：{}",
            deskew.angle_deg
        );
        // 回正图应能被 zedbar 解出原文。
        assert!(
            decode_text(&perspective.image).iter().any(|s| s == "12345670"),
            "透视回正后应可解码：{:?}",
            decode_text(&perspective.image)
        );
        assert!(
            decode_text(&deskew.image).iter().any(|s| s == "12345670"),
            "旋转回正后应可解码：{:?}",
            decode_text(&deskew.image)
        );
    }

    /// 不通过图像内容、直接给四个已知角点，验证单应矩阵数学正确性。
    #[test]
    fn perspective_transform_maps_quad_to_rectangle() {
        let quad = Quad {
            tl: [10.0, 10.0],
            tr: [110.0, 20.0],
            br: [120.0, 90.0],
            bl: [5.0, 70.0],
        };
        let (w, h) = (100, 50);
        let h_mat = get_perspective_transform(quad, w, h).expect("应能解出单应矩阵");
        let inv = invert_3x3(h_mat).expect("矩阵应可逆");
        let map = |x: f64, y: f64| {
            let denom = inv[6] * x + inv[7] * y + inv[8];
            (
                (inv[0] * x + inv[1] * y + inv[2]) / denom,
                (inv[3] * x + inv[4] * y + inv[5]) / denom,
            )
        };
        // 用逆映射验证：标准矩形四角映回源时应落在原四角附近。
        let corners = [(0.0, 0.0), (w as f64, 0.0), (w as f64, h as f64), (0.0, h as f64)];
        let expected = [quad.tl, quad.tr, quad.br, quad.bl];
        for ((x, y), exp) in corners.iter().zip(expected.iter()) {
            let (mx, my) = map(*x, *y);
            assert!(
                (mx - exp[0] as f64).abs() < 1e-3 && (my - exp[1] as f64).abs() < 1e-3,
                "角点映射偏差：got ({mx}, {my}) expect {exp:?}"
            );
        }
    }

    #[test]
    fn otsu_and_affine_are_invertible_on_identity() {
        let img = RgbaImage::from_pixel(8, 8, image::Rgba([128, 128, 128, 255]));
        let gray = to_gray(&img);
        assert_eq!(otsu_level(&gray), 128);
        let m = rotation_matrix(4.0, 4.0, 0.0);
        let inv = invert_affine(m).unwrap();
        for (i, v) in inv.iter().enumerate() {
            assert!((v - m[i]).abs() < 1e-9, "0° 旋转矩阵的逆应等于自身");
        }
    }
}
