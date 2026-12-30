//! End-to-end early cutoff (`[engine] content_aware_cutoff`): when an
//! upstream rule ran again but wrote byte-identical outputs, its dependents
//! are skipped as up to date. Anything that cannot be proven unchanged runs.
//!
//! The upstream rule `up` copies the first line of `raw.txt`, so editing the
//! second line makes it run again without changing its output.
use std::path::Path;
use std::process::Command;

const ENGINE: &str = "[engine]\ncontent_aware_cutoff = true\n";

const UP: &str = r#"
[[rules]]
name = "up"
input = ["raw.txt"]
output = ["mid.txt"]
shell = "echo up >> runs.log && head -n 1 raw.txt > mid.txt"
"#;

const DOWN: &str = r#"
[[rules]]
name = "down"
input = ["mid.txt"]
output = ["final.txt"]
shell = "echo down >> runs.log && cat mid.txt > final.txt"
"#;

const CONSUMER: &str = r#"
[[rules]]
name = "consumer"
input = ["mid.txt"]
output = ["cons.txt"]
shell = "echo consumer >> runs.log && cat mid.txt > cons.txt"
"#;

struct Project {
    dir: tempfile::TempDir,
}

struct Outcome {
    ok: bool,
    stdout: String,
    stderr: String,
    /// Rules whose command ran during this invocation, sorted.
    ran: Vec<String>,
}

impl Outcome {
    #[track_caller]
    fn assert_ran(&self, expected: &[&str]) {
        assert!(self.ok, "run failed:\n{}\n{}", self.stdout, self.stderr);
        assert_eq!(self.ran, expected, "{}\n{}", self.stdout, self.stderr);
    }
}

impl Project {
    /// A completed first run of `[engine]` + `rules`.
    fn completed(engine: &str, rules: &str) -> Self {
        Self::completed_with(engine, rules, &[])
    }

    fn completed_with(engine: &str, rules: &str, env: &[(&str, &str)]) -> Self {
        let project = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        project.write("raw.txt", "first\nold tail\n");
        project.workflow(engine, rules);
        let first = project.run_env(&[], env);
        assert!(first.ok, "first run failed:\n{}", first.stderr);
        assert!(!first.ran.is_empty());
        project
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path().join(name), content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path().join(name)).unwrap_or_default()
    }

    fn workflow(&self, engine: &str, rules: &str) {
        self.write(
            "w.oxoflow",
            &format!("[workflow]\nname = \"cutoff\"\n\n{engine}\n{rules}"),
        );
    }

    /// `up` runs again and writes the same bytes.
    fn change_raw_tail(&self) {
        self.write("raw.txt", "first\nnew and longer tail\n");
    }

    fn cli(&self, args: &[&str], env: &[(&str, &str)]) -> Outcome {
        let before = self.read("runs.log").lines().count();
        let mut command = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
        // Ambient overrides must never decide a test's verdict.
        command
            .env_remove("OXO_FLOW_MANIFEST_HASH_MAX_BYTES")
            .envs(env.iter().copied())
            .args(args)
            .current_dir(self.path());
        let out = command.output().unwrap();
        let mut ran: Vec<String> = self
            .read("runs.log")
            .lines()
            .skip(before)
            .map(str::to_string)
            .collect();
        ran.sort();
        Outcome {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            ran,
        }
    }

    fn run_env(&self, extra: &[&str], env: &[(&str, &str)]) -> Outcome {
        let mut args = vec!["run", "w.oxoflow", "-j", "2"];
        args.extend(extra);
        self.cli(&args, env)
    }

    fn run(&self, extra: &[&str]) -> Outcome {
        self.run_env(extra, &[])
    }

    fn checkpoint(&self) -> serde_json::Value {
        serde_json::from_str(&self.read(".oxo-flow/checkpoint.json")).unwrap()
    }

    fn edit_checkpoint(&self, edit: impl FnOnce(&mut serde_json::Value)) {
        let mut doc = self.checkpoint();
        edit(&mut doc);
        self.write(
            ".oxo-flow/checkpoint.json",
            &serde_json::to_string(&doc).unwrap(),
        );
    }
}

fn two_rules() -> String {
    format!("{UP}{DOWN}")
}

