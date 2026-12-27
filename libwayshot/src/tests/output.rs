use crate::output::OutputInfo;
use crate::region::{LogicalRegion, Position, Region, Size};
use std::mem;
use std::os::unix::net::UnixStream;
use wayland_backend::client::Backend;
use wayland_client::Proxy;
use wayland_client::protocol::wl_output::WlOutput;

fn make_output_info(
    name: &str,
    description: &str,
    physical_size: Size,
    logical_region: LogicalRegion,
) -> OutputInfo {
    OutputInfo {
        wl_output: dummy_wl_output(),
        name: name.to_string(),
        description: description.to_string(),
        transform: wayland_client::protocol::wl_output::Transform::Normal,
        physical_size,
        logical_region,
    }
}

fn dummy_wl_output() -> WlOutput {
    let (client, server) = UnixStream::pair().expect("unix stream");
    Box::leak(Box::new(server));
    let backend = Backend::connect(client).expect("backend");
    let weak = backend.downgrade();
    Box::leak(Box::new(backend));
    WlOutput::inert(weak)
}

#[test]
fn display_formats_name_and_description() {
    let output_info = make_output_info(
        "HDMI-A-1",
        "Main Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    assert_eq!(output_info.to_string(), "HDMI-A-1 (Main Display)");
    mem::forget(output_info);
}

#[test]
fn display_formats_empty_name_and_description() {
    let output_info = make_output_info(
        "",
        "",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    assert_eq!(output_info.to_string(), " ()");
    mem::forget(output_info);
}

#[test]
fn scale_returns_ratio_between_physical_and_logical_heights() {
    let output_info = make_output_info(
        "DP-1",
        "Secondary Display",
        Size {
            width: 3840,
            height: 2160,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    assert_eq!(output_info.scale(), 2.0);
    mem::forget(output_info);
}

#[test]
fn scale_returns_correct_ratio_for_various_sizes() {
    let o1 = make_output_info(
        "eDP-1",
        "Laptop Screen",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    assert_eq!(o1.scale(), 1.0);
    mem::forget(o1);

    let o15 = make_output_info(
        "DP-2",
        "HiDPI Display",
        Size {
            width: 3840,
            height: 2160,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 2560,
                    height: 1440,
                },
            },
        },
    );
    assert_eq!(o15.scale(), 1.5);
    mem::forget(o15);
}

#[test]
fn debug_format() {
    let output_info = make_output_info(
        "HDMI-1",
        "Debug Display",
        Size {
            width: 800,
            height: 600,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 800,
                    height: 600,
                },
            },
        },
    );
    let debug_str = format!("{:?}", output_info);
    assert!(debug_str.contains("OutputInfo"));
    assert!(debug_str.contains("HDMI-1"));
    assert!(debug_str.contains("Debug Display"));
    assert!(debug_str.contains("800"));
    assert!(debug_str.contains("600"));
    mem::forget(output_info);
}

#[test]
fn clone_and_partial_eq() {
    let o1 = make_output_info(
        "HDMI-1",
        "Clone Display",
        Size {
            width: 1024,
            height: 768,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1024,
                    height: 768,
                },
            },
        },
    );
    let o2 = o1.clone();
    assert_eq!(o1, o2);
    assert_eq!(o1.name, o2.name);
    assert_eq!(o1.description, o2.description);
    assert_eq!(o1.physical_size, o2.physical_size);
    assert_eq!(o1.logical_region, o2.logical_region);
    mem::forget(o1);
    mem::forget(o2);
}

#[test]
fn physical_size_returns_physical_size() {
    let output_info = make_output_info(
        "DP-1",
        "Display",
        Size {
            width: 3840,
            height: 2160,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 100, y: 50 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let phys = output_info.physical_size();
    assert_eq!(phys.width, 3840);
    assert_eq!(phys.height, 2160);
    mem::forget(output_info);
}

#[test]
fn logical_size_returns_logical_size() {
    let output_info = make_output_info(
        "eDP-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 960,
                    height: 540,
                },
            },
        },
    );
    let log_size = output_info.logical_size();
    assert_eq!(log_size.width, 960);
    assert_eq!(log_size.height, 540);
    mem::forget(output_info);
}

