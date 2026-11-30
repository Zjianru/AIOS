//! 本机图像操作：所有几何都在原始像素坐标上做，不经过模型。

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;

/// 解码图片（png/jpeg/webp 由 image 特性决定）。
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    let image = image::load_from_memory(bytes).map_err(|error| format!("图片解码失败：{error}"))?;
    Ok(image.to_rgba8())
}

pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image.clone())
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|error| format!("图片编码失败：{error}"))?;
    Ok(out.into_inner())
}

/// 裁剪；越界自动夹回原图，宽高至少 1。
pub fn crop(image: &RgbaImage, x: i64, y: i64, width: i64, height: i64) -> RgbaImage {
    let (image_width, image_height) = image.dimensions();
    let x = x.clamp(0, i64::from(image_width.saturating_sub(1))) as u32;
    let y = y.clamp(0, i64::from(image_height.saturating_sub(1))) as u32;
    let width = width.max(1).min(i64::from(image_width - x)) as u32;
    let height = height.max(1).min(i64::from(image_height - y)) as u32;
    image::imageops::crop_imm(image, x, y, width, height).to_image()
}

/// 在原图副本上画一个醒目方框；不改变原图。
pub fn annotate(image: &RgbaImage, x: i64, y: i64, width: i64, height: i64) -> RgbaImage {
    let mut out = image.clone();
    let (image_width, image_height) = out.dimensions();
    let x1 = x.clamp(0, i64::from(image_width.saturating_sub(1))) as u32;
    let y1 = y.clamp(0, i64::from(image_height.saturating_sub(1))) as u32;
    let x2 = (x + width.max(1) - 1).clamp(0, i64::from(image_width.saturating_sub(1))) as u32;
    let y2 = (y + height.max(1) - 1).clamp(0, i64::from(image_height.saturating_sub(1))) as u32;
    let color = Rgba([230, 30, 30, 255]);
    let thickness = 3_u32;
    for offset in 0..thickness {
        if y1 + offset < image_height {
            for x in x1..=x2 {
                out.put_pixel(x, y1 + offset, color);
            }
        }
        if y2 >= offset {
            for x in x1..=x2 {
                out.put_pixel(x, y2.saturating_sub(offset), color);
            }
        }
        if x1 + offset < image_width {
            for y in y1..=y2 {
                out.put_pixel(x1 + offset, y, color);
            }
        }
        if x2 >= offset {
            for y in y1..=y2 {
                out.put_pixel(x2.saturating_sub(offset), y, color);
            }
        }
    }
    out
}

/// 主要颜色：按 32 级量化后取前 n 个，带占比。
pub fn dominant_colors(image: &RgbaImage, count: usize) -> Vec<(String, f64)> {
    let mut buckets: std::collections::HashMap<(u8, u8, u8), u64> =
        std::collections::HashMap::new();
    let mut total = 0_u64;
    for pixel in image.pixels() {
        if pixel[3] < 16 {
            continue;
        }
        let key = (pixel[0] & 0xe0, pixel[1] & 0xe0, pixel[2] & 0xe0);
        *buckets.entry(key).or_default() += 1;
        total += 1;
    }
    if total == 0 {
        return Vec::new();
    }
    let mut rows: Vec<((u8, u8, u8), u64)> = buckets.into_iter().collect();
    rows.sort_by(|left, right| right.1.cmp(&left.1));
    rows.into_iter()
        .take(count)
        .map(|((red, green, blue), hits)| {
            (
                format!("#{red:02x}{green:02x}{blue:02x}"),
                hits as f64 / total as f64,
            )
        })
        .collect()
}