#[test]
fn unchanged_upstream_output_skips_the_downstream_rule() {
    let project = Project::completed(ENGINE, &two_rules());
    project.change_raw_tail();
    let second = project.run(&[]);
    second.assert_ran(&["up"]);
    assert!(
        second
            .stderr
            .contains("down (inputs unchanged, outputs up-to-date)"),
        "{}",
        second.stderr
    );
    assert!(
        second.stderr.contains("1 succeeded") && second.stderr.contains("1 skipped"),
        "{}",
        second.stderr
    );
    // The cutoff leaves a normal completion behind: nothing is pending.
    project.run(&[]).assert_ran(&[]);
    // And a later real change still reaches the rule.
    project.write("raw.txt", "second\n");
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "second\n");
}

#[test]
fn an_upstream_rule_with_a_new_command_and_the_same_output_is_cut_off_too() {
    let project = Project::completed(ENGINE, &two_rules());
    let edited = two_rules().replace("head -n 1", "head -n1");
    project.workflow(ENGINE, &edited);
    project.run(&[]).assert_ran(&["up"]);
}

#[test]
fn key_off_reruns_everything_downstream() {
    for engine in ["", "[engine]\ncontent_aware_cutoff = false\n"] {
        let project = Project::completed(engine, &two_rules());
        project.change_raw_tail();
        project.run(&[]).assert_ran(&["down", "up"]);
    }
}

#[test]
fn changed_upstream_output_runs_the_downstream_rule() {
    let project = Project::completed(ENGINE, &two_rules());
    // Same size, different bytes.
    project.write("raw.txt", "fresh\nold tail\n");
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "fresh\n");
}

const CHAIN: &str = r#"
[[rules]]
name = "middle"
input = ["mid.txt"]
output = ["middle.txt"]
shell = "echo middle >> runs.log && cut -c 1 mid.txt > middle.txt"

[[rules]]
name = "last"
input = ["middle.txt"]
output = ["last.txt"]
shell = "echo last >> runs.log && cat middle.txt > last.txt"
"#;

#[test]
fn a_cut_off_rule_lets_its_own_dependents_be_cut_off() {
    let project = Project::completed(ENGINE, &format!("{UP}{CHAIN}"));
    project.change_raw_tail();
    let second = project.run(&[]);
    second.assert_ran(&["up"]);
    assert!(second.stderr.contains("2 skipped"), "{}", second.stderr);
}

#[test]
fn the_cutoff_can_happen_in_the_middle_of_a_chain() {
    let project = Project::completed(ENGINE, &format!("{UP}{CHAIN}"));
    // `up` changes, `middle` keeps only the first letter and does not.
    project.write("raw.txt", "fourth\n");
    project.run(&[]).assert_ran(&["middle", "up"]);
    project.write("raw.txt", "second\n");
    project.run(&[]).assert_ran(&["last", "middle", "up"]);
    assert_eq!(project.read("last.txt"), "s\n");
}

#[test]
fn a_change_of_the_rules_own_input_still_runs_it() {
    let down = DOWN
        .replace(r#"["mid.txt"]"#, r#"["mid.txt", "own.txt"]"#)
        .replace("cat mid.txt", "cat mid.txt own.txt");
    let project = Project {
        dir: tempfile::tempdir().unwrap(),
    };
    project.write("raw.txt", "first\nold tail\n");
    project.write("own.txt", "a\n");
    project.workflow(ENGINE, &format!("{UP}{down}"));
    project.run(&[]).assert_ran(&["down", "up"]);

    project.change_raw_tail();
    project.run(&[]).assert_ran(&["up"]);

    project.write("raw.txt", "first\nthird tail\n");
    project.write("own.txt", "b\n");
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "first\nb\n");
}

#[test]
fn a_file_added_to_a_glob_input_runs_the_rule() {
    let up = UP
        .replace(r#"["mid.txt"]"#, r#"["parts/a.txt"]"#)
        .replace("> mid.txt", "> parts/a.txt");
    let down = DOWN
        .replace(r#"["mid.txt"]"#, r#"["parts/*.txt"]"#)
        .replace("cat mid.txt", "cat parts/*.txt");
    let project = Project::completed(ENGINE, &format!("{up}{down}"));
    project.change_raw_tail();
    project.run(&[]).assert_ran(&["up"]);

    // `up` rewrites the same bytes AND creates one more matching file, which
    // no plan-time comparison can have seen.
    let grown = up.replace("> parts/a.txt", "> parts/a.txt && echo b > parts/b.txt");
    project.workflow(ENGINE, &format!("{grown}{down}"));
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "first\nb\n");
}

#[test]
fn an_input_without_a_recorded_hash_runs_the_rule() {
    let project = Project::completed(ENGINE, &two_rules());
    project.edit_checkpoint(|doc| {
        let entries = doc["input_manifests"]["down"].as_array_mut().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].as_object_mut().unwrap().remove("hash").is_some());
    });
    project.change_raw_tail();
    project.run(&[]).assert_ran(&["down", "up"]);
}

