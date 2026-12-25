#[path = "../src/mp4.rs"]
mod mp4;

use std::{fs, path::Path};

#[test]
#[ignore = "Requires the local S25 sample and a Python reference file"]
fn matches_reference_and_preserves_existing_output() -> anyhow::Result<()> {
    let root = std::env::var("SAMSUNG_TEST_FILES")?;
    let root = Path::new(&root);
    let input = root.join("input/20261202_215804.mp4");
    let compressed = root.join("out/20261202_215804.mp4");
    let reference = std::env::var("SAMSUNG_TEST_REFERENCE")?;
    let temp = tempfile::tempdir_in(".")?;
    let output = temp.path().join("測試成品.mp4");
    mp4::process(&input, &compressed, &output)?;
    let expected = fs::read(reference)?;
    assert!(
        fs::read(&output)? == expected,
        "Output differs from the Python reference"
    );
    assert!(mp4::process(&input, &compressed, &output).is_err());
    assert!(fs::read(&output)? == expected);
    Ok(())
}
