use crate::image_util::resize_image_buffer;
use crate::region::Size;
use image::{DynamicImage, RgbaImage};

fn make_image(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgba8(RgbaImage::new(width, height))
}

#[test]
fn no_scaling_needed_returns_same_size() {
    let image = make_image(4, 4);
    let logical_size = Size {
        width: 4,
        height: 4,
    };
    let resized = resize_image_buffer(image, logical_size, 1.0);
    assert_eq!(resized.width(), 4);
    assert_eq!(resized.height(), 4);
}

#[test]
fn large_scaling_left_uses_lanczos3_branch() {
    // image width 4, logical width 2 => scale 2.0; max_scale 4.0 => scaling_left 2.0 (>= threshold).
    let image = make_image(4, 4);
    let logical_size = Size {
        width: 2,
        height: 2,
    };
    let resized = resize_image_buffer(image, logical_size, 4.0);
    assert_eq!(resized.width(), 8);
    assert_eq!(resized.height(), 8);
}

#[test]
fn integer_dpi_uses_triangle_branch() {
    // image width 6, logical width 4 => scale 1.5; max_scale 2.0 (integer) => scaling_left 1.333.
    let image = make_image(6, 6);
    let logical_size = Size {
        width: 4,
        height: 4,
    };
    let resized = resize_image_buffer(image, logical_size, 2.0);
    assert_eq!(resized.width(), 8);
    assert_eq!(resized.height(), 8);
}

#[test]
fn non_integer_dpi_uses_catmull_rom_branch() {
    // image width 6, logical width 4 => scale 1.5; max_scale 1.75 (non-integer) => scaling_left 1.1666...
    let image = make_image(6, 6);
    let logical_size = Size {
        width: 4,
        height: 4,
    };
    let resized = resize_image_buffer(image, logical_size, 1.75);
    assert_eq!(resized.width(), 7);
    assert_eq!(resized.height(), 7);
}

#[test]
fn cropped_upscale_matches_full_upscale_in_selected_area() {
    use crate::image_util::crop_before_upscale;
    use crate::region::{LogicalRegion, Position, Region};
    let region = |x, y, width, height| LogicalRegion {
        inner: Region {
            position: Position { x, y },
            size: Size { width, height },
        },
    };
    let frame_region = region(-20, 30, 64, 48);
    let source = DynamicImage::ImageRgba8(RgbaImage::from_fn(64, 48, |x, y| {
        image::Rgba([
            (x * 17 + y * 3) as u8,
            (x * 5 + y * 19) as u8,
            (x * 11 + y * 7) as u8,
            255,
        ])
    }));
    let full = resize_image_buffer(source.clone(), frame_region.inner.size, 2.0);
    for (x, y, width, height) in [
        (0, 0, 1, 1),
        (0, 0, 12, 9),
        (3, 4, 20, 10),
        (25, 15, 15, 20),
        (63, 47, 1, 1),
        (40, 33, 24, 15),
        (0, 22, 64, 2),
        (0, 0, 64, 48),
    ] {
        let capture = region(-20 + x as i32, 30 + y as i32, width, height);
        let (cropped, cropped_region) =
            crop_before_upscale(source.clone(), frame_region, capture, 2.0);
        let scaled = resize_image_buffer(cropped, cropped_region.inner.size, 2.0);
        let dx = (capture.inner.position.x - cropped_region.inner.position.x) as u32 * 2;
        let dy = (capture.inner.position.y - cropped_region.inner.position.y) as u32 * 2;
        assert_eq!(
            full.crop_imm(x * 2, y * 2, width * 2, height * 2)
                .to_rgba8(),
            scaled.crop_imm(dx, dy, width * 2, height * 2).to_rgba8(),
            "selection {x},{y} {width}x{height}",
        );
    }
}

#[test]
fn row_copy_matches_replace_at_every_edge() {
    let tile = RgbaImage::from_fn(5, 7, |x, y| {
        image::Rgba([10, x as u8, y as u8, (x * y) as u8])
    });
    for x in -6..=12 {
        for y in -8..=10 {
            let mut dst = RgbaImage::from_pixel(11, 9, image::Rgba([42; 4]));
            let mut reference = dst.clone();
            image::imageops::replace(&mut reference, &tile, x, y);
            crate::image_util::place_rgba(&mut dst, &tile, x, y);
            assert_eq!(dst, reference);
        }
    }
}

#[test]
fn cropped_upscale_leaves_other_scale_ratios_unchanged() {
    use crate::image_util::crop_before_upscale;
    use crate::region::{LogicalRegion, Position, Region};
    let frame = LogicalRegion {
        inner: Region {
            position: Position { x: 0, y: 0 },
            size: Size {
                width: 32,
                height: 32,
            },
        },
    };
    let selection = LogicalRegion {
        inner: Region {
            position: Position { x: 10, y: 10 },
            size: Size {
                width: 4,
                height: 4,
            },
        },
    };
    for scale in [1.0, 1.5, 2.5] {
        let (image, unchanged) = crop_before_upscale(make_image(32, 32), frame, selection, scale);
        assert_eq!(unchanged, frame);
        assert_eq!((image.width(), image.height()), (32, 32));
    }
}