#[test]
fn logical_position_returns_position() {
    let output_info = make_output_info(
        "HDMI-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: -100, y: 200 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let pos = output_info.logical_position();
    assert_eq!(pos.x, -100);
    assert_eq!(pos.y, 200);
    mem::forget(output_info);
}

#[test]
fn wayshot_target_from_output_info() {
    use crate::WayshotTarget;
    let output_info = make_output_info(
        "HDMI-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let target = WayshotTarget::from(output_info);
    match &target {
        crate::WayshotTarget::Screen(wl_output) => {
            let _ = wl_output.version();
        }
        crate::WayshotTarget::Toplevel(_) => panic!("Expected Screen variant"),
    }
    mem::forget(target);
}

#[test]
fn to_output_info_for_wl_output_returns_defaults() {
    use crate::output::ToOutputInfo;
    let wl_output = dummy_wl_output();
    let output_info = wl_output.output_info();
    assert_eq!(output_info.name, "");
    assert_eq!(output_info.description, "");
    assert_eq!(
        output_info.transform,
        wayland_client::protocol::wl_output::Transform::Normal
    );
    assert_eq!(output_info.physical_size, Size::default());
    assert_eq!(output_info.logical_region, LogicalRegion::default());
    mem::forget(output_info);
}

#[test]
fn to_output_info_for_wl_output_ref_returns_defaults() {
    use crate::output::ToOutputInfo;
    let wl_output = dummy_wl_output();
    let output_info = (&wl_output).output_info();
    assert_eq!(output_info.name, "");
    assert_eq!(output_info.physical_size, Size::default());
    mem::forget(output_info);
    mem::forget(wl_output);
}

#[test]
fn to_output_info_for_owned_output_info_is_identity() {
    use crate::output::ToOutputInfo;
    let output_info = make_output_info(
        "HDMI-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let expected_name = output_info.name.clone();
    let converted = output_info.output_info();
    assert_eq!(converted.name, expected_name);
    mem::forget(converted);
}

#[test]
fn to_output_info_for_output_info_ref_clones() {
    use crate::output::ToOutputInfo;
    let output_info = make_output_info(
        "HDMI-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let converted = (&output_info).output_info();
    assert_eq!(converted.name, output_info.name);
    mem::forget(output_info);
    mem::forget(converted);
}

#[test]
fn output_info_as_ref_returns_wl_output() {
    let output_info = make_output_info(
        "HDMI-1",
        "Display",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position { x: 0, y: 0 },
                size: Size {
                    width: 1920,
                    height: 1080,
                },
            },
        },
    );
    let wl_ref = output_info.as_ref();
    assert!(std::ptr::eq(wl_ref, &output_info.wl_output));
    mem::forget(output_info);
}

#[test]
fn portrait_scale_uses_rotated_dimensions() {
    let mut o = make_output_info(
        "rotated",
        "",
        Size {
            width: 1920,
            height: 1080,
        },
        LogicalRegion {
            inner: Region {
                position: Position::default(),
                size: Size {
                    width: 540,
                    height: 960,
                },
            },
        },
    );
    o.transform = wayland_client::protocol::wl_output::Transform::_90;
    assert_eq!(o.scale(), 2.);
}

#[test]
fn bounded_region_requires_an_aligned_grid_and_includes_filter_edges() {
    use crate::EmbeddedRegion;
    use wayland_client::protocol::wl_output::Transform;
    let region = |x, y, width, height| LogicalRegion {
        inner: Region {
            position: Position { x, y },
            size: Size { width, height },
        },
    };
    let bounds = region(-100, 0, 100, 100);
    let mut output = make_output_info("test", "", bounds.inner.size, bounds);
    let selected = region(-79, 1, 11, 7);
    let area = EmbeddedRegion::new(selected, bounds).unwrap();
    assert_eq!(output.bounded_region(area, 1.).unwrap().logical(), selected);
    assert_eq!(
        output.bounded_region(area, 2.).unwrap().logical(),
        region(-83, 0, 19, 12)
    );
    assert!(output.bounded_region(area, 1.5).is_none());
    let full = EmbeddedRegion::new(bounds, bounds).unwrap();
    assert!(output.bounded_region(full, 1.).is_none());
    output.physical_size = Size {
        width: 150,
        height: 150,
    };
    assert!(output.bounded_region(area, 1.5).is_none());
    output.physical_size = Size {
        width: 199,
        height: 200,
    };
    assert!(output.bounded_region(area, 2.).is_none());
    output.physical_size.width = 200;
    output.transform = Transform::_90;
    assert!(output.bounded_region(area, 2.).is_none());
}

#[test]
fn bounded_response_must_match_the_selected_grid_and_pitch() {
    use wayland_client::protocol::wl_shm::Format;
    let mut bounds = LogicalRegion::default();
    bounds.inner.size = Size {
        width: 200,
        height: 100,
    };
    let out = make_output_info(
        "hidpi",
        "",
        Size {
            width: 400,
            height: 200,
        },
        bounds,
    );
    let mut region = bounds;
    region.inner.size = Size {
        width: 11,
        height: 7,
    };
    let area = crate::EmbeddedRegion::new(region, bounds).unwrap();
    let mut fmt = crate::FrameFormat {
        format: Format::Xrgb8888,
        size: Size {
            width: 22,
            height: 14,
        },
        stride: 88,
    };
    assert!(out.matches_region(area, fmt));
    fmt.size.height = 15;
    assert!(!out.matches_region(area, fmt));
    fmt.size.height = 14;
    fmt.stride = 92;
    assert!(!out.matches_region(area, fmt));
    fmt.format = Format::Bgr888;
    fmt.stride = 66;
    assert!(out.matches_region(area, fmt));
    fmt.size.width = 21;
    fmt.stride = 63;
    assert!(!out.matches_region(area, fmt));
}
