use std::{env, path::PathBuf};

use crate::cli::Cli;
use crate::config::{self, Config, Geometry};
use crate::screenshot::CaptureMode;
use crate::utils::{self, EncodingFormat};

// ─── Command ──────────────────────────────────────────────────────────────────

/// The top-level operation to perform, fully resolved from CLI + config.
pub(crate) enum Command {
    /// Print the names of all connected outputs and exit.
    ListOutputs,
    /// Print detailed info about all connected outputs and exit.
    ListOutputsInfo,
    /// Print detailed info about all connected outputs in JSON format and exit.
    ListOutputsJson,
    /// Print the id+title+identifier strings of all active toplevels and exit.
    ListToplevels,
    /// Print the id+title+identifier strings of all active toplevels in JSON format and exit.
    ListToplevelsJson,
    /// Pick a pixel color interactively and exit.
    #[cfg(feature = "color_picker")]
    ColorPicker(crate::cli::ColorFormat),
    /// Capture a screenshot using the given mode.
    Screenshot(CaptureMode),
}

// ─── Resolved settings ────────────────────────────────────────────────────────

/// Runtime settings derived by merging CLI flags with the config file.
///
/// Priority for every field: explicit CLI flag > config file value > built-in default.
/// After `resolve()` returns, nothing in the call chain needs `cli` or `config`.
pub(crate) struct AppSettings {
    /// Top-level operation to execute.
    pub(crate) command: Command,
    /// Whether to render the cursor in the captured image.
    pub(crate) cursor: bool,
    /// When true, freeze the screen before region/point selection; when false, select on live display.
    pub(crate) freeze: bool,
    /// Milliseconds to wait before capturing; `None` means no delay.
    pub(crate) delay: Option<u32>,
    /// Final encoding format, after resolving extension / flag / config precedence.
    pub(crate) encoding: EncodingFormat,
    /// Destination file path, or `None` to skip file output.
    pub(crate) file: Option<PathBuf>,
    /// Write image bytes to stdout.
    pub(crate) stdout_print: bool,
    /// JPEG-XL encoder settings (always present; used only when encoding is Jxl).
    pub(crate) jxl: config::Jxl,
    /// PNG encoder settings.
    pub(crate) png: config::Png,
    #[cfg(feature = "clipboard")]
    pub(crate) clipboard: bool,
    #[cfg(feature = "notifications")]
    pub(crate) notifications: bool,
    #[cfg(feature = "notifications")]
    pub(crate) notification: config::NotificationConfig,
}

impl AppSettings {
    pub(crate) fn resolve(cli: &Cli, config: &Config) -> Self {
        let base = config.base.clone().unwrap_or_default();
        let file_config = config.file.clone().unwrap_or_default();
        let geometry_config = config.geometry.clone().unwrap_or_default();
        let encoding_config = config.encoding.clone().unwrap_or_default();

        // ── Cursor ────────────────────────────────────────────────────────────
        // Either the --cursor flag or config `cursor = true` enables cursor capture.
        let cursor = cli.cursor || base.cursor.unwrap_or_default();

        // ── Freeze ─────────────────────────────────────────────────────────────
        // Freeze screen before selection; false when CLI --no-freeze or config freeze = false.
        let freeze = !cli.no_freeze && base.freeze.unwrap_or(true);

        // ── Delay ─────────────────────────────────────────────────────────────
        // Wait N ms before capture; CLI overrides config; None = no delay.
        let delay = cli.delay.or(base.delay);

        // ── Encoding ──────────────────────────────────────────────────────────
        // Resolution order:
        //   1. --encoding flag
        //   2. format inferred from the FILE extension
        //   3. config `[file] encoding`
        //   4. built-in default (PNG)
        let input_encoding: Option<EncodingFormat> =
            cli.file.as_ref().and_then(|p| p.try_into().ok());
        let encoding = cli
            .encoding
            .or(input_encoding)
            .unwrap_or_else(|| file_config.encoding.unwrap_or_default());

        if let Some(ie) = input_encoding
            && ie != encoding
        {
            tracing::warn!(
                "Requested encoding '{encoding}' does not match \
                 the file extension '{ie}'. Using the requested encoding."
            );
        }

        // ── File name format ──────────────────────────────────────────────────
        // CLI --file-name-format overrides config; falls back to a timestamp pattern.
        let file_name_format = cli.file_name_format.clone().unwrap_or_else(|| {
            file_config
                .name_format
                .clone()
                .unwrap_or_else(|| "wayshot-%Y_%m_%d-%H_%M_%S".to_string())
        });

        // ── Stdout / file path ────────────────────────────────────────────────
        // stdout_print starts from config `stdout = true`.
        // resolve_output_file may also flip it to true when FILE is `-`.
        let mut stdout_print = base.stdout.unwrap_or_default();
        let file = Self::resolve_output_file(
            cli.file.clone(),
            &base,
            &file_config,
            &file_name_format,
            encoding,
            &mut stdout_print,
        );

        // ── Command ───────────────────────────────────────────────────────────
        // Query commands are checked first; screenshot mode is the default.
        let command = 'cmd: {
            if cli.list_outputs {
                break 'cmd Command::ListOutputs;
            }
            if cli.list_outputs_json {
                break 'cmd Command::ListOutputsJson;
            }
            if cli.list_outputs_info {
                break 'cmd Command::ListOutputsInfo;
            }
            if cli.list_toplevels {
                break 'cmd Command::ListToplevels;
            }
            if cli.list_toplevels_json {
                break 'cmd Command::ListToplevelsJson;
            }
            #[cfg(feature = "color_picker")]
            if let Some(fmt) = cli.color.clone() {
                break 'cmd Command::ColorPicker(fmt);
            }
            let output = cli.output.clone().or_else(|| base.output.clone());
            Command::Screenshot(Self::resolve_capture_mode(cli, output, geometry_config))
        };

