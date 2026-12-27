use crate::region::{LogicalRegion, Size};
use crate::screencopy::{
    DMAFrameFormat, FrameCopy, FrameData, FrameFormat, FrameGuard, create_shm_fd,
};
use image::ColorType;
use memmap2::MmapOptions;
use std::os::unix::net::UnixStream;
use wayland_backend::client::Backend;
use wayland_client::Proxy;
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_output, wl_shm, wl_shm_pool::WlShmPool};

#[test]
fn frame_format_byte_size() {
    let format = FrameFormat {
        format: wl_shm::Format::Argb8888,
        size: Size {
            width: 100,
            height: 200,
        },
        stride: 400,
    };
    assert_eq!(format.byte_size(), 400 * 200);
}

#[test]
fn frame_format_byte_size_small() {
    let format = FrameFormat {
        format: wl_shm::Format::Xrgb8888,
        size: Size {
            width: 2,
            height: 2,
        },
        stride: 8,
    };
    assert_eq!(format.byte_size(), 16);
}

fn make_frame_copy(
    format: wl_shm::Format,
    width: u32,
    height: u32,
    color_converted: bool,
) -> FrameCopy {
    let stride = width * 4;
    let len = (stride * height) as usize;
    let mmap = MmapOptions::new().len(len).map_anon().unwrap();
    FrameCopy {
        frame_format: FrameFormat {
            format,
            size: Size { width, height },
            stride,
        },
        frame_color_type: ColorType::Rgba8,
        frame_data: FrameData::Mmap(mmap),
        transform: wl_output::Transform::Normal,
        logical_region: LogicalRegion::default(),
        physical_size: Size { width, height },
        color_converted,
    }
}

#[test]
fn dma_frame_format_fields() {
    let fmt = DMAFrameFormat {
        format: 0x34325241, // AR24
        size: Size {
            width: 1920,
            height: 1080,
        },
    };
    assert_eq!(fmt.format, 0x34325241);
    assert_eq!(fmt.size.width, 1920);
    assert_eq!(fmt.size.height, 1080);
}

#[test]
fn frame_copy_convert_color_already_converted_is_idempotent() {
    let mut fc = make_frame_copy(wl_shm::Format::Argb8888, 4, 4, true);
    let result = fc.convert_color_inplace();
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), ColorType::Rgba8);
}

#[test]
fn frame_copy_convert_color_supported_format_succeeds() {
    let mut fc = make_frame_copy(wl_shm::Format::Argb8888, 4, 4, false);
    let result = fc.convert_color_inplace();
    assert!(result.is_ok());
    assert!(fc.color_converted);
}

#[test]
fn frame_copy_convert_color_unsupported_format_errors() {
    let stride = 4 * 4;
    let mmap = MmapOptions::new().len(stride * 4).map_anon().unwrap();
    let mut fc = FrameCopy {
        frame_format: FrameFormat {
            format: wl_shm::Format::Argb2101010, // unsupported
            size: Size {
                width: 4,
                height: 4,
            },
            stride: stride as u32,
        },
        frame_color_type: ColorType::Rgba8,
        frame_data: FrameData::Mmap(mmap),
        transform: wl_output::Transform::Normal,
        logical_region: LogicalRegion::default(),
        physical_size: Size {
            width: 4,
            height: 4,
        },
        color_converted: false,
    };
    assert!(fc.convert_color_inplace().is_err());
}

#[test]
fn frame_copy_try_from_rgba8_produces_image() {
    use image::DynamicImage;
    let fc = make_frame_copy(wl_shm::Format::Xbgr8888, 2, 2, false);
    // color_converted=false but frame_color_type=Rgba8 and format is ConvertNone
    // TryFrom uses frame_color_type, not format
    let result = DynamicImage::try_from(&fc);
    assert!(result.is_ok());
    let img = result.unwrap();
    assert_eq!(img.width(), 2);
    assert_eq!(img.height(), 2);
}

#[test]
fn frame_copy_try_from_invalid_color_type_errors() {
    use image::DynamicImage;
    let stride = 4 * 4;
    let mmap = MmapOptions::new().len(stride * 4).map_anon().unwrap();
    let fc = FrameCopy {
        frame_format: FrameFormat {
            format: wl_shm::Format::Xbgr8888,
            size: Size {
                width: 4,
                height: 4,
            },
            stride: stride as u32,
        },
        frame_color_type: ColorType::L8, // unsupported
        frame_data: FrameData::Mmap(mmap),
        transform: wl_output::Transform::Normal,
        logical_region: LogicalRegion::default(),
        physical_size: Size {
            width: 4,
            height: 4,
        },
        color_converted: false,
    };
    assert!(DynamicImage::try_from(&fc).is_err());
}

