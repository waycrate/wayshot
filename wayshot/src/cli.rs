use std::path::PathBuf;

#[cfg(any(feature = "completions", feature = "color_picker"))]
use clap::ValueEnum;
use clap::{
    Parser,
    builder::{
        Styles,
        styling::{AnsiColor, Effects},
    },
};
#[cfg(feature = "logger")]
use tracing::Level;

use crate::utils::EncodingFormat;

/// Shell variants for completion generation.
#[cfg(feature = "completions")]
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Shell {
    Bash,
    Elvish,
    Fish,
    Pwsh,
    Zsh,
    Nushell,
}

/// Output format for the color picker (`--color`).
#[cfg(feature = "color_picker")]
#[derive(ValueEnum, Clone, Debug, Default, PartialEq)]
pub enum ColorFormat {
    /// Print all channels in human-readable form (RGBA, float, hex).
    #[default]
    Plain,
    Hex,
    HexAlpha,
    Rgb,
    Rgba,
    Hsl,
}

fn get_styles() -> Styles {
    Styles::styled()
        .header(AnsiColor::Yellow.on_default() | Effects::BOLD)
        .usage(AnsiColor::Green.on_default() | Effects::BOLD)
        .literal(AnsiColor::Blue.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::Green.on_default())
}

#[derive(Parser)]
#[command(version, about, styles=get_styles())]
pub struct Cli {
    // ─── Shell completions ────────────────────────────────────────────────────
    /// Generate shell completions and print to stdout.
    /// Example: wayshot --completions fish | source
    #[cfg(feature = "completions")]
    #[arg(long, value_name = "SHELL", exclusive = true, verbatim_doc_comment)]
    pub completions: Option<Shell>,

    // ─── Positional argument ──────────────────────────────────────────────────
    /// Custom screenshot file path. Accepts:
    ///   1. A directory — default naming scheme is applied.
    ///   2. A file path — encoding is inferred from the extension.
    ///   3. `-` — write raw image bytes to stdout (no file is saved).
    #[arg(value_name = "FILE", verbatim_doc_comment)]
    pub file: Option<PathBuf>,

    // ─── Query commands (print info then exit; no screenshot is taken) ────────
    /// List all connected outputs by name.
    #[arg(short, long, alias = "list-outputs")]
    pub list_outputs: bool,

    /// List all connected outputs with name, description, size and position in JSON format.
    #[arg(long)]
    pub list_outputs_json: bool,

    /// List all connected outputs with name, description, size, and position.
    #[arg(long)]
    pub list_outputs_info: bool,

    /// List all active toplevel windows. You will see the information about id+title+identifier
    #[arg(long, alias = "list-windows")]
    pub list_toplevels: bool,

    /// List all active toplevel windows in JSON format
    #[arg(long, alias = "list-windows-json")]
    pub list_toplevels_json: bool,

    /// Click a point on screen and print its color values.
    /// Optionally accepts a format: plain (default), hex, hex-alpha, rgb, rgba, hsl.
    #[cfg(feature = "color_picker")]
    #[arg(
        long,
        value_name = "FORMAT",
        conflicts_with_all = ["geometry", "geometry_string", "output", "choose_output"],
        default_missing_value = "plain",
        num_args = 0..=1,
    )]
    pub color: Option<ColorFormat>,

    // ─── Capture target (what to capture) ────────────────────────────────────
    /// Interactively select a screen region to capture (requires the `selector` feature).
    /// To capture a known geometry (e.g. from slurp), use --geometry-string (-G) instead.
    #[arg(short, long, verbatim_doc_comment)]
    pub geometry: bool,

    /// Capture a fixed screen region given as a geometry string in slurp/grim
    /// format "x,y widthxheight". Coordinates may be negative.
    ///   Example: wayshot -G "$(slurp)" or wayshot -G "783,746 177x251"
    // `allow_hyphen_values` lets negative coordinates ("-1920,0 1920x1080") through.
    // The value is required, so this never swallows a following flag by accident.
    #[arg(
        short = 'G',
        long,
        value_name = "GEOMETRY",
        allow_hyphen_values = true,
        conflicts_with = "geometry",
        verbatim_doc_comment
    )]
    pub geometry_string: Option<String>,

    /// Use the highest scale of the displays intersecting the fixed region.
    #[arg(long, requires = "geometry_string")]
    pub native_scale: bool,

    /// Background color (rgba hex) while selecting a region (geometry).
    /// Example: #00000050
    #[arg(long, value_name = "HEX_COLOR")]
    pub geometry_background_color: Option<String>,

    /// Foreground color (rgba hex) while selecting a region (geometry).
    /// Example: #ffffffff
    #[arg(long, value_name = "HEX_COLOR")]
    pub geometry_foreground_color: Option<String>,

    /// Capture a specific output/display by name.
    #[arg(short, long, conflicts_with_all = ["geometry", "geometry_string"])]
    pub output: Option<String>,

    /// Interactively choose an output/display to capture.
    #[arg(long, alias = "choose-output", conflicts_with_all = ["geometry", "geometry_string", "output"])]
    pub choose_output: bool,

    /// Capture a specific toplevel window by its identifier string.
    #[arg(long, alias = "window", conflicts_with_all = ["geometry", "geometry_string", "output", "choose_output", "choose_toplevel"])]
    pub toplevel: Option<String>,

    /// Interactively choose a toplevel window to capture.
    #[arg(long, alias = "choose-window", conflicts_with_all = ["geometry", "geometry_string", "output", "choose_output", "toplevel"])]
    pub choose_toplevel: bool,

    // ─── Capture options (how to capture) ────────────────────────────────────
    /// Include the cursor in the screenshot.
    #[arg(short, long)]
    pub cursor: bool,

    /// Do not freeze the screen when selecting a region (geometry) or a point (color picker).
    /// Selection happens on the live display; the capture is taken after selection.
    #[arg(long)]
    pub no_freeze: bool,

    /// Wait this many milliseconds before taking the screenshot. No delay when unset.
    #[arg(long, value_name = "MS")]
    pub delay: Option<u32>,

    // ─── Output options (where/how to save the image) ─────────────────────────
    /// Image encoding format. Defaults to the FILE extension, then to `png`.
    #[arg(
        long,
        verbatim_doc_comment,
        visible_aliases = ["extension", "format", "file-format"],
        value_name = "FILE_EXTENSION"
    )]
    pub encoding: Option<EncodingFormat>,

    /// `strftime`-style format for the output file name.
    /// Defaults to `wayshot-%Y_%m_%d-%H_%M_%S`.
    #[arg(long, verbatim_doc_comment)]
    pub file_name_format: Option<String>,

    /// Copy the screenshot to the Wayland clipboard.
    /// Wayshot stays in the background offering the image until it is overwritten.
    #[cfg(feature = "clipboard")]
    #[arg(long, verbatim_doc_comment)]
    pub clipboard: bool,

    // ─── Notification options ─────────────────────────────────────────────────
    /// Silents notification after screenshot
    #[cfg(feature = "notifications")]
    #[arg(long, alias = "no-notifications")]
    pub silent: bool,

    // ─── Global options ───────────────────────────────────────────────────────
    /// Path to the config file. Defaults to:
    ///   1. `$XDG_CONFIG_HOME/wayshot/config.toml`
    ///   2. `$HOME/wayshot/config.toml`
    ///   3. Built-in defaults when no file is found.
    #[arg(long, verbatim_doc_comment)]
    pub config: Option<PathBuf>,

    /// Log level written to stderr.
    #[cfg(feature = "logger")]
    #[arg(long)]
    pub log_level: Option<Level>,
}