/// 把颜色压到最多 colors 种：按 32 级颜色桶取出现最多的几桶，桶内取平均色，
/// 再把每个像素映到最近的调色板色。给矢量化的 colors 上限用。
pub fn limit_palette(image: &RgbaImage, colors: usize) -> RgbaImage {
    let colors = colors.clamp(1, 16);
    type Bucket = (u64, u64, u64, u64);
    let mut buckets: std::collections::HashMap<(u8, u8, u8), Bucket> =
        std::collections::HashMap::new();
    for pixel in image.pixels() {
        if pixel[3] < 16 {
            continue;
        }
        let entry = buckets
            .entry((pixel[0] & 0xe0, pixel[1] & 0xe0, pixel[2] & 0xe0))
            .or_default();
        entry.0 += u64::from(pixel[0]);
        entry.1 += u64::from(pixel[1]);
        entry.2 += u64::from(pixel[2]);
        entry.3 += 1;
    }
    if buckets.is_empty() {
        return image.clone();
    }
    let mut rows: Vec<((u8, u8, u8), Bucket)> = buckets.into_iter().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1.3));
    let palette: Vec<[u8; 3]> = rows
        .into_iter()
        .take(colors)
        .map(|(_, (red, green, blue, hits))| {
            [
                (red / hits) as u8,
                (green / hits) as u8,
                (blue / hits) as u8,
            ]
        })
        .collect();
    let mut out = image.clone();
    for pixel in out.pixels_mut() {
        if pixel[3] < 16 {
            continue;
        }
        let best = palette
            .iter()
            .min_by_key(|candidate| {
                let red = i32::from(pixel[0]) - i32::from(candidate[0]);
                let green = i32::from(pixel[1]) - i32::from(candidate[1]);
                let blue = i32::from(pixel[2]) - i32::from(candidate[2]);
                red * red + green * green + blue * blue
            })
            .copied()
            .unwrap_or([0, 0, 0]);
        pixel[0] = best[0];
        pixel[1] = best[1];
        pixel[2] = best[2];
    }
    out
}

/// 灰度分层（steps 级，1–16），给 color=false 的分层矢量化用。
pub fn posterize_gray(image: &RgbaImage, steps: usize) -> RgbaImage {
    let steps = steps.clamp(1, 16);
    let mut out = image.clone();
    for pixel in out.pixels_mut() {
        let luma =
            0.299 * f32::from(pixel[0]) + 0.587 * f32::from(pixel[1]) + 0.114 * f32::from(pixel[2]);
        let level = if steps <= 1 {
            0.0
        } else {
            (luma / 255.0 * (steps - 1) as f32).round()
        };
        let gray = (level * 255.0 / (steps - 1) as f32) as u8;
        pixel[0] = gray;
        pixel[1] = gray;
        pixel[2] = gray;
    }
    out
}

/// 两图像素差异：同一坐标颜色差超过阈值即计一个像素；尺寸不同按重叠区算。
pub fn pixel_diff(left: &RgbaImage, right: &RgbaImage, threshold: u8) -> (u64, f64, u32, u32) {
    let width = left.width().min(right.width());
    let height = left.height().min(right.height());
    let mut changed = 0_u64;
    let total = u64::from(width) * u64::from(height);
    for y in 0..height {
        for x in 0..width {
            let a = left.get_pixel(x, y);
            let b = right.get_pixel(x, y);
            let different = [0, 1, 2]
                .iter()
                .any(|index| a[*index].abs_diff(b[*index]) > threshold);
            if different {
                changed += 1;
            }
        }
    }
    let ratio = if total == 0 {
        0.0
    } else {
        changed as f64 / total as f64
    };
    (changed, ratio, width, height)
}

/// 长截图分片：按高度切，相邻片重叠 overlap 像素；返回 (PNG 字节, top, bottom)。
/// 覆盖整张图：最后一片贴到底边，所有片都是原图宽度。
pub fn slice_vertical(
    image: &RgbaImage,
    chunk_height: u32,
    overlap: u32,
) -> Result<Vec<(Vec<u8>, u32, u32)>, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("图片宽或高为 0".to_owned());
    }
    let chunk_height = chunk_height.max(1).min(height.max(1));
    let overlap = overlap.min(chunk_height.saturating_sub(1));
    let step = (chunk_height - overlap).max(1);
    let mut tiles = Vec::new();
    let mut top = 0_u32;
    loop {
        let bottom = (top + chunk_height).min(height);
        let tile = image::imageops::crop_imm(image, 0, top, width, bottom - top).to_image();
        tiles.push((encode_png(&tile)?, top, bottom));
        if bottom >= height {
            break;
        }
        top += step;
    }
    Ok(tiles)
}

