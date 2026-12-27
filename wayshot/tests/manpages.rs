use std::fs::File;
use std::io::{ErrorKind, Read};
use std::process::Command;

use flate2::read::GzDecoder;

// scdoc stamps the .TH line with the generation date. A cached build and
// the test can run on different days or with different SOURCE_DATE_EPOCH.
fn page_body(bytes: &[u8]) -> &[u8] {
    let title = bytes.windows(4).position(|s| s == b".TH ").unwrap();
    let end = bytes[title..].iter().position(|&c| c == b'\n').unwrap();
    &bytes[title + end + 1..]
}

#[test]
fn installed_manuals_contain_the_complete_scdoc_output() {
    if std::env::var_os("CARGO_PUBLISH").is_some() {
        return;
    }
    for section in [1, 5, 7] {
        let name = format!("docs/wayshot.{section}");
        let source = File::open(format!("{name}.scd")).unwrap();
        let expected = match Command::new("scdoc").stdin(source).output() {
            Err(e) if e.kind() == ErrorKind::NotFound => return,
            result => result.unwrap(),
        };
        assert!(expected.status.success());
        let archive = File::open(format!("{name}.gz")).unwrap();
        let mut actual = Vec::new();
        GzDecoder::new(archive).read_to_end(&mut actual).unwrap();
        assert!(!page_body(&expected.stdout).is_empty());
        assert_eq!(page_body(&actual), page_body(&expected.stdout), "{name}");
    }
}
