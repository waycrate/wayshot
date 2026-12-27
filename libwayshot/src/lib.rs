//! `libwayshot` is a convenient wrapper over the wlroots screenshot protocol
//! that provides a simple API to take screenshots with.
//!
//! To get started, look at [`WayshotConnection`].

mod convert;
mod dispatch;
#[cfg(feature = "egl")]
mod egl;
mod error;
mod image_util;
pub mod output;
pub mod region;
#[cfg(feature = "screencast")]
pub mod screencast;
mod screencopy;

#[cfg(test)]
mod tests;

#[cfg(feature = "dmabuf")]
use std::path::Path;
use std::{
    cell::RefCell, collections::HashSet, fs::File, os::fd::AsFd, sync::atomic::Ordering, thread,
};

#[cfg(feature = "dmabuf")]
use dispatch::DMABUFState;
use dispatch::LayerShellState;
use image::DynamicImage;
use memmap2::MmapMut;
#[cfg(feature = "dmabuf")]
use screencopy::{DMAFrameFormat, DMAFrameGuard};
use screencopy::{FrameCopy, FrameData, FrameFormat, FrameGuard, create_shm_fd};
use tracing::debug;
use wayland_client::{
    Connection, EventQueue, Proxy,
    globals::{GlobalList, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor,
        wl_output::{Transform, WlOutput},
        wl_shm::{self, WlShm},
    },
};
#[cfg(feature = "dmabuf")]
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::{
    ext::{
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
            ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        },
        image_capture_source::v1::client::{
            ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
        },
    },
    wp::viewporter::client::wp_viewporter::WpViewporter,
    xdg::xdg_output::zv1::client::{
        zxdg_output_manager_v1::ZxdgOutputManagerV1, zxdg_output_v1::ZxdgOutputV1,
    },
};
use wayland_protocols_wlr::{
    layer_shell::v1::client::{
        zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
        zwlr_layer_surface_v1::Anchor,
    },
    screencopy::v1::client::{
        zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    },
};

use crate::{
    dispatch::{CaptureFrameState, FrameState, OutputCaptureState, WayshotState},
    output::ToOutputInfo,
    region::AsExtForeignToplevel,
};

pub use crate::{
    output::OutputInfo,
    region::{EmbeddedRegion, LogicalRegion, RegionCapturer, Size, TopLevel},
};

pub use crate::error::{Error, Result};

#[cfg(feature = "egl")]
pub use crate::egl::EGLImageGuard;

pub mod reexport {
    use wayland_client::protocol::wl_output;
    pub use wayland_client::WEnum;
    pub use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::FailureReason;
    pub use wl_output::{Transform, WlOutput};
    pub use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
}
#[cfg(feature = "dmabuf")]
use gbm::{BufferObject, BufferObjectFlags, Device as GBMDevice};

/// Struct to store wayland connection and globals list.
/// # Example usage
///
/// ```ignore
/// use libwayshot::WayshotConnection;
/// let wayshot_connection = WayshotConnection::new()?;
/// let image_buffer = wayshot_connection.screenshot_all()?;
/// ```
#[derive(Debug)]
pub struct WayshotConnection {
    pub conn: Connection,
    pub globals: GlobalList,
    output_infos: Vec<OutputInfo>,
    toplevel_infos: Vec<TopLevel>,
    #[cfg(feature = "dmabuf")]
    dmabuf_state: Option<DMABUFState>,
    toplevel_capture_support: bool,
    image_copy_support: bool,
    #[cfg(feature = "dmabuf")]
    find_dmabuf: bool,
    registers: WayshotRegisters,
}

pub enum WayshotFrame {
    WlrScreenshot(ZwlrScreencopyFrameV1),
    ExtImageCopy(ExtImageCopyCaptureFrameV1),
}