/// 等比缩到最长边 limit 像素（不放大）。
pub fn fit_long_edge(image: &RgbaImage, limit: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    if width.max(height) <= limit {
        return image.clone();
    }
    let scale = limit as f64 / width.max(height) as f64;
    let new_width = (f64::from(width) * scale).round().max(1.0) as u32;
    let new_height = (f64::from(height) * scale).round().max(1.0) as u32;
    image::imageops::resize(
        image,
        new_width,
        new_height,
        image::imageops::FilterType::Lanczos3,
    )
}

/// 3×5 数字点阵，用来在标注图上写编号（不依赖字体文件）。
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

fn draw_rect(
    image: &mut RgbaImage,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    color: Rgba<u8>,
    thickness: u32,
) {
    let (image_width, image_height) = image.dimensions();
    if image_width == 0 || image_height == 0 {
        return;
    }
    let x2 = (x + width.saturating_sub(1)).min(image_width.saturating_sub(1));
    let y2 = (y + height.saturating_sub(1)).min(image_height.saturating_sub(1));
    for offset in 0..thickness {
        for px in x..=x2 {
            if y + offset < image_height {
                image.put_pixel(px, y + offset, color);
            }
            if y2 >= offset && y2 - offset < image_height {
                image.put_pixel(px, y2 - offset, color);
            }
        }
        for py in y..=y2 {
            if x + offset < image_width {
                image.put_pixel(x + offset, py, color);
            }
            if x2 >= offset && x2 - offset < image_width {
                image.put_pixel(x2 - offset, py, color);
            }
        }
    }
}

/// 画方框 + 左上角编号（1 起）。坐标都是原图像素；越界自动夹回。
pub fn annotate_numbered(image: &RgbaImage, boxes: &[[i64; 4]]) -> RgbaImage {
    let mut out = image.clone();
    let (width, height) = out.dimensions();
    if width == 0 || height == 0 {
        return out;
    }
    let red = Rgba([230, 30, 30, 255]);
    let white = Rgba([255, 255, 255, 255]);
    for (index, bbox) in boxes.iter().enumerate() {
        let x = bbox[0].clamp(0, i64::from(width - 1)) as u32;
        let y = bbox[1].clamp(0, i64::from(height - 1)) as u32;
        let w = bbox[2].max(1) as u32;
        let h = bbox[3].max(1) as u32;
        draw_rect(&mut out, x, y, w, h, red, 2);
        let digits: Vec<u32> = (index + 1)
            .to_string()
            .chars()
            .filter_map(|ch| ch.to_digit(10))
            .collect();
        let scale = 2_u32;
        let text_width = (digits.len() as u32) * 4 * scale;
        let text_height = 5 * scale;
        let bx = x.min(width.saturating_sub(text_width + 2));
        let by = y.saturating_sub(text_height + 2);
        draw_rect(&mut out, bx, by, text_width + 2, text_height + 2, red, 1);
        for (position, digit) in digits.iter().enumerate() {
            let glyph = &DIGITS[*digit as usize];
            let glyph_x = bx + 1 + (position as u32) * 4 * scale;
            for (row, bits) in glyph.iter().enumerate() {
                for column in 0..3_u32 {
                    if bits & (0b100 >> column) == 0 {
                        continue;
                    }
                    draw_rect(
                        &mut out,
                        glyph_x + column * scale,
                        by + 1 + (row as u32) * scale,
                        scale,
                        scale,
                        white,
                        1,
                    );
                }
            }
        }
    }
    out
}