#[test]
fn an_input_over_the_hash_limit_runs_the_rule() {
    // A sparse file one byte over the 64 MiB input limit.
    let up = UP.replace("> mid.txt", "> mid.txt && truncate -s 67108865 mid.txt");
    let down = DOWN.replace("cat mid.txt", "head -n 1 mid.txt");
    let project = Project::completed(ENGINE, &format!("{up}{down}"));
    project.change_raw_tail();
    project.run(&[]).assert_ran(&["down", "up"]);
}

#[test]
fn an_output_without_a_recorded_hash_runs_the_rule() {
    let cap = [("OXO_FLOW_MANIFEST_HASH_MAX_BYTES", "1")];
    let project = Project::completed_with(ENGINE, &two_rules(), &cap);
    project.change_raw_tail();
    project.run_env(&[], &cap).assert_ran(&["down", "up"]);
}

#[test]
fn a_checkpoint_without_manifests_runs_the_rule() {
    for map in ["output_manifests", "rule_fingerprints"] {
        let project = Project::completed(ENGINE, &two_rules());
        project.edit_checkpoint(|doc| {
            doc[map].as_object_mut().unwrap().remove("down").unwrap();
        });
        project.change_raw_tail();
        let second = project.run(&[]);
        assert!(
            second.ran.contains(&"down".to_string()),
            "{map}: {:?}",
            second.ran
        );
    }
}

#[test]
fn a_changed_command_or_config_value_runs_the_rule() {
    let config = |value: &str| format!("[config]\nsuffix = \"{value}\"\n\n{ENGINE}");
    let down = DOWN.replace("cat mid.txt >", "echo {config.suffix} | cat mid.txt - >");
    let rules = format!("{UP}{down}");
    let project = Project::completed(&config("a"), &rules);

    project.change_raw_tail();
    project.workflow(&config("b"), &rules);
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "first\nb\n");

    project.write("raw.txt", "first\nthird tail\n");
    project.workflow(&config("b"), &rules.replace("mid.txt - >", "- mid.txt >"));
    project.run(&[]).assert_ran(&["down", "up"]);
    assert_eq!(project.read("final.txt"), "b\nfirst\n");
}

#[test]
fn a_missing_or_damaged_output_runs_the_rule() {
    // Same size, other bytes: only the recorded hash can tell.
    for damage in [None, Some("fIrst\n")] {
        let project = Project::completed(ENGINE, &two_rules());
        match damage {
            None => std::fs::remove_file(project.path().join("final.txt")).unwrap(),
            Some(bytes) => project.write("final.txt", bytes),
        }
        project.change_raw_tail();
        project.run(&[]).assert_ran(&["down", "up"]);
        assert_eq!(project.read("final.txt"), "first\n");
    }
}

#[test]
fn rerun_and_from_rule_bypass_the_cutoff() {
    let project = Project::completed(ENGINE, &two_rules());
    project.run(&["--rerun"]).assert_ran(&["down", "up"]);

    project.change_raw_tail();
    project
        .run(&["--from-rule", "down"])
        .assert_ran(&["down", "up"]);
}

#[test]
fn an_upstream_rule_that_feeds_no_input_is_not_cut_off() {
    // `depends_on` alone: `up` may have changed state the engine cannot see.
    let down = DOWN.replace(
        r#"input = ["mid.txt"]"#,
        "input = [\"own.txt\"]\ndepends_on = [\"up\"]",
    );
    let project = Project {
        dir: tempfile::tempdir().unwrap(),
    };
    project.write("raw.txt", "first\nold tail\n");
    project.write("own.txt", "a\n");
    project.workflow(ENGINE, &format!("{UP}{down}"));
    project.run(&[]).assert_ran(&["down", "up"]);
    project.change_raw_tail();
    project.run(&[]).assert_ran(&["down", "up"]);
}