impl Drop for WayshotFrame {
    fn drop(&mut self) {
        match self {
            WayshotFrame::WlrScreenshot(frame) => frame.destroy(),
            WayshotFrame::ExtImageCopy(frame) => frame.destroy(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum WayshotTarget {
    Screen(WlOutput),
    Toplevel(ExtForeignToplevelHandleV1),
}

impl From<OutputInfo> for WayshotTarget {
    fn from(value: OutputInfo) -> Self {
        Self::Screen(value.wl_output.clone())
    }
}

impl From<TopLevel> for WayshotTarget {
    fn from(value: TopLevel) -> Self {
        Self::Toplevel(value.handle.clone())
    }
}

impl WayshotTarget {
    /// Check if the target is alive or dead
    /// During screencast, we need to know if the failure is from the dead target or something else
    pub fn is_alive(&self) -> bool {
        match self {
            Self::Screen(screen) => screen.is_alive(),
            Self::Toplevel(toplevel) => toplevel.is_alive(),
        }
    }

    pub fn is_screen(&self) -> bool {
        matches!(self, WayshotTarget::Screen(_))
    }
    pub fn is_toplevel(&self) -> bool {
        matches!(self, WayshotTarget::Toplevel(_))
    }
}

pub(crate) struct WayshotRegisters {
    pub layer_event_queue: RefCell<EventQueue<LayerShellState>>,
    pub capture_event_queue: RefCell<EventQueue<CaptureFrameState>>,
    pub output_event_queue: RefCell<EventQueue<OutputCaptureState>>,
    pub zxdg_output_manager: ZxdgOutputManagerV1,
    #[allow(unused)]
    pub toplevel_list: Option<ExtForeignToplevelListV1>,
    pub layer_shell: Option<ZwlrLayerShellV1>,
    pub compositor: WlCompositor,
    pub viewporter: Option<WpViewporter>,
    pub shm: WlShm,
    pub screencopy_manager: Option<ZwlrScreencopyManagerV1>,
    pub image_copy_capture_manager: Option<ExtImageCopyCaptureManagerV1>,
    pub output_image_management: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub toplevel_source_manager: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
}

impl std::fmt::Debug for WayshotRegisters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("wayshot_registers")
            .field(&format_args!("layer_event_queue"))
            .field(&format_args!("capture_event_queue"))
            .field(&format_args!("output_event_queue"))
            .field(&self.zxdg_output_manager)
            .field(&self.toplevel_list)
            .field(&self.layer_shell)
            .field(&self.compositor)
            .field(&self.viewporter)
            .field(&self.shm)
            .field(&self.screencopy_manager)
            .field(&self.image_copy_capture_manager)
            .field(&self.output_image_management)
            .field(&self.toplevel_source_manager)
            .finish()
    }
}

impl WayshotConnection {
    pub fn new() -> Result<Self> {
        let conn = Connection::connect_to_env()?;

        Self::from_connection(conn)
    }

    fn check_toplevel_protocols(&mut self) {
        self.toplevel_capture_support = self.registers.image_copy_capture_manager.is_some()
            && self.registers.toplevel_source_manager.is_some();
    }

    fn check_ext_image_copy_protocols(&mut self) {
        self.image_copy_support = self.registers.image_copy_capture_manager.is_some()
    }
    fn init_bindings(
        conn: &Connection,
        globals: &GlobalList,
        list_windows: bool,
    ) -> Result<WayshotRegisters> {
        let layer_event_queue: EventQueue<LayerShellState> =
            conn.new_event_queue::<LayerShellState>();
        let capture_event_queue = conn.new_event_queue::<CaptureFrameState>();
        let output_event_queue = conn.new_event_queue::<OutputCaptureState>();
        // Bind to xdg_output global.
        let zxdg_output_manager = match globals.bind::<ZxdgOutputManagerV1, _, _>(
            &output_event_queue.handle(),
            3..=3,
            (),
        ) {
            Ok(x) => x,
            Err(e) => {
                tracing::error!(
                    "Failed to create ZxdgOutputManagerV1 version 3. Does your compositor implement ZxdgOutputManagerV1?"
                );
                return Err(Error::Bind(e));
            }
        };

        let toplevel_list = if list_windows {
            globals
                .bind::<ExtForeignToplevelListV1, _, _>(&capture_event_queue.handle(), 1..=1, ())
                .ok()
        } else {
            None
        };
        let layer_shell = globals
            .bind::<ZwlrLayerShellV1, _, _>(&layer_event_queue.handle(), 1..=1, ())
            .ok();
        let compositor =
            match globals.bind::<WlCompositor, _, _>(&layer_event_queue.handle(), 3..=3, ()) {
                Ok(x) => x,
                Err(e) => {
                    tracing::error!(
                        "Failed to create compositor. Does your compositor implement WlCompositor?"
                    );
                    tracing::error!("err: {e}");
                    return Err(Error::ProtocolNotFound(
                        "WlCompositor not found".to_string(),
                    ));
                }
            };
        let viewporter = globals
            .bind::<WpViewporter, _, _>(&layer_event_queue.handle(), 1..=1, ())
            .ok();
        let screencopy_manager = globals
            .bind::<ZwlrScreencopyManagerV1, _, _>(&capture_event_queue.handle(), 3..=3, ())
            .ok();

        let image_copy_capture_manager = globals
            .bind::<ExtImageCopyCaptureManagerV1, _, _>(&capture_event_queue.handle(), 1..=1, ())
            .ok();

        let output_image_management = globals
            .bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(
                &capture_event_queue.handle(),
                1..=1,
                (),
            )
            .ok();
        let toplevel_source_manager = globals
            .bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(
                &capture_event_queue.handle(),
                1..=1,
                (),
            )
            .ok();
        let shm = globals.bind::<WlShm, _, _>(&capture_event_queue.handle(), 1..=1, ())?;

        Ok(WayshotRegisters {
            layer_event_queue: RefCell::new(layer_event_queue),
            capture_event_queue: RefCell::new(capture_event_queue),
            output_event_queue: RefCell::new(output_event_queue),
            zxdg_output_manager,
            toplevel_list,
            layer_shell,
            compositor,
            viewporter,
            shm,
            screencopy_manager,
            image_copy_capture_manager,
            output_image_management,
            toplevel_source_manager,
        })
    }

    /// Recommended if you already have a [`wayland_client::Connection`].
    pub fn from_connection(conn: Connection) -> Result<Self> {
        Self::connect(conn, true)
    }

    /// Connect for output capture without subscribing to window metadata.
    ///
    /// This connection never enumerates toplevels, even on refresh. Use
    /// [Self::new] when window selection or listing is needed.
    pub fn for_outputs() -> Result<Self> {
        Self::connect(Connection::connect_to_env()?, false)
    }

    fn connect(conn: Connection, list_windows: bool) -> Result<Self> {
        let (globals, _) = registry_queue_init::<WayshotState>(&conn)?;
        let registers = Self::init_bindings(&conn, &globals, list_windows)?;

        let mut initial_state = Self {
            conn,
            globals,
            output_infos: Vec::new(),
            toplevel_infos: Vec::new(),
            #[cfg(feature = "dmabuf")]
            dmabuf_state: None,
            toplevel_capture_support: false,
            image_copy_support: false,
            #[cfg(feature = "dmabuf")]
            find_dmabuf: false,
            registers,
        };
        initial_state.check_ext_image_copy_protocols();
        initial_state.check_toplevel_protocols();

        initial_state.load_outputs(true)?;
        if list_windows {
            let _ = initial_state.refresh_toplevels();
        }

        Ok(initial_state)
    }

    /// This function allows you to clone a [WayshotConnection] with most of its status
    /// sharing the same connection, and registered status
    /// NOTE: But globals, queues are new, and also, dmabuf_state will be reset to None
    pub fn try_clone(&self) -> Result<Self> {
        let conn = self.conn.clone();
        let (globals, _) = registry_queue_init::<WayshotState>(&conn)?;
        let layer_event_queue: EventQueue<LayerShellState> =
            conn.new_event_queue::<LayerShellState>();
        let capture_event_queue = conn.new_event_queue::<CaptureFrameState>();
        let output_event_queue = conn.new_event_queue::<OutputCaptureState>();
        let registers = WayshotRegisters {
            layer_event_queue: RefCell::new(layer_event_queue),
            capture_event_queue: RefCell::new(capture_event_queue),
            output_event_queue: RefCell::new(output_event_queue),
            zxdg_output_manager: self.registers.zxdg_output_manager.clone(),
            toplevel_list: self.registers.toplevel_list.clone(),
            layer_shell: self.registers.layer_shell.clone(),
            shm: self.registers.shm.clone(),
            compositor: self.registers.compositor.clone(),
            viewporter: self.registers.viewporter.clone(),
            screencopy_manager: self.registers.screencopy_manager.clone(),
            image_copy_capture_manager: self.registers.image_copy_capture_manager.clone(),
            output_image_management: self.registers.output_image_management.clone(),
            toplevel_source_manager: self.registers.toplevel_source_manager.clone(),
        };
        Ok(Self {
            conn,
            globals,
            output_infos: self.output_infos.clone(),
            toplevel_infos: self.toplevel_infos.clone(),
            #[cfg(feature = "dmabuf")]
            dmabuf_state: None,
            toplevel_capture_support: self.toplevel_capture_support,
            image_copy_support: self.image_copy_support,
            #[cfg(feature = "dmabuf")]
            find_dmabuf: false,
            registers,
        })
    }

    #[cfg(feature = "dmabuf")]
    fn has_gbm(&self) -> bool {
        self.dmabuf_state.is_some()
    }

    // NOTE: this function says if we need to try receive the gdm information from ext-image-copy
    #[cfg(feature = "dmabuf")]
    fn need_try_find_gbm(&self) -> bool {
        !self.has_gbm() && self.find_dmabuf
    }

    // Without the `dmabuf` feature there is no GBM/DRM device to negotiate, so we never
    // need to ask the compositor for dmabuf device information.
    #[cfg(not(feature = "dmabuf"))]
    fn need_try_find_gbm(&self) -> bool {
        false
    }

    ///Create a WayshotConnection struct having DMA-BUF support
    /// Using this connection is required to make use of the dmabuf functions
    ///# Parameters
    /// - conn: a Wayland connection
    /// - device_path: string pointing to the DRI device that is to be used for creating the DMA-BUFs on. For example: "/dev/dri/renderD128"
    #[cfg(feature = "dmabuf")]
    pub fn from_connection_with_dmabuf<P: AsRef<Path>>(
        conn: Connection,
        device_path: P,
    ) -> Result<Self> {
        let (globals, evq) = registry_queue_init::<WayshotState>(&conn)?;
        let registers = Self::init_bindings(&conn, &globals, true)?;
        let linux_dmabuf =
            globals.bind(&evq.handle(), 4..=ZwpLinuxDmabufV1::interface().version, ())?;
        let gpu = dispatch::Card::open(device_path)?;
        // init a GBM device
        let gbm = GBMDevice::new(gpu)?;
        let mut initial_state = Self {
            conn,
            globals,
            output_infos: Vec::new(),
            toplevel_infos: vec![],
            dmabuf_state: Some(DMABUFState {
                linux_dmabuf,
                gbmdev: gbm,
            }),
            toplevel_capture_support: false,
            image_copy_support: false,
            find_dmabuf: false,
            registers,
        };
        initial_state.check_ext_image_copy_protocols();
        initial_state.check_toplevel_protocols();

        initial_state.refresh_outputs()?;
        let _ = initial_state.refresh_toplevels();

        Ok(initial_state)
    }

    /// Check if the toplevel_capture is supported
    pub fn toplevel_capture_support(&self) -> bool {
        self.toplevel_capture_support
    }

    /// Check if the image copy is supported
    pub fn image_copy_support(&self) -> bool {
        self.image_copy_support
    }

    /// Fetch all accessible wayland outputs.
    pub fn get_all_outputs(&self) -> &[OutputInfo] {
        self.output_infos.as_slice()
    }

    /// refresh the outputs, to get new outputs
    pub fn refresh_outputs(&mut self) -> Result<()> {
        self.load_outputs(false)
    }

    fn load_outputs(&mut self, initial: bool) -> Result<()> {
        let mut state = OutputCaptureState {
            outputs: Vec::new(),
        };

        let event_queue = self.registers.output_event_queue.get_mut();
        let qh = event_queue.handle();
        let zxdg_output_manager = &self.registers.zxdg_output_manager;

        if initial {
            // registry_queue_init has just completed a round trip. Bind outputs
            // from that snapshot and batch their metadata requests.
            // Release the global list lock before sending requests on a shared connection.
            let names = self.globals.contents().with_list(|globals| {
                globals
                    .iter()
                    .filter(|g| g.interface == "wl_output" && g.version >= 4)
                    .map(|g| g.name)
                    .collect::<Vec<_>>()
            });
            for name in names {
                state.bind_output(self.globals.registry(), name, &qh);
            }
        } else {
            let _ = self.conn.display().get_registry(&qh, ());
            event_queue.roundtrip(&mut state)?;
        }

        // We loop over each output and request its position data.
        let xdg_outputs: Vec<ZxdgOutputV1> = state
            .outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                zxdg_output_manager.get_xdg_output(&output.wl_output, &qh, index)
            })
            .collect();

        event_queue.roundtrip(&mut state)?;

        for xdg_output in xdg_outputs {
            xdg_output.destroy();
        }

        if state.outputs.is_empty() {
            tracing::error!("Compositor did not advertise any wl_output devices!");
            return Err(Error::NoOutputs);
        }
        tracing::trace!("Outputs detected: {:#?}", state.outputs);
        self.output_infos = state.outputs;

        Ok(())
    }