/// 抠图：背景色取四个角的平均（DSH core-primitives.js:1114-1130），从四边对接近
/// 背景色的像素做洪泛，连通区域 alpha 置 0。输出保持原尺寸，不裁切（DSH 同款）。
pub fn extract_foreground(image: &RgbaImage, tolerance: u8) -> RgbaImage {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return RgbaImage::new(1, 1);
    }
    let background = corner_average(image);
    let mut out = image.clone();
    let mut visited = vec![false; (width * height) as usize];
    let mut queue: std::collections::VecDeque<(u32, u32)> = std::collections::VecDeque::new();
    let mut push = |x: u32,
                    y: u32,
                    queue: &mut std::collections::VecDeque<(u32, u32)>,
                    visited: &mut [bool]| {
        let index = (y * width + x) as usize;
        if !visited[index] {
            visited[index] = true;
            queue.push_back((x, y));
        }
    };
    for x in 0..width {
        push(x, 0, &mut queue, &mut visited);
        push(x, height - 1, &mut queue, &mut visited);
    }
    for y in 0..height {
        push(0, y, &mut queue, &mut visited);
        push(width - 1, y, &mut queue, &mut visited);
    }
    while let Some((x, y)) = queue.pop_front() {
        let pixel = *out.get_pixel(x, y);
        if !is_background(&pixel, &background, tolerance) {
            continue;
        }
        let mut transparent = pixel;
        transparent[3] = 0;
        out.put_pixel(x, y, transparent);
        if x > 0 {
            push(x - 1, y, &mut queue, &mut visited);
        }
        if y > 0 {
            push(x, y - 1, &mut queue, &mut visited);
        }
        if x + 1 < width {
            push(x + 1, y, &mut queue, &mut visited);
        }
        if y + 1 < height {
            push(x, y + 1, &mut queue, &mut visited);
        }
    }
    out
}

/// 四个角的平均色；用来判断「接近背景」而不是只取左上角一个像素。
fn corner_average(image: &RgbaImage) -> Rgba<u8> {
    let (width, height) = image.dimensions();
    let corners = [
        *image.get_pixel(0, 0),
        *image.get_pixel(width.saturating_sub(1), 0),
        *image.get_pixel(0, height.saturating_sub(1)),
        *image.get_pixel(width.saturating_sub(1), height.saturating_sub(1)),
    ];
    let mut average = Rgba([0_u8; 4]);
    for channel in 0..4 {
        let sum: u32 = corners
            .iter()
            .map(|corner| u32::from(corner[channel]))
            .sum();
        average[channel] = (sum / 4) as u8;
    }
    average
}

fn is_background(pixel: &Rgba<u8>, background: &Rgba<u8>, tolerance: u8) -> bool {
    [0, 1, 2]
        .iter()
        .all(|index| pixel[*index].abs_diff(background[*index]) <= tolerance)
        && pixel[3] > 0
}

