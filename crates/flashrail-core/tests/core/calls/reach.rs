//! `reach`: what Flashrail opens goes to the core's platform, checked first.

use flashrail_core::platform::PlatformCall;

use crate::support::core_in;

/// An address and a file that exists are handed over as checked; a scheme that runs never is.
#[test]
fn open() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("the file is written");
    let file = file.to_string_lossy().into_owned();

    assert_eq!(flashrail_core::reach::open(built.core, "  https://example.com/a  ", None), Ok(()));
    assert_eq!(flashrail_core::reach::open(built.core, &file, None), Ok(()));
    assert_eq!(
        flashrail_core::reach::open(built.core, "https://example.com/b", Some("viewer.exe")),
        Ok(())
    );
    assert_eq!(
        flashrail_core::reach::open(built.core, "javascript:alert(1)", None),
        Err("Flashrail will not open a javascript: address. Web, mail and settings addresses open on their own; a quicklink can allow one more scheme of its own in Settings.".to_string())
    );

    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::Open {
                target: "https://example.com/a".into(),
                with: None
            },
            PlatformCall::Open {
                target: file.clone(),
                with: None
            },
            PlatformCall::Open {
                target: "https://example.com/b".into(),
                with: Some("viewer.exe".into())
            },
        ]
    );
}

/// A path that is not there says so, and nothing is handed over.
#[test]
fn open_missing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let missing = temp.path().join("gone.txt").to_string_lossy().into_owned();

    let said = flashrail_core::reach::open(built.core, &missing, None).expect_err("refused");
    assert!(
        said.starts_with(&format!("could not open {missing}: ")),
        "{said}"
    );
    assert_eq!(built.platform.calls(), vec![]);
}