    pub fn get_all_toplevels(&self) -> &[TopLevel] {
        self.toplevel_infos.as_slice()
    }

    pub fn refresh_toplevels(&mut self) -> Result<()> {
        let mut state = CaptureFrameState::new(self.need_try_find_gbm());

        let event_queue = self.registers.capture_event_queue.get_mut();
        event_queue.roundtrip(&mut state)?;

        self.toplevel_infos = std::mem::take(&mut state.toplevels);
        Ok(())
    }

    /// Query which `wl_shm::Format` the compositor supports for this output by performing a trial screenshot through wlr-screencopy protocol.
    /// # Parameters
    /// - `output`: Reference to the [WayshotTarget] to inspect.
    /// # Returns
    /// - A vector of `FrameFormat` if screen capture succeeds.
    /// - [`Error::ProtocolNotFound`] if wlr-screencopy protocol is not found.
    pub fn get_available_frame_formats(&self, target: &WayshotTarget) -> Result<Vec<FrameFormat>> {
        let mut state = match target {
            WayshotTarget::Screen(output) => {
                let (state, _) = self.capture_output_frame_get_state(output, 0, None)?;
                state
            }
            WayshotTarget::Toplevel(toplevel) => {
                let (state, _) = self.capture_toplevel_frame_get_state(toplevel, false)?;
                state
            }
        };

        Ok(std::mem::take(&mut state.formats))
    }