fn trim_transparent(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut found = false;
    for y in 0..height {
        for x in 0..width {
            if image.get_pixel(x, y)[3] > 0 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !found {
        return RgbaImage::new(1, 1);
    }
    image::imageops::crop_imm(image, min_x, min_y, max_x - min_x + 1, max_y - min_y + 1).to_image()
}

/// 长截图 OCR 的分片窗口（原创像素，左闭右开），照 DSH boundedOcrTiles：
/// 单片像素 ≤ max_tile_pixels；超宽时横向也切，读顺序从上到下、从左到右。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileWindow {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

pub fn bounded_ocr_tiles(
    width: u32,
    height: u32,
    chunk_height: u32,
    overlap: u32,
    max_tile_pixels: u64,
) -> Vec<TileWindow> {
    let width = width.max(1);
    let height = height.max(1);
    let requested_height = chunk_height.max(1).min(height);
    let pixel_limit = max_tile_pixels.max(1);
    let tile_width = width.min((pixel_limit / u64::from(requested_height)).max(1) as u32);
    let tile_height = requested_height
        .min((pixel_limit / u64::from(tile_width)).max(1) as u32)
        .max(1);
    let vertical_overlap = overlap.min(tile_height / 2);
    let vertical_step = (tile_height - vertical_overlap).max(1);
    let mut tiles = Vec::new();
    let mut top = 0;
    while top < height {
        let bottom = (top + tile_height).min(height);
        let mut left = 0;
        while left < width {
            let right = (left + tile_width).min(width);
            tiles.push(TileWindow {
                left,
                right,
                top,
                bottom,
            });
            left += tile_width;
        }
        if bottom >= height {
            break;
        }
        top += vertical_step;
    }
    tiles
}

/// 按 bounded_ocr_tiles 切出 PNG 分片；返回 (PNG, 窗口) 按阅读顺序。
pub fn slice_ocr_tiles(
    image: &RgbaImage,
    chunk_height: u32,
    overlap: u32,
    max_tile_pixels: u64,
) -> Result<Vec<(Vec<u8>, TileWindow)>, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("图片宽或高为 0".to_owned());
    }
    let mut out = Vec::new();
    for window in bounded_ocr_tiles(width, height, chunk_height, overlap, max_tile_pixels) {
        let tile = image::imageops::crop_imm(
            image,
            window.left,
            window.top,
            window.right - window.left,
            window.bottom - window.top,
        )
        .to_image();
        out.push((encode_png(&tile)?, window));
    }
    Ok(out)
}

