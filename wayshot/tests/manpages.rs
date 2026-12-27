use std::fs::File;
use std::io::{ErrorKind, Read};
use std::process::Command;

use flate2::read::GzDecoder;

#[test]
fn installed_manuals_contain_the_complete_scdoc_output() {
    for section in [1, 5, 7] {
        let name = format!("docs/wayshot.{section}");
        let source = File::open(format!("{name}.scd")).unwrap();
        let expected = match Command::new("scdoc").stdin(source).output() {
            Err(e) if e.kind() == ErrorKind::NotFound => return,
            result => result.unwrap(),
        };
        assert!(expected.status.success());
        assert!(!expected.stdout.is_empty());
        let archive = File::open(format!("{name}.gz")).unwrap();
        let mut actual = Vec::new();
        GzDecoder::new(archive).read_to_end(&mut actual).unwrap();
        assert_eq!(actual, expected.stdout, "{name}");
    }
}