    /// Captures a screenshot into a shared memory buffer using a specified format, if available, and writes pixel data in the provided file descriptor.
    /// This function uses wlr-screencopy protocol to capture pixel data from a `WlOutput`.
    /// # Parameters
    /// - `output`: Reference to the [WlOutput] from which the frame is to be captured.
    /// - `cursor_overlay`: A boolean flag indicating whether the cursor should be included in the capture.
    /// - `fd`: file descriptor where the capture buffer will be written.
    /// - `frame_format`: `wl_shm::Format` to use for screen capture.
    /// - `capture_region`: Optional region specifying a sub-area of the output to capture. If `None`, the entire output is captured.
    /// # Returns
    /// - A `FrameGuard` instance that holds the screen capture result, if screen capture is successful and frame_format is supported.
    /// - [`Error::FramecopyFailed`] if screen capture fails.
    /// - [`Error::NoSupportedBufferFormat`] if frame_format is not supported for the given output.
    pub fn capture_output_frame_shm_fd_with_format<T: AsFd>(
        &self,
        output: &WlOutput,
        cursor_overlay: i32,
        fd: T,
        frame_format: wl_shm::Format,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<FrameGuard> {
        let (state, frame) =
            self.capture_output_frame_get_state(output, cursor_overlay, capture_region)?;
        if let Some(format) = state
            .formats
            .iter()
            .find(|f| f.format == frame_format)
            .copied()
        {
            let frame_guard: FrameGuard = self.image_copy_frame_inner(state, frame, format, fd)?;
            Ok(frame_guard)
        } else {
            Err(Error::NoSupportedBufferFormat)
        }
    }
    /// Get a FrameCopy instance with screenshot pixel data for any wl_output object.
    ///  Data will be written to fd.
    pub fn capture_output_frame_shm_fd<T: AsFd>(
        &self,
        output: &WlOutput,
        cursor_overlay: i32,
        fd: T,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(FrameFormat, FrameGuard)> {
        let (state, frame, frame_format) =
            self.capture_output_frame_get_state_shm(output, cursor_overlay, capture_region)?;
        let frame_guard = self.image_copy_frame_inner(state, frame, frame_format, fd)?;

        Ok((frame_format, frame_guard))
    }

    fn capture_output_frame_shm_from_file(
        &self,
        output: &WlOutput,
        cursor_overlay: bool,
        file: &File,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(FrameFormat, FrameGuard)> {
        let (state, frame, frame_format) =
            self.capture_output_frame_get_state_shm(output, cursor_overlay as i32, capture_region)?;

        file.set_len(frame_format.byte_size())?;

        let frame_guard = self.image_copy_frame_inner(state, frame, frame_format, file)?;

        Ok((frame_format, frame_guard))
    }
    /// Helper function/wrapper that uses the OpenGL extension OES_EGL_image to convert the EGLImage obtained from [`WayshotConnection::capture_target_frame_eglimage`]
    /// into a OpenGL texture.
    /// - The caller is supposed to setup everything required for the texture binding. An example call may look like:
    /// ```no_run, ignore
    /// gl::BindTexture(gl::TEXTURE_2D, self.gl_texture);
    /// gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as i32);
    /// wayshot_conn
    ///     .bind_output_frame_to_gl_texture(
    ///        &WayshotTarget::Screen(wayshot_conn.get_all_outputs()[0].wl_output),
    ///         true,
    ///        None)
    ///```
    /// # Parameters
    /// - `cursor_overlay`: A boolean flag indicating whether the cursor should be included in the capture.
    /// - `target`: Reference to the [WayshotTarget] from which the frame is to be captured.
    /// - `capture_region`: Optional region specifying a sub-area of the output to capture. If `None`, the entire output is captured.
    /// # Returns
    /// - If the function was found and called, an OK(()), note that this does not necessarily mean that binding was successful, only that the function was called.
    ///   The caller may check for any OpenGL errors using the standard routes.
    /// - If the function was not found, [`Error::EGLImageToTexProcNotFoundError`] is returned
    #[cfg(feature = "egl")]
    pub fn bind_target_frame_to_gl_texture(
        &self,
        target: &WayshotTarget,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<()> {
        let guard = self.capture_target_frame_eglimage(target, cursor_overlay, capture_region)?;
        crate::egl::bind_egl_image_to_gl_texture(&guard)
    }

    /// Obtain a screencapture in the form of a EGLImage.
    /// The display on which this image is created is obtained from the Wayland Connection.
    /// Uses the dma-buf provisions of the wlr-screencopy copy protocol to avoid VRAM->RAM copies
    /// It returns the captured frame as an `EGLImage`, wrapped in an `EGLImageGuard`
    /// for safe handling and cleanup.
    /// # Parameters
    /// - `target`: Reference to the [WayshotTarget] from which the frame is to be captured.
    /// - `cursor_overlay`: A boolean flag indicating whether the cursor should be included in the capture.
    /// - `capture_region`: Optional region specifying a sub-area of the output to capture. If `None`, the entire output is captured.
    ///
    /// # Returns
    /// If successful, an EGLImageGuard which contains a pointer 'image' to the created EGLImage
    /// On error, the EGL [error code](https://registry.khronos.org/EGL/sdk/docs/man/html/eglGetError.xhtml) is returned via this crates Error type
    #[cfg(feature = "egl")]
    pub fn capture_target_frame_eglimage(
        &self,
        target: &WayshotTarget,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<EGLImageGuard> {
        let egl_display = crate::egl::get_egl_display_wl(&self.conn.display())?;
        tracing::trace!("eglDisplay obtained from Wayland connection's display");
        crate::egl::initialize_egl(egl_display)?;
        self.capture_target_frame_eglimage_on_display(
            egl_display,
            target,
            cursor_overlay,
            capture_region,
        )
    }

    /// Obtain a screencapture in the form of a EGLImage on the given EGLDisplay.
    ///
    /// Uses the dma-buf provisions of the wlr-screencopy copy protocol to avoid VRAM->RAM copies
    /// It returns the captured frame as an `EGLImage`, wrapped in an `EGLImageGuard`
    /// for safe handling and cleanup.
    /// # Parameters
    /// - `egl_display`: The `EGLDisplay` on which the image should be created.
    /// - `cursor_overlay`: A boolean flag indicating whether the cursor should be included in the capture.
    /// - `target`: Reference to the `WayshotTarget` from which the frame is to be captured.
    /// - `capture_region`: Optional region specifying a sub-area of the output to capture. If `None`, the entire output is captured.
    ///
    /// # Returns
    /// If successful, an EGLImageGuard which contains a pointer 'image' to the created EGLImage
    /// On error, the EGL [error code](https://registry.khronos.org/EGL/sdk/docs/man/html/eglGetError.xhtml) is returned via this crates Error type
    #[cfg(feature = "egl")]
    pub fn capture_target_frame_eglimage_on_display(
        &self,
        egl_display: crate::egl::EglDisplay,
        target: &WayshotTarget,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<EGLImageGuard> {
        let (frame_format, _guard, bo) =
            self.capture_target_frame_dmabuf(target, cursor_overlay, capture_region)?;
        crate::egl::create_egl_image_from_dmabuf(egl_display, &bo, &frame_format)
    }

    /// Obtain a screencapture in the form of a WlBuffer backed by a GBM Bufferobject on the GPU.
    /// Uses the dma-buf provisions of the wlr-screencopy copy protocol to avoid VRAM->RAM copies
    /// The captured frame is returned as a tuple containing the frame format, a guard to manage
    /// the WlBuffer's cleanup on drop, and the underlying `BufferObject`.
    /// - `cursor_overlay`: A boolean flag indicating whether the cursor should be included in the capture.
    /// - `output`: Reference to the `WlOutput` from which the frame is to be captured.
    /// - `capture_region`: Optional region specifying a sub-area of the output to capture. If `None`, the entire output is captured.
    ///# Returns
    /// On success, returns a tuple containing the frame format,
    ///   a guard to manage the frame's lifecycle, and the GPU-backed `BufferObject`.
    /// # Errors
    /// - Returns `NoDMAStateError` if the DMA-BUF state is not initialized a the time of initialization of this struct.
    #[cfg(feature = "dmabuf")]
    pub fn capture_target_frame_dmabuf(
        &self,
        target: &WayshotTarget,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(DMAFrameFormat, DMAFrameGuard, BufferObject<()>)> {
        let Some(dmabuf_state) = &self.dmabuf_state else {
            return Err(Error::NoDMAStateError);
        };

        let (state, frame) =
            self.capture_target_frame_get_state(target, cursor_overlay, capture_region)?;
        if state.dmabuf_formats.is_empty() {
            return Err(Error::NoSupportedBufferFormat);
        }

        let frame_format = state.dmabuf_formats[0];
        tracing::trace!("Selected frame buffer format: {:#?}", frame_format);
        let gbm = &dmabuf_state.gbmdev;
        let bo = gbm.create_buffer_object::<()>(
            frame_format.size.width,
            frame_format.size.height,
            gbm::Format::try_from(frame_format.format)?,
            BufferObjectFlags::RENDERING | BufferObjectFlags::LINEAR,
        )?;

        let stride = bo.stride();
        let modifier: u64 = bo.modifier().into();
        tracing::debug!(
            "Created GBM Buffer object with input frame format {:#?}, stride {:#?} and modifier {:#?} ",
            frame_format,
            stride,
            modifier
        );
        let frame_guard = self.capture_output_frame_inner_dmabuf(
            state,
            frame,
            frame_format,
            stride,
            modifier,
            bo.fd_for_plane(0).unwrap(),
        )?;

        Ok((frame_format, frame_guard, bo))
    }
    // This API is exposed to provide users with access to window manager (WM)
    // information. For instance, enabling Vulkan in wlroots alters the display
    // format. Consequently, using PipeWire to capture streams without knowing
    // the current format can lead to color distortion. This function attempts
    // a trial screenshot to determine the screen's properties.
    fn capture_output_frame_get_state_wlr(
        &self,
        mut state: CaptureFrameState,
        output: &WlOutput,
        cursor_overlay: i32,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(CaptureFrameState, WayshotFrame)> {
        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        let qh = event_queue.handle();
        let screencopy_manager =
            self.registers
                .screencopy_manager
                .as_ref()
                .ok_or(Error::ProtocolNotFound(
                    "ZwlrScreencopyManagerV1".to_string(),
                ))?;

        tracing::debug!("Capturing output(shm buffer)...");
        let frame = if let Some(embedded_region) = capture_region {
            screencopy_manager.capture_output_region(
                cursor_overlay,
                output,
                embedded_region.inner.position.x,
                embedded_region.inner.position.y,
                embedded_region.inner.size.width as i32,
                embedded_region.inner.size.height as i32,
                &qh,
                (),
            )
        } else {
            screencopy_manager.capture_output(cursor_overlay, output, &qh, ())
        };

        // Empty internal event buffer until buffer_done is set to true which is when the Buffer done
        // event is fired, aka the capture from the compositor is successful.
        while !state.buffer_done.load(Ordering::SeqCst) {
            event_queue.blocking_dispatch(&mut state)?;
        }

        tracing::trace!(
            "Received compositor frame buffer formats: {:#?}",
            state.formats
        );
        Ok((state, WayshotFrame::WlrScreenshot(frame)))
    }

    fn capture_output_frame_get_state_ext(
        &self,
        mut state: CaptureFrameState,
        cursor_overlay: i32,
        output: &WlOutput,
    ) -> Result<(CaptureFrameState, WayshotFrame)> {
        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        let manager =
            self.registers
                .image_copy_capture_manager
                .as_ref()
                .ok_or(Error::ProtocolNotFound(
                    "ExtImageCopyCaptureManagerV1".to_owned(),
                ))?;
        let qh = event_queue.handle();
        let output_management =
            self.registers
                .output_image_management
                .as_ref()
                .ok_or(Error::ProtocolNotFound(
                    "ExtOutputImageCaptureSourceManagerV1".to_string(),
                ))?;
        let source = output_management.create_source(output, &qh, ());
        let options = Options::from_bits(cursor_overlay.try_into().unwrap_or(0))
            .unwrap_or(Options::PaintCursors);
        let session = manager.create_session(&source, options, &qh, ());
        let frame = session.create_frame(&qh, ());
        state.ext_session = Some(session);
        state.ext_source = Some(source);
        while !state.session_done {
            event_queue.blocking_dispatch(&mut state)?;
        }
        tracing::trace!(
            "Received compositor frame buffer formats: {:#?}",
            state.formats
        );

        Ok((state, WayshotFrame::ExtImageCopy(frame)))
    }

    fn capture_output_frame_get_state_shm(
        &self,
        output: &WlOutput,
        cursor_overlay: i32,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(CaptureFrameState, WayshotFrame, FrameFormat)> {
        let (state, frame) =
            self.capture_output_frame_get_state(output, cursor_overlay, capture_region)?;
        // Filter advertised wl_shm formats and select the first one that matches.
        let frame_format = state
            .formats
            .iter()
            .find(|frame| {
                matches!(
                    frame.format,
                    wl_shm::Format::Xbgr2101010
                        | wl_shm::Format::Abgr2101010
                        | wl_shm::Format::Argb8888
                        | wl_shm::Format::Xrgb8888
                        | wl_shm::Format::Xbgr8888
                        | wl_shm::Format::Bgr888
                )
            })
            .copied()
            // Check if frame format exists.
            .ok_or_else(|| {
                tracing::error!("No suitable frame format found");
                Error::NoSupportedBufferFormat
            })?;
        tracing::trace!("Selected frame buffer format: {:#?}", frame_format);

        Ok((state, frame, frame_format))
    }

    /// Capture the target the the current state, the result include `CaptureFrameState`,
    /// `EventQueue<CaptureFrameState>` and a [WayshotFrame]
    pub fn capture_target_frame_get_state(
        &self,
        target: &WayshotTarget,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(CaptureFrameState, WayshotFrame)> {
        match target {
            WayshotTarget::Screen(output) => {
                self.capture_output_frame_get_state(output, cursor_overlay as i32, capture_region)
            }
            WayshotTarget::Toplevel(toplevel) => {
                self.capture_toplevel_frame_get_state(toplevel, cursor_overlay)
            }
        }
    }

    // This API is exposed to provide users with access to window manager (WM)
    // information. For instance, enabling Vulkan in wlroots alters the display
    // format. Consequently, using PipeWire to capture streams without knowing
    // the current format can lead to color distortion. This function attempts
    // a trial screenshot to determine the screen's properties.
    pub fn capture_output_frame_get_state(
        &self,
        output: &WlOutput,
        cursor_overlay: i32,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(CaptureFrameState, WayshotFrame)> {
        let state = CaptureFrameState::new(self.need_try_find_gbm());
        if self.registers.image_copy_capture_manager.is_some() {
            self.capture_output_frame_get_state_ext(state, cursor_overlay, output)
        } else {
            self.capture_output_frame_get_state_wlr(state, output, cursor_overlay, capture_region)
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "dmabuf")]
    fn capture_output_frame_inner_dmabuf<T: AsFd>(
        &self,
        state: CaptureFrameState,
        frame: WayshotFrame,
        frame_format: DMAFrameFormat,
        stride: u32,
        modifier: u64,
        fd: T,
    ) -> Result<DMAFrameGuard> {
        match &frame {
            WayshotFrame::WlrScreenshot(frame) => self.capture_output_frame_inner_dmabuf_wlr(
                state,
                frame,
                frame_format,
                stride,
                modifier,
                fd,
            ),
            WayshotFrame::ExtImageCopy(frame) => self.capture_output_frame_inner_dmabuf_ext(
                state,
                frame,
                frame_format,
                stride,
                modifier,
                fd,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "dmabuf")]
    fn capture_output_frame_inner_dmabuf_ext<T: AsFd>(
        &self,
        mut state: CaptureFrameState,
        frame: &ExtImageCopyCaptureFrameV1,
        frame_format: DMAFrameFormat,
        stride: u32,
        modifier: u64,
        fd: T,
    ) -> Result<DMAFrameGuard> {
        // Connecting to wayland environment.
        let Some(dmabuf_state) = &self.dmabuf_state else {
            return Err(Error::NoDMAStateError);
        };
        let fd = fd.as_fd();

        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        // Connecting to wayland environment.
        let qh = event_queue.handle();

        let linux_dmabuf = &dmabuf_state.linux_dmabuf;
        let dma_width = frame_format.size.width;
        let dma_height = frame_format.size.height;

        let dma_params = linux_dmabuf.create_params(&qh, ());

        dma_params.add(
            fd.as_fd(),
            0,
            0,
            stride,
            (modifier >> 32) as u32,
            (modifier & 0xffffffff) as u32,
        );
        tracing::trace!("Called  ZwpLinuxBufferParamsV1::create_params ");
        let dmabuf_wlbuf = dma_params.create_immed(
            dma_width as i32,
            dma_height as i32,
            frame_format.format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &qh,
            (),
        );
        // Copy the pixel data advertised by the compositor into the buffer we just created.
        frame.attach_buffer(&dmabuf_wlbuf);
        frame.capture();
        // On copy the Ready / Failed events are fired by the frame object, so here we check for them.
        loop {
            // Basically reads, if frame state is not None then...
            if let Some(frame_state) = state.state {
                match frame_state {
                    FrameState::Failed => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailed);
                    }
                    FrameState::FailedWithReason(reason) => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailedWithReason(reason));
                    }
                    FrameState::Finished => {
                        event_queue.roundtrip(&mut state)?;
                        tracing::trace!("Frame copy finished");
                        return Ok(DMAFrameGuard {
                            buffer: dmabuf_wlbuf,
                        });
                    }
                }
            }

            event_queue.blocking_dispatch(&mut state)?;
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "dmabuf")]
    fn capture_output_frame_inner_dmabuf_wlr<T: AsFd>(
        &self,
        mut state: CaptureFrameState,
        frame: &ZwlrScreencopyFrameV1,
        frame_format: DMAFrameFormat,
        stride: u32,
        modifier: u64,
        fd: T,
    ) -> Result<DMAFrameGuard> {
        let Some(dmabuf_state) = &self.dmabuf_state else {
            return Err(Error::NoDMAStateError);
        };
        let fd = fd.as_fd();

        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        // Connecting to wayland environment.
        let qh = event_queue.handle();

        let linux_dmabuf = &dmabuf_state.linux_dmabuf;
        let dma_width = frame_format.size.width;
        let dma_height = frame_format.size.height;

        let dma_params = linux_dmabuf.create_params(&qh, ());

        dma_params.add(
            fd.as_fd(),
            0,
            0,
            stride,
            (modifier >> 32) as u32,
            (modifier & 0xffffffff) as u32,
        );
        tracing::trace!("Called  ZwpLinuxBufferParamsV1::create_params ");
        let dmabuf_wlbuf = dma_params.create_immed(
            dma_width as i32,
            dma_height as i32,
            frame_format.format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &qh,
            (),
        );
        tracing::trace!("Called  ZwpLinuxBufferParamsV1::create_immed to create WlBuffer ");
        // Copy the pixel data advertised by the compositor into the buffer we just created.
        frame.copy(&dmabuf_wlbuf);
        tracing::debug!("wlr-screencopy copy() with dmabuf complete");

        // On copy the Ready / Failed events are fired by the frame object, so here we check for them.
        loop {
            // Basically reads, if frame state is not None then...
            if let Some(frame_state) = state.state {
                match frame_state {
                    FrameState::Failed => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailed);
                    }
                    FrameState::FailedWithReason(reason) => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailedWithReason(reason));
                    }
                    FrameState::Finished => {
                        event_queue.roundtrip(&mut state)?;
                        tracing::trace!("Frame copy finished");
                        return Ok(DMAFrameGuard {
                            buffer: dmabuf_wlbuf,
                        });
                    }
                }
            }

            event_queue.blocking_dispatch(&mut state)?;
        }
    }

    fn image_copy_frame_inner<T: AsFd>(
        &self,
        state: CaptureFrameState,
        frame: WayshotFrame,
        frame_format: FrameFormat,
        fd: T,
    ) -> Result<FrameGuard> {
        match &frame {
            WayshotFrame::WlrScreenshot(frame) => {
                self.wlr_screencopy_inner(state, frame, frame_format, fd)
            }
            WayshotFrame::ExtImageCopy(frame) => {
                self.ext_image_copy_frame_inner(state, frame, frame_format, fd)
            }
        }
    }

    fn wlr_screencopy_inner<T: AsFd>(
        &self,
        mut state: CaptureFrameState,
        frame: &ZwlrScreencopyFrameV1,
        frame_format: FrameFormat,
        fd: T,
    ) -> Result<FrameGuard> {
        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        // Connecting to wayland environment.
        let qh = event_queue.handle();

        let shm = &self.registers.shm;

        let shm_pool = shm.create_pool(
            fd.as_fd(),
            frame_format
                .byte_size()
                .try_into()
                .map_err(|_| Error::BufferTooSmall)?,
            &qh,
            (),
        );
        let buffer = shm_pool.create_buffer(
            0,
            frame_format.size.width as i32,
            frame_format.size.height as i32,
            frame_format.stride as i32,
            frame_format.format,
            &qh,
            (),
        );

        // Copy the pixel data advertised by the compositor into the buffer we just created.
        frame.copy(&buffer);
        // On copy the Ready / Failed events are fired by the frame object, so here we check for them.
        loop {
            // Basically reads, if frame state is not None then...
            if let Some(frame_state) = state.state {
                match frame_state {
                    FrameState::Failed | FrameState::FailedWithReason(_) => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailed);
                    }
                    FrameState::Finished => {
                        event_queue.roundtrip(&mut state)?;
                        tracing::trace!("Frame copy finished");
                        return Ok(FrameGuard {
                            buffer,
                            shm_pool,
                            size: frame_format.size,
                            transform: state.transform,
                        });
                    }
                }
            }

            event_queue.blocking_dispatch(&mut state)?;
        }
    }

    fn ext_image_copy_frame_inner<T: AsFd>(
        &self,
        mut state: CaptureFrameState,
        frame: &ExtImageCopyCaptureFrameV1,
        frame_format: FrameFormat,
        fd: T,
    ) -> Result<FrameGuard> {
        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        // Connecting to wayland environment.
        let qh = event_queue.handle();

        let shm = &self.registers.shm;
        // Instantiate shm global.
        let shm_pool = shm.create_pool(
            fd.as_fd(),
            frame_format
                .byte_size()
                .try_into()
                .map_err(|_| Error::BufferTooSmall)?,
            &qh,
            (),
        );
        let buffer = shm_pool.create_buffer(
            0,
            frame_format.size.width as i32,
            frame_format.size.height as i32,
            frame_format.stride as i32,
            frame_format.format,
            &qh,
            (),
        );

        // Copy the pixel data advertised by the compositor into the buffer we just created.
        frame.attach_buffer(&buffer);
        frame.capture();
        // On copy the Ready / Failed events are fired by the frame object, so here we check for them.
        loop {
            // Basically reads, if frame state is not None then...
            if let Some(frame_state) = state.state {
                match frame_state {
                    FrameState::Failed => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailed);
                    }
                    FrameState::FailedWithReason(reason) => {
                        tracing::error!("Frame copy failed");
                        return Err(Error::FramecopyFailedWithReason(reason));
                    }
                    FrameState::Finished => {
                        event_queue.roundtrip(&mut state)?;
                        tracing::trace!("Frame copy finished");
                        return Ok(FrameGuard {
                            buffer,
                            shm_pool,
                            size: frame_format.size,
                            transform: state.transform,
                        });
                    }
                }
            }

            event_queue.blocking_dispatch(&mut state)?;
        }
    }