#[test]
fn frame_copy_get_image_succeeds_for_supported_format() {
    let mut fc = make_frame_copy(wl_shm::Format::Abgr8888, 4, 4, false);
    let result = fc.get_image();
    assert!(result.is_ok());
    let img = result.unwrap();
    assert_eq!(img.width(), 4);
    assert_eq!(img.height(), 4);
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[test]
fn create_shm_fd_returns_valid_fd() {
    let result = create_shm_fd();
    assert!(result.is_ok());
}

fn dummy_conn() -> wayland_client::Connection {
    let (client, server) = UnixStream::pair().expect("unix stream");
    Box::leak(Box::new(server));
    let backend = Backend::connect(client).expect("backend");
    wayland_client::Connection::from_backend(backend)
}

fn inert<T: Proxy>(conn: &wayland_client::Connection) -> T {
    T::inert(conn.backend().downgrade())
}

fn make_frame_copy_rgb8(width: u32, height: u32, transform: wl_output::Transform) -> FrameCopy {
    let stride = width * 3;
    let len = (stride * height) as usize;
    let mmap = MmapOptions::new().len(len).map_anon().unwrap();
    FrameCopy {
        frame_format: FrameFormat {
            format: wl_shm::Format::Bgr888,
            size: Size { width, height },
            stride,
        },
        frame_color_type: ColorType::Rgb8,
        frame_data: FrameData::Mmap(mmap),
        transform,
        logical_region: LogicalRegion::default(),
        physical_size: Size { width, height },
        color_converted: true,
    }
}

fn make_frame_copy_with_transform(
    width: u32,
    height: u32,
    transform: wl_output::Transform,
) -> FrameCopy {
    let stride = width * 4;
    let len = (stride * height) as usize;
    let mmap = MmapOptions::new().len(len).map_anon().unwrap();
    FrameCopy {
        frame_format: FrameFormat {
            format: wl_shm::Format::Xbgr8888,
            size: Size { width, height },
            stride,
        },
        frame_color_type: ColorType::Rgba8,
        frame_data: FrameData::Mmap(mmap),
        transform,
        logical_region: LogicalRegion::default(),
        physical_size: Size { width, height },
        color_converted: true,
    }
}

#[test]
fn frame_copy_try_from_rgb8_produces_image() {
    use image::DynamicImage;
    let fc = make_frame_copy_rgb8(3, 2, wl_output::Transform::Normal);
    let img = DynamicImage::try_from(&fc).expect("rgb8 image");
    assert_eq!(img.width(), 3);
    assert_eq!(img.height(), 2);
}

#[test]
fn pixel_position_and_image_shape_cover_all_transforms() {
    use image::DynamicImage;
    // Use a non-square image so width/height swaps are observable.
    let transforms = [
        (wl_output::Transform::Normal, (3, 2)),
        (wl_output::Transform::_90, (2, 3)),
        (wl_output::Transform::_180, (3, 2)),
        (wl_output::Transform::_270, (2, 3)),
        (wl_output::Transform::Flipped, (3, 2)),
        (wl_output::Transform::Flipped90, (2, 3)),
        (wl_output::Transform::Flipped180, (3, 2)),
        (wl_output::Transform::Flipped270, (2, 3)),
    ];
    for (transform, (expected_width, expected_height)) in transforms {
        let fc = make_frame_copy_with_transform(3, 2, transform);
        let img = DynamicImage::try_from(&fc)
            .unwrap_or_else(|_| panic!("failed for transform {transform:?}"));
        assert_eq!(img.width(), expected_width, "width for {transform:?}");
        assert_eq!(img.height(), expected_height, "height for {transform:?}");
    }
}

#[test]
fn frame_guard_drop_destroys_buffer_and_pool() {
    let conn = dummy_conn();
    let buffer: WlBuffer = inert(&conn);
    let shm_pool: WlShmPool = inert(&conn);
    let guard = FrameGuard {
        buffer,
        shm_pool,
        size: Size {
            width: 1,
            height: 1,
        },
        transform: None,
    };
    drop(guard);
}

#[cfg(feature = "dmabuf")]
#[test]
fn dma_frame_guard_drop_destroys_buffer() {
    use crate::screencopy::DMAFrameGuard;

    let conn = dummy_conn();
    let buffer: WlBuffer = inert(&conn);
    let guard = DMAFrameGuard { buffer };
    drop(guard);
}

#[test]
fn cropped_rows_ignore_padding_and_keep_alpha() {
    use crate::region::{Position, Region};
    let region = |x, w| LogicalRegion {
        inner: Region {
            position: Position { x, y: -7 },
            size: Size {
                width: w,
                height: 2,
            },
        },
    };
    for (format, expected) in [
        (wl_shm::Format::Argb8888, [3, 2, 1, 4]),
        (wl_shm::Format::Abgr8888, [1, 2, 3, 4]),
        (wl_shm::Format::Xrgb8888, [3, 2, 1, 255]),
        (wl_shm::Format::Xbgr8888, [1, 2, 3, 255]),
    ] {
        let mut f = make_frame_copy(format, 4, 2, false);
        f.frame_format.size.width = 3;
        f.logical_region = region(-12, 3);
        #[allow(irrefutable_let_patterns)]
        if let FrameData::Mmap(data) = &mut f.frame_data {
            data[4..8].copy_from_slice(&[1, 2, 3, 4]);
            data[20..24].copy_from_slice(&[1, 2, 3, 4]);
        }
        let area = region(-11, 1);
        let (image, bounds) = f.read_region(area, 1.).unwrap().unwrap();
        assert_eq!(bounds, area);
        assert_eq!(image.as_bytes(), expected.repeat(2));
        f.frame_format.stride = 4;
        assert!(f.read_region(area, 1.).is_err());
    }
}

#[test]
fn y_invert_precedes_output_transform_and_x_is_opaque() {
    use wl_output::Transform::*;
    for t in [
        Normal, _90, _180, _270, Flipped, Flipped90, Flipped180, Flipped270,
    ] {
        let mut f = make_frame_copy(wl_shm::Format::Xrgb8888, 3, 2, false);
        f.transform = t;
        #[allow(irrefutable_let_patterns)]
        if let FrameData::Mmap(data) = &mut f.frame_data {
            for i in 0..6 {
                data[i * 4] = i as u8;
            }
        }
        let a = f.get_image().unwrap();
        f.transform = crate::image_util::invert_rows(t);
        #[allow(irrefutable_let_patterns)]
        if let FrameData::Mmap(data) = &mut f.frame_data {
            for i in 0..12 {
                data.swap(i, i + 12);
            }
        }
        assert_eq!(a, f.get_image().unwrap());
        assert!(a.as_bytes().chunks_exact(4).all(|p| p[3] == 255));
    }
}

#[test]
fn transformed_selections_match_full_frame_with_padding() {
    use crate::region::{Position, Region};
    use wl_output::Transform::*;
    for transform in [
        Normal, _90, _180, _270, Flipped, Flipped90, Flipped180, Flipped270,
    ] {
        let mut f = make_frame_copy(wl_shm::Format::Abgr8888, 13, 9, false);
        f.frame_format.size.width = 12;
        f.transform = transform;
        #[allow(irrefutable_let_patterns)]
        if let FrameData::Mmap(data) = &mut f.frame_data {
            for (index, bytes) in data.chunks_exact_mut(4).enumerate() {
                bytes.copy_from_slice(&[index as u8, 2, 3, 4]);
            }
        }
        let full = image::DynamicImage::try_from(&f).unwrap();
        for factor in [1., 1.5] {
            let region = |dx, dy, width, height| LogicalRegion {
                inner: Region {
                    position: Position {
                        x: dx - 15,
                        y: dy - 4,
                    },
                    size: Size { width, height },
                },
            };
            f.logical_region = region(
                0,
                0,
                (f64::from(full.width()) / factor) as u32,
                (f64::from(full.height()) / factor) as u32,
            );
            let selection = region(1, 3, 5, 3);
            let (part, bounds) = f.read_region(selection, factor).unwrap().unwrap();
            assert_eq!(selection, bounds);
            assert_eq!(
                part,
                full.crop_imm(
                    factor as u32,
                    (factor * 3.) as u32,
                    (factor * 5.) as u32,
                    (factor * 3.) as u32
                )
            );
        }
    }
}

#[test]
fn conversion_does_not_let_unaligned_padding_shift_ten_bit_samples() {
    let mut frame = make_frame_copy(wl_shm::Format::Abgr2101010, 2, 2, false);
    frame.frame_format.size.width = 1;
    frame.frame_format.stride = 5;
    #[allow(irrefutable_let_patterns)]
    if let FrameData::Mmap(data) = &mut frame.frame_data {
        data[..10].copy_from_slice(&[255, 3, 0, 64, 42, 0, 0, 240, 191, 77]);
    }
    let image = frame.get_image().unwrap();
    assert_eq!(image.as_bytes(), [255, 0, 0, 85, 0, 0, 255, 170]);
}
