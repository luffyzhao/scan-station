//! 基于最小外接矩形的条码旋转校正。
//!
//! 等价于 OpenCV 的 `minAreaRect` → `getRotationMatrix2D` → `warpAffine`
//! 流程，使用项目现有的 `image` / `imageproc` 实现，不依赖 OpenCV C++ 工具链。
//! 输入应是只包含一个条码的 ROI，而不是整张场景图。

#![allow(dead_code)]

use image::{GrayImage, Luma, Rgba, RgbaImage};
use imageproc::distance_transform::Norm;
use imageproc::geometry::min_area_rect;
use imageproc::morphology::dilate;
use imageproc::point::Point;
use imageproc::region_labelling::{Connectivity, connected_components};

#[derive(Debug, Clone)]
pub struct DeskewResult {
    /// 反向旋转并扩大画布后的图片，画布外区域填白。
    pub image: RgbaImage,
    /// 最小外接矩形长边在图像坐标系中的倾角，归一化到 [-90°, 90°]。
    /// 正值表示条码从左到右向下倾斜。
    pub angle_deg: f32,
    /// 最小外接矩形四角，顺序为左上、右上、右下、左下。
    pub rect: [[f32; 2]; 4],
}

/// 用暗色前景点拟合最小外接矩形，再反向旋转使长边水平。
///
/// 条码接近竖直时也保留长边的真实方向，不能把 ±90° 折成短边方向；
/// 否则旋转的是短边，竖向条码校正后仍然竖直。
/// 它只能校正旋转，不能修正近大远小的透视畸变，也无法判断条码是否倒置。
pub fn deskew_by_min_area_rect(input: &RgbaImage) -> Option<DeskewResult> {
    if input.width() < 2 || input.height() < 2 {
        return None;
    }

    let gray = to_gray(input);
    let points = foreground_points(&gray)?;
    let rect = min_area_rect(&points);
    let angle_deg = long_edge_angle(&rect);
    if !angle_deg.is_finite() {
        return None;
    }

    // OpenCV getRotationMatrix2D 的正角度为逆时针。这里 angle_deg 使用
    // 图像坐标中的边方向，因此同角度旋转后，该边的方向角变为 angle - angle = 0。
    let matrix = get_rotation_matrix_2d(
        (input.width() as f64 / 2.0, input.height() as f64 / 2.0),
        angle_deg as f64,
    );
    let image = warp_affine(input, matrix, angle_deg as f64);

    Some(DeskewResult {
        image,
        angle_deg,
        rect: rect.map(|point| [point.x, point.y]),
    })
}

fn to_gray(input: &RgbaImage) -> GrayImage {
    GrayImage::from_fn(input.width(), input.height(), |x, y| {
        let pixel = input.get_pixel(x, y);
        let value = 0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32;
        Luma([value.round().clamp(0.0, 255.0) as u8])
    })
}

/// Otsu 阈值；整图灰度一致时没有可拟合的前景。
fn otsu_threshold(gray: &GrayImage) -> Option<u8> {
    let mut histogram = [0u64; 256];
    for pixel in gray.pixels() {
        histogram[pixel[0] as usize] += 1;
    }

    let total = gray.width() as u64 * gray.height() as u64;
    let sum: f64 = histogram
        .iter()
        .enumerate()
        .map(|(value, &count)| value as f64 * count as f64)
        .sum();
    let mut background_count = 0u64;
    let mut background_sum = 0.0;
    let mut best_variance = 0.0;
    let mut best_threshold = None;

    for (value, &count) in histogram.iter().enumerate() {
        background_count += count;
        background_sum += value as f64 * count as f64;
        let foreground_count = total - background_count;
        if background_count == 0 || foreground_count == 0 {
            continue;
        }
        let background_mean = background_sum / background_count as f64;
        let foreground_mean = (sum - background_sum) / foreground_count as f64;
        let variance = background_count as f64
            * foreground_count as f64
            * (background_mean - foreground_mean).powi(2);
        if variance > best_variance {
            best_variance = variance;
            best_threshold = Some(value as u8);
        }
    }
    best_threshold
}