    /// Get a FrameCopy instance with screenshot pixel data for any wl_output object.
    #[tracing::instrument(skip_all, fields(output = format!("{output_info}"), region = capture_region.map(|r| format!("{r:}")).unwrap_or("fullscreen".to_string())))]
    fn capture_frame_copy(
        &self,
        output_info: &OutputInfo,
        cursor_overlay: bool,
        capture_region: Option<EmbeddedRegion>,
    ) -> Result<(FrameCopy, FrameGuard)> {
        // Create an in memory file and return it's file descriptor.
        let fd = create_shm_fd()?;
        // Create a writable memory map backed by a mem_file.
        let mem_file = File::from(fd);

        let (frame_format, frame_guard) = self.capture_output_frame_shm_from_file(
            &output_info.wl_output,
            cursor_overlay,
            &mem_file,
            capture_region,
        )?;

        let frame_mmap = unsafe { MmapMut::map_mut(&mem_file)? };

        let transform = frame_guard.transform.unwrap_or(output_info.transform);
        let rotated_physical_size = match transform {
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => {
                Size {
                    width: frame_format.size.height,
                    height: frame_format.size.width,
                }
            }
            _ => frame_format.size,
        };
        let frame_copy = FrameCopy {
            frame_format,
            frame_color_type: image::ColorType::Rgb8,
            frame_data: FrameData::Mmap(frame_mmap),
            transform,
            logical_region: capture_region
                .map(|capture_region| capture_region.logical())
                .unwrap_or(output_info.logical_region),
            physical_size: rotated_physical_size,
            color_converted: false,
        };
        tracing::debug!("Created frame copy: {:#?}", frame_copy);
        Ok((frame_copy, frame_guard))
    }