#[test]
fn a_false_when_condition_keeps_its_own_skip() {
    let config = |go: bool| format!("[config]\ngo = {go}\n\n{ENGINE}");
    let rules = format!(
        "{UP}{}",
        DOWN.replace("input =", "when = \"config.go\"\ninput =")
    );
    let project = Project::completed(&config(true), &rules);
    project.change_raw_tail();
    project.workflow(&config(false), &rules);
    let gated = project.run(&[]);
    gated.assert_ran(&["up"]);
    assert!(
        !gated.stderr.contains("inputs unchanged"),
        "{}",
        gated.stderr
    );
    // Switching the condition back on is a cause of the rule's own.
    project.write("raw.txt", "first\nthird tail\n");
    project.workflow(&config(true), &rules);
    project.run(&[]).assert_ran(&["down", "up"]);
}

#[test]
fn a_cutoff_runs_no_hooks_and_keeps_the_recorded_completion() {
    let down = DOWN.replace(
        "output = [\"final.txt\"]",
        "output = [\"final.txt\"]\npre_exec = \"echo pre >> hooks.log\"\non_success = \"echo done >> hooks.log\"",
    );
    let project = Project::completed(ENGINE, &format!("{UP}{down}"));
    let hooks = project.read("hooks.log");
    assert_eq!(hooks.lines().count(), 2, "{hooks}");
    let before = project.checkpoint();

    project.change_raw_tail();
    project.run(&[]).assert_ran(&["up"]);
    assert_eq!(project.read("hooks.log"), hooks);
    let after = project.checkpoint();
    for map in ["benchmarks", "output_manifests", "rule_fingerprints"] {
        assert!(!before[map]["down"].is_null(), "{map}");
        assert_eq!(before[map]["down"], after[map]["down"], "{map}");
    }
    assert_eq!(
        before["checksums"]["final.txt"],
        after["checksums"]["final.txt"]
    );
}

#[test]
fn dry_run_says_what_may_be_skipped_and_promises_nothing() {
    let project = Project::completed(ENGINE, &two_rules());
    project.change_raw_tail();
    let args = ["dry-run", "w.oxoflow"];
    let preview = project.cli(&args, &[]);
    let note = "may be skipped if the output of up stays the same";
    assert!(preview.stderr.contains(note), "{}", preview.stderr);
    assert!(
        preview.stderr.contains("would run: 2"),
        "{}",
        preview.stderr
    );

    let json = project.cli(&["dry-run", "w.oxoflow", "--json"], &[]);
    let text = json.stdout;
    assert!(text.contains("may_skip_if_unchanged"), "{text}");

    let rerun = project.cli(&["dry-run", "w.oxoflow", "--rerun"], &[]);
    assert!(!rerun.stderr.contains("may be skipped"), "{}", rerun.stderr);

    // A changed definition of its own: no cutoff to announce.
    project.workflow(
        ENGINE,
        &two_rules().replace("cat mid.txt >", "cat  mid.txt >"),
    );
    let own = project.cli(&args, &[]);
    assert!(!own.stderr.contains("may be skipped"), "{}", own.stderr);

    project.workflow("", &two_rules());
    let off = project.cli(&args, &[]);
    assert!(!off.stderr.contains("may be skipped"), "{}", off.stderr);
}

#[test]
fn strict_output_verification_is_not_weakened_by_the_cutoff() {
    let project = Project::completed(ENGINE, &two_rules());
    project.write("mid.txt", "corrupt\n");
    let strict = project.run(&["--verify-outputs"]);
    strict.assert_ran(&["down", "up"]);
    assert!(
        strict
            .stderr
            .contains("strict output verification invalidated"),
        "{}",
        strict.stderr
    );
}

#[test]
fn dry_run_does_not_announce_a_cutoff_for_strict_verification_failures() {
    // The producer's recorded output manifest is missing, so strict
    // verification fails it and invalidates `down` as completed downstream
    // even though `down`'s inputs still look unchanged on disk. `run
    // --verify-outputs` re-executes that downstream, so dry-run must not say
    // it may be skipped.
    let project = Project::completed(ENGINE, &two_rules());
    project.edit_checkpoint(|ck| {
        ck["output_manifests"].as_object_mut().unwrap().remove("up");
    });
    let json = project.cli(&["dry-run", "w.oxoflow", "--verify-outputs", "--json"], &[]);
    assert!(json.ok, "{}", json.stderr);
    assert!(
        !json.stdout.contains("may_skip_if_unchanged"),
        "{}",
        json.stdout
    );
    let verbose = project.cli(&["dry-run", "w.oxoflow", "--verify-outputs"], &[]);
    assert!(verbose.ok, "{}", verbose.stderr);
    assert!(
        !verbose.stderr.contains("may be skipped if the output"),
        "{}",
        verbose.stderr
    );
}