fn foreground_points(gray: &GrayImage) -> Option<Vec<Point<f32>>> {
    let threshold = otsu_threshold(gray)?;
    let binary = GrayImage::from_fn(gray.width(), gray.height(), |x, y| {
        Luma([if gray.get_pixel(x, y)[0] <= threshold {
            255
        } else {
            0
        }])
    });

    // 先膨胀把相邻黑条连成一个组件，再排除接触 ROI 边缘的组件。
    // 实际 YOLO 截图常带入桌面、手指等深色背景；不做这一步时，这些贴边
    // 像素会把 minAreaRect 拉成整张图，得到 0°。最后仍取原二值图的点，
    // 不让膨胀扩大条码的真实边界。
    let radius = (gray.width().min(gray.height()) / 80).clamp(4, 8) as u8;
    let connected = dilate(&binary, Norm::L1, radius);
    let labels = connected_components(&connected, Connectivity::Eight, Luma([0]));
    let max_label = labels.pixels().map(|pixel| pixel[0]).max().unwrap_or(0);
    let mut areas = vec![0u32; max_label as usize + 1];
    let mut touches_border = vec![false; areas.len()];
    let last_x = gray.width() - 1;
    let last_y = gray.height() - 1;
    for (x, y, pixel) in labels.enumerate_pixels() {
        let label = pixel[0] as usize;
        if label == 0 {
            continue;
        }
        areas[label] += 1;
        if x == 0 || y == 0 || x == last_x || y == last_y {
            touches_border[label] = true;
        }
    }
    let selected = (1..=max_label as usize)
        .filter(|&label| !touches_border[label])
        .max_by_key(|&label| areas[label]);

    let all_points: Vec<_> = binary
        .enumerate_pixels()
        .filter(|(_, _, pixel)| pixel[0] > 0)
        .map(|(x, y, _)| Point::new(x as f32, y as f32))
        .collect();
    if all_points.len() < 4 {
        return None;
    }
    let Some(selected) = selected else {
        return Some(all_points);
    };
    let points: Vec<_> = all_points
        .iter()
        .filter(|point| labels.get_pixel(point.x as u32, point.y as u32)[0] as usize == selected)
        .copied()
        .collect();
    // 贴边内容被排除后，最大内部组件也可能只是零星噪点；此时回退到全部
    // 前景点，不能让一个过小的组件使整条 ROI 无法校正。
    if points.len() >= 4 {
        Some(points)
    } else {
        Some(all_points)
    }
}

/// imageproc 按左上、右上、右下、左下返回四角。
/// 顶边是短边时改用右侧长边，方向模 180° 折算到 [-90°, 90°]。
/// 不能再折算到 ±45°：那会把竖直长边的方向替换成短边方向。
fn long_edge_angle(rect: &[Point<f32>; 4]) -> f32 {
    let edge = |from: usize, to: usize| {
        let dx = rect[to].x - rect[from].x;
        let dy = rect[to].y - rect[from].y;
        (dx, dy, dx.hypot(dy))
    };
    let top = edge(0, 1);
    let right = edge(1, 2);
    let (dx, dy, _) = if top.2 >= right.2 { top } else { right };
    let mut angle = dy.atan2(dx).to_degrees();
    while angle > 90.0 {
        angle -= 180.0;
    }
    while angle < -90.0 {
        angle += 180.0;
    }
    angle
}

/// 与 OpenCV `getRotationMatrix2D` 相同的 2×3 仿射矩阵。
fn get_rotation_matrix_2d(center: (f64, f64), angle_deg: f64) -> [f64; 6] {
    let angle = angle_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let (cx, cy) = center;
    [
        cos,
        sin,
        (1.0 - cos) * cx - sin * cy,
        -sin,
        cos,
        sin * cx + (1.0 - cos) * cy,
    ]
}

fn invert_affine(matrix: [f64; 6]) -> Option<[f64; 6]> {
    let [a, b, tx, c, d, ty] = matrix;
    let determinant = a * d - b * c;
    if determinant.abs() < 1e-12 {
        return None;
    }
    let ia = d / determinant;
    let ib = -b / determinant;
    let ic = -c / determinant;
    let id = a / determinant;
    Some([ia, ib, -(ia * tx + ib * ty), ic, id, -(ic * tx + id * ty)])
}