    pub fn capture_frame_copies(
        &self,
        output_capture_regions: &[(OutputInfo, Option<EmbeddedRegion>)],
        cursor_overlay: bool,
    ) -> Result<Vec<(FrameCopy, FrameGuard, OutputInfo)>> {
        output_capture_regions
            .iter()
            .map(|(output_info, capture_region)| {
                self.capture_frame_copy(output_info, cursor_overlay, *capture_region)
                    .map(|(frame_copy, frame_guard)| (frame_copy, frame_guard, output_info.clone()))
            })
            .collect()
    }

    /// Create a layer shell surface for each output,
    /// render the screen captures on them and use the callback to select a region from them
    fn overlay_frames_and_select_region<F>(
        &self,
        frames: &[(FrameCopy, FrameGuard, OutputInfo)],
        callback: F,
    ) -> Result<LogicalRegion>
    where
        F: Fn(&WayshotConnection) -> Result<LogicalRegion, Error>,
    {
        let mut state = LayerShellState {
            configured_outputs: HashSet::new(),
        };
        let mut layer_event_queue = self.registers.layer_event_queue.borrow_mut();
        let qh = layer_event_queue.handle();

        let compositor = &self.registers.compositor;

        let layer_shell = match self.registers.layer_shell.clone() {
            Some(x) => x,
            None => {
                tracing::error!(
                    "Failed to create layer shell. Does your compositor implement WlrLayerShellV1?"
                );
                return Err(Error::ProtocolNotFound(
                    "WlrLayerShellV1 not found".to_string(),
                ));
            }
        };

        let viewporter = &self.registers.viewporter;
        if viewporter.is_none() {
            tracing::info!(
                "Compositor does not support wp_viewporter, display scaling may be inaccurate."
            );
        }

        let mut layer_shell_surfaces = Vec::with_capacity(frames.len());

        for (frame_copy, frame_guard, output_info) in frames {
            tracing::span!(
                tracing::Level::DEBUG,
                "overlay_frames::surface",
                output = format!("{output_info}")
            )
            .in_scope(|| -> Result<()> {
                let surface = compositor.create_surface(&qh, ());

                let layer_surface = layer_shell.get_layer_surface(
                    &surface,
                    Some(&output_info.wl_output),
                    Layer::Overlay,
                    "wayshot".to_string(),
                    &qh,
                    output_info.wl_output.clone(),
                );

                layer_surface.set_exclusive_zone(-1);
                layer_surface.set_anchor(Anchor::all());

                debug!("Committing surface creation changes.");
                surface.commit();

                debug!("Waiting for layer surface to be configured.");
                while !state.configured_outputs.contains(&output_info.wl_output) {
                    layer_event_queue.blocking_dispatch(&mut state)?;
                }

                surface.set_buffer_transform(frame_copy.transform);
                // surface.set_buffer_scale(output_info.scale());
                surface.attach(Some(&frame_guard.buffer), 0, 0);

                if let Some(viewporter) = viewporter.as_ref() {
                    let viewport = viewporter.get_viewport(&surface, &qh, ());
                    viewport.set_destination(
                        output_info.logical_region.inner.size.width as i32,
                        output_info.logical_region.inner.size.height as i32,
                    );
                }

                debug!("Committing surface with attached buffer.");
                surface.commit();
                layer_shell_surfaces.push((surface, layer_surface));
                layer_event_queue.roundtrip(&mut state)?;

                Ok(())
            })?;
        }

        let callback_result = callback(self);

        debug!("Unmapping and destroying layer shell surfaces.");
        for (surface, layer_shell_surface) in layer_shell_surfaces.iter() {
            surface.attach(None, 0, 0);
            surface.commit(); //unmap surface by committing a null buffer
            layer_shell_surface.destroy();
        }
        layer_event_queue.roundtrip(&mut state)?;

        callback_result
    }

