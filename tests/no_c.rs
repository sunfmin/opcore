//! No C (ADR 0001, CLAUDE.md): no crate that builds C is in the dependency
//! tree, for any target. `cargo tree -i <crate>` fails when the crate is absent.
use std::process::Command;

#[test]
fn no_crate_builds_c_for_any_target() {
    for c in ["cc", "cmake"] {
        let found = Command::new(env!("CARGO"))
            .args([
                "tree",
                "--quiet",
                "-e",
                "build,normal",
                "--target",
                "all",
                "-i",
                c,
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo tree runs");
        assert!(
            !found.status.success(),
            "{c} is in the dependency tree:\n{}",
            String::from_utf8_lossy(&found.stdout)
        );
    }
}
