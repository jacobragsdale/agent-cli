//! scripts/install.sh parses, and its steps keep a person's files: the
//! shell tests in scripts/install-test.sh, each in a throwaway HOME.

#![cfg(unix)]

use std::path::Path;
use std::process::Command;

fn repo() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn bash(args: &[&str]) -> Option<std::process::Output> {
    match Command::new("bash").args(args).current_dir(repo()).output() {
        Ok(output) => Some(output),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("bash: {error}"),
    }
}

#[test]
fn install_sh_parses_and_its_steps_keep_a_persons_files() {
    let Some(syntax) = bash(&["-n", "scripts/install.sh"]) else {
        eprintln!("skipped: no bash");
        return;
    };
    assert!(
        syntax.status.success(),
        "{}",
        String::from_utf8_lossy(&syntax.stderr)
    );
    let tests = bash(&["scripts/install-test.sh"]).expect("bash");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&tests.stdout),
        String::from_utf8_lossy(&tests.stderr)
    );
    assert!(tests.status.success(), "{said}");
    assert!(said.contains("install-test: ok"), "{said}");
}