    /// Take a screenshot from the specified region.
    #[tracing::instrument(skip_all, fields(max_scale = tracing::field::Empty))]
    fn screenshot_region_capturer(
        &self,
        region_capturer: RegionCapturer,
        cursor_overlay: bool,
    ) -> Result<DynamicImage> {
        let ext_top_level_support = self.toplevel_capture_support();
        // Keep the existing output scale for ext-image-copy region captures,
        // even when the highest-scale output does not intersect the region.
        let region_all_output_scale = if ext_top_level_support
            && matches!(&region_capturer, RegionCapturer::Region(_))
            && !self.get_all_outputs().is_empty()
        {
            Some(
                self.get_all_outputs()
                    .iter()
                    .map(|output| output.scale())
                    .fold(1.0, f64::max),
            )
        } else {
            None
        };
        let outputs_capture_regions: Vec<(OutputInfo, Option<EmbeddedRegion>)> =
            match region_capturer {
                RegionCapturer::Outputs(ref outputs) => outputs
                    .iter()
                    .map(|output_info| (output_info.clone(), None))
                    .collect(),
                RegionCapturer::Region(capture_region) => self
                    .get_all_outputs()
                    .iter()
                    .filter_map(|output_info| {
                        if ext_top_level_support {
                            // ext-image-copy captures whole outputs, so skip outputs
                            // that do not intersect the requested region.
                            return EmbeddedRegion::new(capture_region, output_info.into())
                                .map(|_| (output_info.clone(), None));
                        }
                        tracing::span!(
                            tracing::Level::DEBUG,
                            "filter_map",
                            output = format!(
                                "{output_info} at {region}",
                                output_info = format!("{output_info}"),
                                region = LogicalRegion::from(output_info),
                            ),
                            capture_region = format!("{}", capture_region),
                        )
                        .in_scope(|| {
                            if let Some(relative_region) =
                                EmbeddedRegion::new(capture_region, output_info.into())
                            {
                                tracing::debug!("Intersection found: {}", relative_region);
                                Some((output_info.clone(), Some(relative_region)))
                            } else {
                                tracing::debug!("No intersection found");
                                None
                            }
                        })
                    })
                    .collect(),
                RegionCapturer::Freeze(_) => self
                    .get_all_outputs()
                    .iter()
                    .map(|output_info| (output_info.clone(), None))
                    .collect(),
            };

        let frames = self.capture_frame_copies(&outputs_capture_regions, cursor_overlay)?;

        let optimize_region = matches!(&region_capturer, RegionCapturer::Region(_));
        let capture_region: LogicalRegion = match region_capturer {
            RegionCapturer::Outputs(outputs) => outputs.as_slice().try_into()?,
            RegionCapturer::Region(region) => region,
            RegionCapturer::Freeze(callback) => {
                self.overlay_frames_and_select_region(&frames, callback)?
            }
        };

        // TODO When freeze was used, we can still further remove the outputs
        // that don't intersect with the capture region.

        thread::scope(|scope| {
            let max_scale = region_all_output_scale.unwrap_or_else(|| {
                outputs_capture_regions
                    .iter()
                    .map(|(output_info, _)| output_info.scale())
                    .fold(1.0, f64::max)
            });

            tracing::Span::current().record("max_scale", max_scale);

            // A region outside all outputs previously produced a transparent image.
            if frames.is_empty() && region_all_output_scale.is_some() {
                return Ok(DynamicImage::new_rgba8(
                    (capture_region.inner.size.width as f64 * max_scale) as u32,
                    (capture_region.inner.size.height as f64 * max_scale) as u32,
                ));
            }

            let rotate_join_handles = frames
                .into_iter()
                .map(|(mut frame_copy, _, _)| {
                    scope.spawn(move || {
                        let mut logical_region = frame_copy.logical_region;
                        // Perform in-place color conversion directly on the mmap buffer
                        // to avoid cloning. Calling `get_image()` here would force an
                        // immediate clone.
                        let frame_color_type = frame_copy.convert_color_inplace()?;

                        let image = match frame_color_type {
                            image::ColorType::Rgba8 | image::ColorType::Rgb8 => {
                                let mut image: DynamicImage = (&frame_copy).try_into()?;
                                if optimize_region {
                                    (image, logical_region) = image_util::crop_before_upscale(
                                        image,
                                        logical_region,
                                        capture_region,
                                        max_scale,
                                    );
                                }
                                image_util::resize_image_buffer(
                                    image,
                                    logical_region.inner.size,
                                    max_scale,
                                )
                            }
                            _ => return Err(Error::InvalidColor),
                        };

                        Ok((image, logical_region))
                    })
                })
                .collect::<Vec<_>>();

            rotate_join_handles
                .into_iter()
                .flat_map(|join_handle| join_handle.join())
                .fold(
                    None,
                    |composite_image: Option<Result<_>>, image: Result<_>| {
                        // Default to a transparent image.
                        let composite_image = composite_image.unwrap_or_else(|| {
                            Ok(DynamicImage::new_rgba8(
                                (capture_region.inner.size.width as f64 * max_scale) as u32,
                                (capture_region.inner.size.height as f64 * max_scale) as u32,
                            ))
                        });

                        Some(|| -> Result<_> {
                            let mut composite_image = composite_image?;
                            let (image, frame_region) = image?;
                            let (x, y) = (
                                ((frame_region.inner.position.x as f64
                                    - capture_region.inner.position.x as f64)
                                    * max_scale) as i64,
                                ((frame_region.inner.position.y as f64
                                    - capture_region.inner.position.y as f64)
                                    * max_scale) as i64,
                            );
                            tracing::span!(
                                tracing::Level::DEBUG,
                                "replace",
                                frame_copy_region = format!("{}", frame_region),
                                capture_region = format!("{}", capture_region),
                                x = x,
                                y = y,
                            )
                            .in_scope(|| {
                                tracing::debug!("Replacing parts of the final image");
                                image::imageops::replace(&mut composite_image, &image, x, y);
                            });

                            Ok(composite_image)
                        }())
                    },
                )
                .ok_or_else(|| {
                    tracing::error!("Provided capture region doesn't intersect with any outputs!");
                    Error::NoOutputs
                })?
        })
    }

