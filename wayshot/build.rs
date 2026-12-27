use eyre::Result;
use flate2::{Compression, write::GzEncoder};
use std::{
    fs::{File, read_dir},
    io::{ErrorKind, Write},
    process::{Command, Stdio},
};

fn main() -> Result<()> {
    if std::env::var_os("CARGO_PUBLISH").is_some() {
        return Ok(());
    }

    for entry in read_dir("docs")? {
        let entry = entry?;
        let source = entry.path();
        if !entry.file_type()?.is_file() || source.extension().is_none_or(|ext| ext != "scd") {
            continue;
        }

        // Wait for this page before compressing it. Shared intermediate files
        // can be stale, truncated, or still in use by another build.
        let page = match Command::new("scdoc")
            .stdin(File::open(&source)?)
            .stderr(Stdio::inherit())
            .output()
        {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        eyre::ensure!(
            page.status.success() && !page.stdout.is_empty(),
            "scdoc failed for {} ({})",
            source.display(),
            page.status
        );

        let output = File::create(source.with_extension("gz"))?;
        let mut encoder = GzEncoder::new(output, Compression::default());
        encoder.write_all(&page.stdout)?;
        encoder.finish()?;
    }
    Ok(())
}