#[test]
fn an_interrupted_rule_reexecutes_with_its_completed_downstream() {
    // run.md: an interrupted rule and its completed downstream closure are
    // invalidated and forced to re-execute. The cutoff must not turn the
    // downstream back into a skip when the interrupted rule happens to write
    // the same bytes again.
    let project = Project::completed(ENGINE, &two_rules());
    project.edit_checkpoint(|ck| {
        ck["running"] = serde_json::json!(["up"]);
    });
    project.write("runs.log", "");
    let second = project.run(&[]);
    second.assert_ran(&["down", "up"]);
}

#[test]
fn dry_run_does_not_announce_a_cutoff_for_a_depends_on_only_downstream() {
    // Issue #1892: `down` is linked to `up` only through `depends_on` — it
    // consumes `own.txt`, not `mid.txt`. The runtime cutoff never cuts it
    // off (an ordering-only upstream may have changed state the engine
    // cannot see), so dry-run must not announce one either, while
    // `consumer` (which reads `mid.txt`) is still announced.
    let down = DOWN.replace(
        r#"input = ["mid.txt"]"#,
        "input = [\"own.txt\"]\ndepends_on = [\"up\"]",
    );
    let project = Project {
        dir: tempfile::tempdir().unwrap(),
    };
    project.write("raw.txt", "first\nold tail\n");
    project.write("own.txt", "a\n");
    project.workflow(ENGINE, &format!("{UP}{down}{CONSUMER}"));
    project.run(&[]).assert_ran(&["consumer", "down", "up"]);
    project.change_raw_tail();
    project.run(&[]).assert_ran(&["down", "up"]);

    // Another upstream-only change so the preview sees the same cascade.
    project.write("raw.txt", "first\nthird tail\n");
    let args = ["dry-run", "w.oxoflow"];
    let preview = project.cli(&args, &[]);
    assert!(preview.ok, "{}", preview.stderr);
    let rule_block = |name: &str| -> String {
        let lines: Vec<&str> = preview.stderr.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.contains(&format!(". {name} ")))
            .unwrap_or_else(|| panic!("rule {name} missing from dry-run:\n{}", preview.stderr));
        let end = lines[start + 1..]
            .iter()
            .position(|line| {
                line.trim_start()
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
                    && line.contains(". ")
            })
            .map_or(lines.len(), |offset| start + 1 + offset);
        lines[start..end].join("\n")
    };
    let note = "may be skipped if the output of up stays the same";
    assert!(
        !rule_block("down").contains(note),
        "a depends_on-only downstream must not be announced as cut off:\n{}",
        preview.stderr
    );
    assert!(
        rule_block("consumer").contains(note),
        "the consuming downstream must still be announced:\n{}",
        preview.stderr
    );

    let json = project.cli(&["dry-run", "w.oxoflow", "--json"], &[]);
    assert!(json.ok, "{}", json.stderr);
    let document: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    let plan = document["plan"].as_array().expect("plan array");
    let annotated = |name: &str| {
        plan.iter()
            .find(|entry| entry["name"] == name)
            .and_then(|entry| entry.get("may_skip_if_unchanged"))
            .cloned()
    };
    assert_eq!(
        annotated("down"),
        None,
        "down consumes own.txt, not mid.txt: {}",
        json.stdout
    );
    assert_eq!(
        annotated("consumer"),
        Some(serde_json::json!(["up"])),
        "{}",
        json.stdout
    );
}

#[test]
fn dry_run_does_not_announce_a_cutoff_for_an_interrupted_downstream() {
    let project = Project::completed(ENGINE, &two_rules());
    project.edit_checkpoint(|ck| {
        ck["running"] = serde_json::json!(["up"]);
    });
    let json = project.cli(&["dry-run", "w.oxoflow", "--json"], &[]);
    assert!(json.ok, "{}", json.stderr);
    assert!(
        !json.stdout.contains("may_skip_if_unchanged"),
        "{}",
        json.stdout
    );
    let verbose = project.cli(&["dry-run", "w.oxoflow"], &[]);
    assert!(verbose.ok, "{}", verbose.stderr);
    assert!(
        !verbose.stderr.contains("may be skipped if the output"),
        "{}",
        verbose.stderr
    );
}
