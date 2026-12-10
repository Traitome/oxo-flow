//! A `--target` naming an output artifact must resolve to exactly one
//! producer. Two rules declaring the same output make the request
//! ambiguous; silently running the first producer executes the wrong
//! subset (issue #1562 review).

mod common;
use common::workspace_bin;

use std::fs;
use std::process::Command;

#[test]
fn ambiguous_output_target_fails_before_running_a_rule() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("shared.oxoflow"),
        "[workflow]\nname = \"shared\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"p1\"\noutput = [\"out/shared.txt\"]\nshell = \"mkdir -p out && printf p1 > out/shared.txt\"\n\n[[rules]]\nname = \"p2\"\noutput = [\"out/shared.txt\"]\nshell = \"mkdir -p out && printf p2 > out/shared.txt\"\n",
    )
    .unwrap();

    let output = Command::new(workspace_bin("oxo-flow"))
        .args(["run", "shared.oxoflow", "--target", "out/shared.txt"])
        .current_dir(dir.path())
        .output()
        .expect("spawn oxo-flow");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the ambiguous target must fail");
    assert!(
        stderr.contains("ambiguous") && stderr.contains("p1, p2"),
        "the error must name both producers: {stderr}"
    );
    assert!(
        !dir.path().join("out/shared.txt").exists(),
        "no rule may run when the target is ambiguous"
    );
}
