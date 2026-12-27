//! Integration tests that exercise the compiled `wayshot` binary directly.
//!
//! These cover `main()`'s early-exit paths that never touch Wayland
//! (`--completions`, `--help`, `--version`), the clap usage-error exit path,
//! and the "no compositor available" error path — verifying the binary fails
//! cleanly instead of panicking when `WayshotConnection::new()` can't
//! connect. None of this requires a running compositor, so it's safe in
//! headless CI. `WAYLAND_DISPLAY`/`WAYLAND_SOCKET` are stripped explicitly so
//! the tests behave the same on a machine that does have a compositor
//! running.

use std::process::Command;

fn wayshot_cmd() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wayshot"));
    cmd.env_remove("WAYLAND_DISPLAY");
    cmd.env_remove("WAYLAND_SOCKET");
    cmd
}

#[test]
fn help_flag_exits_successfully_without_a_compositor() {
    let output = wayshot_cmd()
        .arg("--help")
        .output()
        .expect("failed to run wayshot binary");
    assert!(output.status.success());
    assert!(!output.stdout.is_empty());
}

#[test]
fn version_flag_prints_version_and_exits_successfully() {
    let output = wayshot_cmd()
        .arg("--version")
        .output()
        .expect("failed to run wayshot binary");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("wayshot"));
}

#[cfg(feature = "completions")]
#[test]
fn completions_flag_prints_a_script_without_touching_wayland() {
    let output = wayshot_cmd()
        .args(["--completions", "bash"])
        .output()
        .expect("failed to run wayshot binary");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("wayshot"));
}

#[test]
fn conflicting_flags_exit_with_a_usage_error_before_touching_wayland() {
    let output = wayshot_cmd()
        .args(["--choose-output", "--toplevel", "x"])
        .output()
        .expect("failed to run wayshot binary");
    assert!(!output.status.success());
    assert!(!output.stderr.is_empty());
}

#[test]
fn without_a_compositor_it_fails_cleanly_instead_of_panicking() {
    let output = wayshot_cmd()
        .arg("--list-outputs")
        .output()
        .expect("failed to run wayshot binary");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.is_empty());
    assert!(!stderr.contains("panicked at"));
}

// ─── Tests below need a real compositor (CI starts a headless wlroots one; see
// .github/workflows/test-coverage.yml). They read WAYLAND_DISPLAY as-is
// instead of stripping it, and skip themselves at runtime when it's unset so
// this file stays green on a plain developer machine or any other CI job. ───

fn compositor_available() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("skipping: no WAYLAND_DISPLAY set (requires a live compositor)");
        return false;
    }
    true
}

#[test]
fn list_outputs_prints_the_virtual_output_name() {
    if !compositor_available() {
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_wayshot"))
        .arg("--list-outputs")
        .output()
        .expect("failed to run wayshot binary");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.is_empty());
}