/// 扩大输出画布，平移旋转中心后用逆矩阵采样，对应 OpenCV 的反向 warp。
fn warp_affine(input: &RgbaImage, mut matrix: [f64; 6], angle_deg: f64) -> RgbaImage {
    let (width, height) = input.dimensions();
    let radians = angle_deg.to_radians();
    let sin = radians.sin().abs();
    let cos = radians.cos().abs();
    let output_width = (width as f64 * cos + height as f64 * sin).ceil().max(1.0) as u32;
    let output_height = (width as f64 * sin + height as f64 * cos).ceil().max(1.0) as u32;

    matrix[2] += (output_width as f64 - width as f64) / 2.0;
    matrix[5] += (output_height as f64 - height as f64) / 2.0;
    let inverse = invert_affine(matrix).unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);

    RgbaImage::from_fn(output_width, output_height, |x, y| {
        let source_x = inverse[0] * x as f64 + inverse[1] * y as f64 + inverse[2];
        let source_y = inverse[3] * x as f64 + inverse[4] * y as f64 + inverse[5];
        sample_bilinear(input, source_x, source_y)
    })
}

/// 沿 OBB 自身的两条轴向四边各外扩 padding 像素，保持旋转角不变。
pub fn expand_obb(corners: [[f32; 2]; 4], padding: f32) -> Option<[[f32; 2]; 4]> {
    if !padding.is_finite()
        || padding < 0.0
        || !corners.iter().flatten().all(|value| value.is_finite())
    {
        return None;
    }
    let edge_x = [corners[1][0] - corners[2][0], corners[1][1] - corners[2][1]];
    let edge_y = [corners[3][0] - corners[2][0], corners[3][1] - corners[2][1]];
    let width = edge_x[0].hypot(edge_x[1]);
    let height = edge_y[0].hypot(edge_y[1]);
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let ux = [edge_x[0] / width * padding, edge_x[1] / width * padding];
    let uy = [edge_y[0] / height * padding, edge_y[1] / height * padding];
    Some([
        [corners[0][0] + ux[0] + uy[0], corners[0][1] + ux[1] + uy[1]],
        [corners[1][0] + ux[0] - uy[0], corners[1][1] + ux[1] - uy[1]],
        [corners[2][0] - ux[0] - uy[0], corners[2][1] - ux[1] - uy[1]],
        [corners[3][0] - ux[0] + uy[0], corners[3][1] - ux[1] + uy[1]],
    ])
}

/// 按 Ultralytics OBB 四角点裁剪并拉直图像。
/// 角点顺序为右下、右上、左上、左下；输出长宽分别沿原 OBB 的 w/h 边。
/// 仅用于调试图片展示，实际解码 ROI 仍需保留一维码静区。
pub fn crop_obb(input: &RgbaImage, corners: [[f32; 2]; 4]) -> Option<RgbaImage> {
    if !corners.iter().flatten().all(|value| value.is_finite()) {
        return None;
    }
    let top_left = corners[2];
    let top_right = corners[1];
    let bottom_left = corners[3];
    let edge_x = [top_right[0] - top_left[0], top_right[1] - top_left[1]];
    let edge_y = [bottom_left[0] - top_left[0], bottom_left[1] - top_left[1]];
    let width = edge_x[0].hypot(edge_x[1]);
    let height = edge_y[0].hypot(edge_y[1]);
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let output_width = width.ceil() as u32;
    let output_height = height.ceil() as u32;

    Some(RgbaImage::from_fn(output_width, output_height, |x, y| {
        let u = x as f32 / output_width as f32;
        let v = y as f32 / output_height as f32;
        let source_x = top_left[0] + u * edge_x[0] + v * edge_y[0];
        let source_y = top_left[1] + u * edge_x[1] + v * edge_y[1];
        sample_bilinear(input, source_x as f64, source_y as f64)
    }))
}