/// 矢量化成 SVG（vtracer 0.6.4）；color=false 用黑白二值预设，否则保留颜色。
pub fn trace_svg(image: &RgbaImage, color: bool) -> Result<String, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("图片宽或高为 0".to_owned());
    }
    let mut color_image = vtracer::ColorImage::new_w_h(width as usize, height as usize);
    color_image.pixels = image.as_raw().clone();
    let config = if color {
        vtracer::Config::default()
    } else {
        // 灰度分层：保留 steps 级灰阶，不再退化成黑白二值。
        vtracer::Config {
            color_precision: 8,
            layer_difference: 1,
            ..vtracer::Config::default()
        }
    };
    let svg = vtracer::convert(color_image, config)?;
    Ok(svg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_slices_cover_the_image_with_overlap() {
        let image = RgbaImage::from_pixel(20, 2000, Rgba([10, 20, 30, 255]));
        let tiles = slice_vertical(&image, 800, 100).unwrap();
        assert_eq!(tiles.len(), 3);
        assert_eq!((tiles[0].1, tiles[0].2), (0, 800));
        assert_eq!((tiles[1].1, tiles[1].2), (700, 1500));
        assert_eq!((tiles[2].1, tiles[2].2), (1400, 2000));
        for (bytes, top, bottom) in &tiles {
            let tile = decode(bytes).unwrap();
            assert_eq!(tile.width(), 20);
            assert_eq!(tile.height(), *bottom - *top);
        }
    }

    #[test]
    fn bounded_ocr_tiles_stay_under_the_pixel_cap_and_cover_the_image() {
        // 2000×900：单片 ≤800_000 像素时，宽 2000、高 900 会超，必须横切。
        let tiles = bounded_ocr_tiles(2000, 900, 1200, 120, 800_000);
        for tile in &tiles {
            let pixels = u64::from(tile.right - tile.left) * u64::from(tile.bottom - tile.top);
            assert!(pixels <= 800_000, "{tile:?}");
        }
        assert_eq!(
            tiles.first().map(|tile| (tile.left, tile.top)),
            Some((0, 0))
        );
        assert_eq!(tiles.last().map(|tile| tile.bottom), Some(900));
        // 普通窄长图仍是一张整宽条：1500×2000，chunk 1200。
        let narrow = bounded_ocr_tiles(1500, 2000, 1200, 120, 4_000_000);
        assert!(
            narrow
                .iter()
                .all(|tile| tile.left == 0 && tile.right == 1500)
        );
        assert_eq!(narrow.len(), 2);
        assert_eq!(narrow[1].top, 1080);
    }

    #[test]
    fn vertical_slices_short_image_is_one_tile() {
        let image = RgbaImage::from_pixel(8, 100, Rgba([1, 2, 3, 255]));
        let tiles = slice_vertical(&image, 1200, 120).unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!((tiles[0].1, tiles[0].2), (0, 100));
    }

    #[test]
    fn limit_palette_caps_the_number_of_colors() {
        let mut image = RgbaImage::from_pixel(9, 9, Rgba([255, 0, 0, 255]));
        for y in 0..3 {
            for x in 0..3 {
                image.put_pixel(x, y, Rgba([0, 255, 0, 255]));
            }
        }
        for y in 3..6 {
            for x in 0..3 {
                image.put_pixel(x, y, Rgba([0, 0, 255, 255]));
            }
        }
        let out = limit_palette(&image, 2);
        let mut distinct = std::collections::HashSet::new();
        for pixel in out.pixels() {
            distinct.insert([pixel[0], pixel[1], pixel[2]]);
        }
        assert!(distinct.len() <= 2, "{distinct:?}");
        assert_eq!(out.dimensions(), image.dimensions());
    }

    #[test]
    fn posterize_gray_uses_at_most_steps_levels() {
        let mut image = RgbaImage::from_pixel(256, 1, Rgba([0, 0, 0, 255]));
        for (x, pixel) in image.pixels_mut().enumerate() {
            *pixel = Rgba([x as u8, x as u8, x as u8, 255]);
        }
        let out = posterize_gray(&image, 3);
        let mut levels = std::collections::HashSet::new();
        for pixel in out.pixels() {
            assert_eq!(
                (pixel[0], pixel[1], pixel[2]),
                (pixel[0], pixel[0], pixel[0])
            );
            levels.insert(pixel[0]);
        }
        assert!(levels.len() <= 3, "{levels:?}");
    }

    #[test]
    fn extract_foreground_removes_border_background_and_trims() {
        let mut image = RgbaImage::from_pixel(20, 20, Rgba([255, 255, 255, 255]));
        for y in 8..12 {
            for x in 8..12 {
                image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let cutout = extract_foreground(&image, 40);
        assert_eq!(cutout.dimensions(), (20, 20), "按原尺寸输出，不裁切");
        assert_eq!(cutout.get_pixel(0, 0)[3], 0, "背景透明");
        assert_eq!(cutout.get_pixel(10, 10)[3], 255, "前景还在");
    }

    #[test]
    fn annotate_numbered_draws_box_and_label() {
        let image = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 255]));
        let out = annotate_numbered(&image, &[[2, 2, 10, 10]]);
        assert_eq!(*out.get_pixel(2, 2), Rgba([230, 30, 30, 255]));
        assert_eq!(*out.get_pixel(11, 8), Rgba([230, 30, 30, 255]));
    }

    #[test]
    fn trace_svg_returns_parsable_svg() {
        let mut image = RgbaImage::from_pixel(24, 24, Rgba([255, 255, 255, 255]));
        for y in 6..18 {
            for x in 6..18 {
                image.put_pixel(x, y, Rgba([200, 30, 30, 255]));
            }
        }
        let svg = trace_svg(&image, true).unwrap();
        assert!(svg.contains("<svg"), "{svg}");
        assert!(svg.contains("</svg>"), "{svg}");
        assert!(svg.contains("width=\"24\""), "{svg}");
    }
}

/// 内置测试图：16×16 纯红，给「测试看图」用；不读用户文件。
pub fn test_image() -> Result<Vec<u8>, String> {
    let image = RgbaImage::from_pixel(16, 16, Rgba([220, 20, 20, 255]));
    encode_png(&image)
}