    pub fn screenshot(
        &self,
        capture_region: LogicalRegion,
        cursor_overlay: bool,
    ) -> Result<DynamicImage> {
        self.screenshot_region_capturer(RegionCapturer::Region(capture_region), cursor_overlay)
    }

    /// Take a screenshot, overlay the screenshot, run the callback, and then
    /// unfreeze the screenshot and return the selected region.
    pub fn screenshot_freeze<F>(&self, callback: F, cursor_overlay: bool) -> Result<DynamicImage>
    where
        F: Fn(&WayshotConnection) -> Result<LogicalRegion> + 'static,
    {
        self.screenshot_region_capturer(RegionCapturer::Freeze(Box::new(callback)), cursor_overlay)
    }

    /// Take a screenshot from one output
    pub fn screenshot_single_output<W>(
        &self,
        output_info: W,
        cursor_overlay: bool,
    ) -> Result<DynamicImage>
    where
        W: ToOutputInfo,
    {
        let output_info = &output_info.output_info();
        let (mut frame_copy, _) = self.capture_frame_copy(output_info, cursor_overlay, None)?;
        frame_copy.get_image()
    }

    /// Take a screenshot from all of the specified outputs.
    pub fn screenshot_outputs(
        &self,
        outputs: &[OutputInfo],
        cursor_overlay: bool,
    ) -> Result<DynamicImage> {
        if outputs.is_empty() {
            return Err(Error::NoOutputs);
        }

        self.screenshot_region_capturer(RegionCapturer::Outputs(outputs.to_owned()), cursor_overlay)
    }

    /// Take a screenshot from all accessible outputs.
    pub fn screenshot_all(&self, cursor_overlay: bool) -> Result<DynamicImage> {
        self.screenshot_outputs(self.get_all_outputs(), cursor_overlay)
    }

    /// Take a screenshot from a specific toplevel (window).
    pub fn screenshot_toplevel<T: AsExtForeignToplevel>(
        &self,
        toplevel: T,
        cursor_overlay: bool,
    ) -> Result<DynamicImage> {
        // Back the buffer with a shm file of the required size
        let fd = create_shm_fd()?;
        let memfile = File::from(fd);
        // Determine a suitable shm FrameFormat for this frame
        let (frame_format, guard) = self.capture_toplevel_frame_shm_from_file(
            cursor_overlay,
            toplevel.toplevel(),
            &memfile,
        )?;

        // Map and convert to image
        let frame_mmap = unsafe { MmapMut::map_mut(&memfile)? };
        let mut frame_copy = FrameCopy {
            frame_format,
            frame_color_type: image::ColorType::Rgb8, // will be updated by get_image
            frame_data: FrameData::Mmap(frame_mmap),
            transform: guard.transform.unwrap_or(Transform::Normal),
            logical_region: LogicalRegion {
                inner: crate::region::Region {
                    position: crate::region::Position { x: 0, y: 0 },
                    size: frame_format.size,
                },
            },
            physical_size: frame_format.size,
            color_converted: false,
        };

        frame_copy.get_image()
    }

    fn capture_toplevel_frame_get_state(
        &self,
        toplevel: &ExtForeignToplevelHandleV1,
        cursor_overlay: bool,
    ) -> Result<(CaptureFrameState, WayshotFrame)> {
        // Create state and event queue similar to other ext-image flows
        let mut state = CaptureFrameState::new(self.need_try_find_gbm());
        let mut event_queue = self.registers.capture_event_queue.borrow_mut();
        let qh = event_queue.handle();

        let manager =
            self.registers
                .image_copy_capture_manager
                .as_ref()
                .ok_or(Error::ProtocolNotFound(
                    "ExtImageCopyCaptureManagerV1".to_string(),
                ))?;
        let toplevel_source_manager =
            self.registers
                .toplevel_source_manager
                .as_ref()
                .ok_or(Error::ProtocolNotFound(
                    "ExtForeignToplevelImageCaptureSourceManagerV1".to_string(),
                ))?;
        // Bind managers

        let source = toplevel_source_manager.create_source(toplevel, &qh, ());

        // Options follow the same pattern as output capture
        let options = if cursor_overlay {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let session = manager.create_session(&source, options, &qh, ());
        let frame = session.create_frame(&qh, ());
        state.ext_session = Some(session);
        state.ext_source = Some(source);
        while !state.session_done {
            event_queue.blocking_dispatch(&mut state)?;
        }

        Ok((state, WayshotFrame::ExtImageCopy(frame)))
    }

    pub fn capture_toplevel_frame_shm_fd<T: AsFd>(
        &mut self,
        toplevel: &ExtForeignToplevelHandleV1,
        cursor_overlay: bool,
        fd: T,
    ) -> Result<(FrameFormat, FrameGuard)> {
        let (state, frame, frame_format) =
            self.capture_toplevel_frame_get_state_shm(toplevel, cursor_overlay)?;
        let WayshotFrame::ExtImageCopy(frame) = &frame else {
            unreachable!()
        };
        let frame_guard = self.ext_image_copy_frame_inner(state, frame, frame_format, fd)?;
        Ok((frame_format, frame_guard))
    }

    pub fn capture_toplevel_frame_shm_fd_with_format<T: AsFd>(
        &mut self,
        toplevel: &ExtForeignToplevelHandleV1,
        cursor_overlay: bool,
        fd: T,
        frame_format: wl_shm::Format,
    ) -> Result<FrameGuard> {
        let (state, frame) = self.capture_toplevel_frame_get_state(toplevel, cursor_overlay)?;

        let WayshotFrame::ExtImageCopy(frame) = &frame else {
            unreachable!()
        };
        if let Some(format) = state
            .formats
            .iter()
            .find(|f| f.format == frame_format)
            .copied()
        {
            let frame_guard: FrameGuard =
                self.ext_image_copy_frame_inner(state, frame, format, fd)?;
            Ok(frame_guard)
        } else {
            Err(Error::NoSupportedBufferFormat)
        }
    }

    fn capture_toplevel_frame_shm_from_file(
        &self,
        cursor_overlay: bool,
        toplevel: &ExtForeignToplevelHandleV1,
        file: &File,
    ) -> Result<(FrameFormat, FrameGuard)> {
        let (state, frame, frame_format) =
            self.capture_toplevel_frame_get_state_shm(toplevel, cursor_overlay)?;

        file.set_len(frame_format.byte_size())?;

        let WayshotFrame::ExtImageCopy(frame) = &frame else {
            unreachable!()
        };
        let frame_guard = self.ext_image_copy_frame_inner(state, frame, frame_format, file)?;

        Ok((frame_format, frame_guard))
    }

    // Helper method to get frame format for toplevel using ext-image session events
    pub fn capture_toplevel_frame_get_state_shm(
        &self,
        toplevel: &ExtForeignToplevelHandleV1,
        cursor_overlay: bool,
    ) -> Result<(CaptureFrameState, WayshotFrame, FrameFormat)> {
        // Drain events at least once to populate formats from the session
        let (state, frame) = self.capture_toplevel_frame_get_state(toplevel, cursor_overlay)?;
        let frame_format = state
            .formats
            .iter()
            .find(|frame| {
                matches!(
                    frame.format,
                    wl_shm::Format::Xbgr2101010
                        | wl_shm::Format::Abgr2101010
                        | wl_shm::Format::Argb8888
                        | wl_shm::Format::Xrgb8888
                        | wl_shm::Format::Xbgr8888
                        | wl_shm::Format::Bgr888
                )
            })
            .copied()
            .ok_or_else(|| {
                tracing::error!("No suitable frame format found");
                Error::NoSupportedBufferFormat
            })?;

        Ok((state, frame, frame_format))
    }
}