#[test]
fn list_outputs_json_produces_valid_json() {
    if !compositor_available() {
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_wayshot"))
        .arg("--list-outputs-json")
        .output()
        .expect("failed to run wayshot binary");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be valid JSON");
    assert!(parsed.is_array());
    assert!(!parsed.as_array().unwrap().is_empty());
}

#[cfg(feature = "notifications")]
#[test]
fn capturing_to_stdout_produces_a_valid_png() {
    if !compositor_available() {
        return;
    }
    // --encoding is explicit so this doesn't depend on whatever encoding a
    // user's own config.toml might default to. --silent skips the
    // notification path (D-Bus session bus availability in CI is a separate
    // concern from the capture/encode/stdout pipeline this test targets).
    let output = Command::new(env!("CARGO_BIN_EXE_wayshot"))
        .args(["--encoding", "png", "--silent", "-"])
        .output()
        .expect("failed to run wayshot binary");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // PNG magic bytes.
    assert!(
        output
            .stdout
            .starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'])
    );
}

#[cfg(feature = "notifications")]
#[test]
fn capturing_to_a_file_writes_a_valid_png_and_the_notification_fork_does_not_hang() {
    if !compositor_available() {
        return;
    }
    // Deliberately NOT --silent: this is the tool's primary real-world path
    // (save to a file, notify on success), which forks a background process
    // to serve the "open folder" notification action. The parent is
    // documented to return immediately regardless of whether the fork or the
    // D-Bus notification itself succeeds, so this also confirms that fork
    // doesn't block wayshot's own exit even without a notification daemon
    // present in CI.
    //
    // --config points at a path that doesn't exist so this doesn't depend on
    // (and isn't silently skipped by) a real user config.toml that disables
    // notifications - discovered by testing on a machine with exactly such a
    // config, which made this test pass without ever actually exercising the
    // notification/fork path it's meant to cover.
    let path = std::env::temp_dir().join(format!(
        "wayshot-integration-test-{}-notify-fork.png",
        std::process::id()
    ));
    let bogus_config = std::env::temp_dir().join(format!(
        "wayshot-integration-test-{}-nonexistent-config.toml",
        std::process::id()
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_wayshot"))
        .args(["--encoding", "png", "--config"])
        .arg(&bogus_config)
        .arg(&path)
        .output()
        .expect("failed to run wayshot binary");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = std::fs::read(&path).expect("output file should have been written");
    let _ = std::fs::remove_file(&path);
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']));
}

/// Regression test for a real bug: the clipboard-serving child forked by
/// `--clipboard` used to inherit stdin/stdout/stderr from the parent and
/// never close them. Since that child persists in the background
/// indefinitely (by design, to keep serving the clipboard until it's
/// overwritten), anything reading wayshot's own output through a pipe -
/// `Command::output()`, or a plain shell `wayshot --clipboard - | cat` -
/// would hang forever waiting for an EOF the lingering process would never
/// produce, even though all the actual data had already been written. Fixed
/// in clipboard.rs by redirecting the forked child's stdio to /dev/null
/// before it starts serving.
///
/// This runs the piped call on a background thread and bounds the wait with
/// a channel timeout instead of trusting `Command::output()` not to hang the
/// whole test suite if the regression reappears.
#[cfg(feature = "clipboard")]
#[test]
fn clipboard_flag_does_not_hang_when_stdout_is_piped() {
    if !compositor_available() {
        return;
    }

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = Command::new(env!("CARGO_BIN_EXE_wayshot"))
            .args(["--clipboard", "--silent", "--encoding", "png", "-"])
            .output();
        // The test may have already timed out and moved on; ignore a
        // disconnected receiver.
        let _ = tx.send(result);
    });

    match rx.recv_timeout(std::time::Duration::from_secs(15)) {
        Ok(result) => {
            let output = result.expect("failed to run wayshot binary");
            assert!(
                output.status.success(),
                "stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output
                    .stdout
                    .starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'])
            );
        }
        Err(_) => panic!(
            "wayshot --clipboard with piped stdout did not complete within 15s - \
             the stdio-inheritance pipe-hang regression is back"
        ),
    }
}

#[cfg(all(unix, feature = "notifications"))]
#[test]
fn small_png_propagates_a_broken_stdout_on_flush() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    if !compositor_available() {
        return;
    }
    // A tiny PNG fits in BufWriter. Dropping it would silently lose EPIPE.
    let config = std::env::temp_dir().join(format!("wayshot-{}-missing.toml", std::process::id()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wayshot"));
    cmd.arg("--config")
        .arg(config)
        .args(["--encoding", "png", "--silent", "-G", "0,0 1x1", "-"]);
    let control = cmd.output().unwrap();
    assert!(control.status.success());
    assert!(control.stdout.len() < 8192);
    let (reader, writer) = UnixStream::pair().unwrap();
    drop(reader);
    let failed = cmd.stdout(OwnedFd::from(writer)).output().unwrap();
    assert!(!failed.status.success());
}