fn sample_bilinear(input: &RgbaImage, x: f64, y: f64) -> Rgba<u8> {
    let white = Rgba([255, 255, 255, 255]);
    if x < 0.0
        || y < 0.0
        || x > input.width().saturating_sub(1) as f64
        || y > input.height().saturating_sub(1) as f64
    {
        return white;
    }

    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(input.width() - 1);
    let y1 = (y0 + 1).min(input.height() - 1);
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let pixels = [
        input.get_pixel(x0, y0),
        input.get_pixel(x1, y0),
        input.get_pixel(x0, y1),
        input.get_pixel(x1, y1),
    ];
    let weights = [
        (1.0 - fx) * (1.0 - fy),
        fx * (1.0 - fy),
        (1.0 - fx) * fy,
        fx * fy,
    ];
    let mut output = [0u8; 4];
    for channel in 0..4 {
        output[channel] = pixels
            .iter()
            .zip(weights)
            .map(|(pixel, weight)| pixel[channel] as f64 * weight)
            .sum::<f64>()
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    Rgba(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;
    use std::path::{Path, PathBuf};
    use zedbar::{Image as ZedbarImage, Scanner};

    fn decode_text(image: &RgbaImage) -> Vec<String> {
        let gray = DynamicImage::ImageRgba8(image.clone()).to_luma8();
        let (width, height) = gray.dimensions();
        let mut zedbar_image = ZedbarImage::from_gray(gray.as_raw(), width, height).unwrap();
        Scanner::new()
            .scan(&mut zedbar_image)
            .into_symbols()
            .into_iter()
            .filter_map(|symbol| symbol.data_string().map(str::to_owned))
            .collect()
    }

    fn debug_rotation_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug-rotation")
    }

    /// 批量处理 debug-rotation 根目录的全部 PNG/JPEG，结果按原文件名写入
    /// corrected 子目录。输出与输入分离，重复运行不会递归处理校正结果。
    /// 本地调试样本不在仓库中，目录不存在或没有图片时跳过。
    #[test]
    fn deskews_all_debug_rotation_images() {
        let input_dir = debug_rotation_dir();
        if !input_dir.is_dir() {
            tracing::debug!("跳过真实图片测试，目录不存在：{}", input_dir.display());
            return;
        }
        let output_dir = input_dir.join("corrected");
        std::fs::create_dir_all(&output_dir).unwrap();

        let mut paths: Vec<PathBuf> = std::fs::read_dir(&input_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            matches!(
                                extension.to_ascii_lowercase().as_str(),
                                "png" | "jpg" | "jpeg"
                            )
                        })
            })
            .collect();
        paths.sort();
        if paths.is_empty() {
            tracing::debug!(
                "跳过真实图片测试，目录中没有 PNG/JPEG：{}",
                input_dir.display()
            );
            return;
        }

        let total = paths.len();
        let mut processed = 0usize;
        let mut decoded = 0usize;
        for path in paths {
            let input = image::open(&path)
                .unwrap_or_else(|error| panic!("读取测试图片 {} 失败：{error}", path.display()))
                .to_rgba8();
            let before = decode_text(&input);
            let Some(result) = deskew_by_min_area_rect(&input) else {
                tracing::debug!("\n输入：{}\n未能提取最小外接矩形，跳过", path.display());
                continue;
            };
            let after = decode_text(&result.image);
            let residual = deskew_by_min_area_rect(&result.image).map(|result| result.angle_deg);
            let output = output_dir.join(path.file_name().unwrap());
            result.image.save(&output).unwrap();

            tracing::debug!(
                "\n输入：{}（{}×{}）",
                path.display(),
                input.width(),
                input.height()
            );
            tracing::debug!("最小外接矩形：{:?}", result.rect);
            match residual {
                Some(residual) => tracing::debug!(
                    "检测倾角：{:.3}°，校正后残余倾角：{residual:.3}°",
                    result.angle_deg
                ),
                None => tracing::debug!("检测倾角：{:.3}°，校正图无法二次估角", result.angle_deg),
            }
            tracing::debug!(
                "输出：{}（{}×{}）",
                output.display(),
                result.image.width(),
                result.image.height()
            );
            tracing::debug!("校正前解码：{before:?}");
            tracing::debug!("校正后解码：{after:?}");

            assert!(result.angle_deg.is_finite());
            assert!(output.is_file());
            processed += 1;
            decoded += usize::from(!after.is_empty());
        }
        tracing::debug!("\n批量完成：{processed}/{total} 张已输出，{decoded} 张校正后可解码");
        assert!(processed > 0, "目录中的真实图片都未能提取最小外接矩形");
    }

    /// 已知 +12° 顺时针倾角的合成条码，回正后必须恢复可读。
    #[test]
    fn deskews_synthetic_barcode_and_recovers_text() {
        use crate::test_util::i25_image;
        use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};

        let base = i25_image("12345670", 3, 96);
        let tilted = rotate_about_center(
            &base,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let input = DynamicImage::ImageRgb8(tilted).to_rgba8();
        let result = deskew_by_min_area_rect(&input).expect("合成条码应能拟合矩形");

        assert!(
            (result.angle_deg - 12.0).abs() < 2.0,
            "检测角度应接近 +12°，实际为 {}°",
            result.angle_deg
        );
        assert!(
            decode_text(&result.image)
                .iter()
                .any(|text| text == "12345670"),
            "回正后应解出原文，实际：{:?}",
            decode_text(&result.image)
        );
    }

    #[test]
    fn deskews_portrait_barcode_to_landscape_and_recovers_text() {
        use crate::test_util::i25_image;
        use imageproc::geometric_transformations::{
            Border, Interpolation, rotate_about_center, rotate90,
        };

        let portrait = rotate90(&i25_image("12345670", 3, 96));
        let tilted = rotate_about_center(
            &portrait,
            12.0f32.to_radians(),
            Interpolation::Nearest,
            Border::Constant(image::Rgb([255, 255, 255])),
        );
        let input = DynamicImage::ImageRgb8(tilted).to_rgba8();
        let result = deskew_by_min_area_rect(&input).expect("竖向条码应能拟合矩形");
        tracing::debug!(
            "竖向合成图：{}×{}，矩形={:?}",
            input.width(),
            input.height(),
            result.rect
        );

        // 竖直长边为 90°，再顺时针倾斜 12° 后为 102°，模 180° 即 -78°。
        assert!(
            (result.angle_deg + 78.0).abs() < 2.0,
            "检测角度应接近 -78°，实际为 {}°",
            result.angle_deg
        );
        assert!(result.image.width() > result.image.height());
        assert!(
            decode_text(&result.image)
                .iter()
                .any(|text| text == "12345670"),
            "竖向条码回正后应解出原文，实际：{:?}",
            decode_text(&result.image)
        );
    }

    #[test]
    fn crops_obb_along_its_own_axes() {
        let mut input = RgbaImage::from_pixel(40, 40, Rgba([255, 255, 255, 255]));
        for y in 10..30 {
            for x in 15..25 {
                input.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        // w=20、h=10、旋转 90°：原图中的竖直区域应拉直为横向 20×10。
        let corners = [[15.0, 30.0], [25.0, 30.0], [25.0, 10.0], [15.0, 10.0]];
        let output = crop_obb(&input, corners).expect("有效 OBB 应可裁剪");
        assert_eq!(output.dimensions(), (20, 10));
        assert_eq!(output.get_pixel(10, 5).0, [255, 0, 0, 255]);
    }

    #[test]
    fn expands_obb_by_ten_pixels_on_each_side() {
        let corners = [[30.0, 20.0], [30.0, 10.0], [10.0, 10.0], [10.0, 20.0]];
        let expanded = expand_obb(corners, 10.0).unwrap();
        assert_eq!(
            expanded,
            [[40.0, 30.0], [40.0, 0.0], [0.0, 0.0], [0.0, 30.0]]
        );
    }

    #[test]
    fn blank_image_has_no_foreground_rectangle() {
        let blank = RgbaImage::from_pixel(40, 20, Rgba([255, 255, 255, 255]));
        assert!(deskew_by_min_area_rect(&blank).is_none());
    }
}