        AppSettings {
            command,
            cursor,
            freeze,
            delay,
            encoding,
            file,
            stdout_print,
            jxl: encoding_config.jxl.unwrap_or_default(),
            png: encoding_config.png.unwrap_or_default(),
            #[cfg(feature = "clipboard")]
            clipboard: cli.clipboard || base.clipboard.unwrap_or_default(),
            #[cfg(feature = "notifications")]
            notifications: !cli.silent && base.notifications.unwrap_or(true),
            #[cfg(feature = "notifications")]
            notification: config.notification.clone().unwrap_or_default(),
        }
    }

    fn resolve_capture_mode(
        cli: &Cli,
        output: Option<String>,
        geometry_config: Geometry,
    ) -> CaptureMode {
        if let Some(region) = &cli.geometry_string {
            match utils::parse_slurp_geometry(region) {
                Ok(region) if cli.native_scale => return CaptureMode::NativeRegion(region),
                Ok(region) => return CaptureMode::GeometryRegion(region),
                Err(e) => {
                    tracing::error!("invalid --geometry-string: {e}");
                    std::process::exit(1);
                }
            }
        }
        if cli.geometry {
            #[cfg(feature = "selector")]
            return CaptureMode::Geometry {
                foreground_color: cli
                    .geometry_foreground_color
                    .clone()
                    .or(geometry_config.foreground_color),
                background_color: cli
                    .geometry_background_color
                    .clone()
                    .or(geometry_config.background_color),
            };
            #[cfg(not(feature = "selector"))]
            {
                tracing::error!(
                    "interactive geometry selection requires the selector feature; \
                     provide a geometry string instead, e.g. wayshot --geometry-string \"$(slurp)\""
                );
                std::process::exit(1);
            }
        }
        #[cfg(not(feature = "selector"))]
        let _ = geometry_config; // only used by interactive selection
        if let Some(ref name) = cli.toplevel {
            CaptureMode::Toplevel(name.clone())
        } else if cli.choose_toplevel {
            CaptureMode::ChooseToplevel
        } else if let Some(name) = output {
            CaptureMode::Output(name)
        } else if cli.choose_output {
            CaptureMode::ChooseOutput
        } else {
            CaptureMode::All
        }
    }

    fn resolve_output_file(
        cli_file: Option<PathBuf>,
        base: &config::Base,
        file_config: &config::File,
        file_name_format: &str,
        encoding: EncodingFormat,
        stdout_print: &mut bool,
    ) -> Option<PathBuf> {
        if let Some(path) = cli_file {
            if path.to_string_lossy() == "-" {
                *stdout_print = true;
                return None;
            }
            return Some(utils::get_full_file_name(&path, file_name_format, encoding));
        }
        if base.file.unwrap_or_default() {
            let dir = file_config
                .path
                .clone()
                .unwrap_or_else(|| env::current_dir().unwrap_or_default());
            return Some(utils::get_full_file_name(&dir, file_name_format, encoding));
        }
        None
    }
}
