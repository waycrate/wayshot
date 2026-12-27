use crate::region::{EmbeddedRegion, LogicalRegion, Size};
use image::{DynamicImage, imageops::FilterType};

/// When we still need to upscale this much to align with the composite (`scaling_left` > 1),
/// prefer a stronger filter — e.g. mixed-DPI layouts with a large correction factor.
const SCALING_LEFT_THRESHOLD: f64 = 2.0;

fn resize_filter_for_scale(max_scale: f64, scaling_left: f64) -> FilterType {
    if scaling_left >= SCALING_LEFT_THRESHOLD {
        return FilterType::Lanczos3;
    }
    let is_integer_dpi = (max_scale - max_scale.round()).abs() < 1e-3;
    if is_integer_dpi {
        FilterType::Triangle
    } else {
        FilterType::CatmullRom
    }
}

fn scaling_left(rotated_width: u32, logical_size: Size, max_scale: f64) -> f64 {
    tracing::trace!(
        "Rotated width: {rotated_width}, logical width: {}",
        logical_size.width
    );
    let scale = rotated_width as f64 / logical_size.width as f64;
    let scaling_left = max_scale / scale;
    tracing::debug!("Current scale: {scale}, scaling left (max/current): {scaling_left}");
    scaling_left
}

#[tracing::instrument(skip(image))]
pub(crate) fn resize_image_buffer(
    image: DynamicImage,
    logical_size: Size,
    max_scale: f64,
) -> DynamicImage {
    let scaling_left = scaling_left(image.width(), logical_size, max_scale);
    if scaling_left <= 1.0 {
        tracing::debug!("No scaling left to do");
        return image;
    }

    if scaling_left == 2.0
        && image.width() >= 6
        && image.height() >= 6
        && let Some(rgba) = image.as_rgba8()
    {
        return double_rgba(rgba).into();
    }
    let new_width = (image.width() as f64 * scaling_left).round() as u32;
    let new_height = (image.height() as f64 * scaling_left).round() as u32;
    let filter = resize_filter_for_scale(max_scale, scaling_left);
    tracing::debug!("Resizing image to {new_width}x{new_height} with {filter:?}");
    image::imageops::resize(&image, new_width, new_height, filter).into()
}

/// At exactly 2x there are only two fractional sample positions. Precompute
/// their normalized Lanczos3 weights including clipped borders. Match image's
/// f32 accumulation order, but keep just one row of intermediates per worker.
fn double_rgba(src: &image::RgbaImage) -> image::RgbaImage {
    let (width, height) = (src.width() as usize, src.height() as usize);
    let taps = |input: usize| {
        (0..2 * input)
            .map(|out| {
                let center = (out as f32 + 0.5) * 0.5 - 0.5;
                let start = ((center - 3.).ceil() as usize).min(input - 6);
                let sinc = |x: f32| {
                    let a = x * std::f32::consts::PI;
                    a.sin() / a
                };
                let weights: [f32; 6] = std::array::from_fn(|i| {
                    let x = (start + i) as f32 - center;
                    if x.abs() < 3. {
                        sinc(x) * sinc(x / 3.)
                    } else {
                        0.
                    }
                });
                let sum: f32 = weights.iter().sum();
                (start, weights.map(|w| w / sum))
            })
            .collect::<Vec<_>>()
    };
    let (xt, yt) = (taps(width), taps(height));
    let mut result = image::RgbaImage::new(src.width() * 2, src.height() * 2);
    let source = src.as_raw();
    let render = |output: &mut [u8], start: usize| {
        let mut row = vec![0f32; width * 4];
        for (line, &(y, weights)) in output.chunks_exact_mut(8 * width).zip(&yt[start..]) {
            row.fill(0.);
            for (sy, w) in source[y * width * 4..].chunks_exact(width * 4).zip(weights) {
                for (dst, &channel) in row.iter_mut().zip(sy) {
                    *dst += f32::from(channel) * w;
                }
            }
            let values = row.as_chunks::<4>().0;
            for (pixel, &(x, weights)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&xt) {
                let mut rgba = [0f32; 4];
                for (sample, w) in values[x..x + 6].iter().zip(weights) {
                    for c in 0..4 {
                        rgba[c] += sample[c] * w;
                    }
                }
                *pixel = rgba.map(|v| v.round() as u8);
            }
        }
    };
    let workers = if width * height < 65536 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
    };
    let rows = (2 * height).div_ceil(workers);
    std::thread::scope(|scope| {
        let mut tiles = result.chunks_mut(rows * width * 8);
        let first = tiles.next().expect("nonempty input");
        for (index, tile) in tiles.enumerate() {
            scope.spawn(move || render(tile, (index + 1) * rows));
        }
        render(first, 0);
    });
    result
}

/// Crop a 1x frame before a 2x upscale, retaining enough pixels for the
/// Lanczos3 filter to produce the same pixels inside the selected region.
/// Other scale ratios keep the existing path because their sampling grids may
/// not align after cropping.
pub(crate) fn crop_before_upscale(
    image: DynamicImage,
    frame_region: LogicalRegion,
    capture_region: LogicalRegion,
    max_scale: f64,
) -> (DynamicImage, LogicalRegion) {
    let size = frame_region.inner.size;
    if max_scale != 2.0 || image.width() != size.width || image.height() != size.height {
        return (image, frame_region);
    }
    let Some(intersection) = EmbeddedRegion::new(capture_region, frame_region) else {
        return (image, frame_region);
    };
    let inner = intersection.inner;
    let left = (inner.position.x as u32).saturating_sub(4);
    let top = (inner.position.y as u32).saturating_sub(4);
    let right = (inner.position.x as u32 + inner.size.width)
        .saturating_add(4)
        .min(size.width);
    let bottom = (inner.position.y as u32 + inner.size.height)
        .saturating_add(4)
        .min(size.height);
    if left == 0 && top == 0 && right == size.width && bottom == size.height {
        return (image, frame_region);
    }
    let mut cropped_region = frame_region;
    cropped_region.inner.position.x += left as i32;
    cropped_region.inner.position.y += top as i32;
    cropped_region.inner.size = Size {
        width: right - left,
        height: bottom - top,
    };
    let cropped = image.crop_imm(left, top, right - left, bottom - top);
    (cropped, cropped_region)
}
