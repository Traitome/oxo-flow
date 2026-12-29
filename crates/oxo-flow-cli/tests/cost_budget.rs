//! ENFORCED user-declared-rate cost budget (issue #1400) — CLI contract.
//!
//! Falsifiable assertions the plan requires:
//!
//! 1. Hitting the cap with live work stops new dispatch and reports the
//!    terminal `cost_budget_exceeded` outcome: no rule scheduled after the
//!    gate fired runs, while in-flight work settled (its side effect exists).
//! 2. Unknown accounting fails closed by default: an executed rule that did
//!    not report a configured-rate input makes accrual unknown, and with
//!    `on_unknown = "refuse"` (the default) the run stops with `accrued: null`
//!    and the offending rule named.
//! 3. `on_unknown = "report"` keeps running on the same unknown input: the run
//!    completes (the gate never stops dispatch) and carries the unbounded
//!    residual in its `cost_budget` summary + console line (issue #1837).
//! 4. A budget-free workflow is byte-compatible: its `run --json` carries no
//!    `cost_budget` key.
//! 5. `report --resource-ledger` attaches `budget` + `cost_accrual` from the
//!    same measured metrics, and works on a legacy checkpoint that predates the
//!    `resource_usage` map (unknown, never a crash).
//! 6. Plan-time surfaces (`dry-run` / `validate`) report the declared budget as
//!    UNESTIMABLE — never a fabricated `0`.
//! 7. `report --resource-ledger -f csv` carries the budget columns.
//! 8. Plan-time surfaces (`dry-run` / `validate`) carry no `budget` key when
//!    `max_cost` is undeclared — byte-identical to the pre-#1400 output.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn run_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
    path
}

fn parse_json(stdout: &str) -> Value {
    serde_json::from_str(stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}): {stdout}"))
}

fn checkpoint_path(dir: &Path) -> PathBuf {
    dir.join(".oxo-flow/checkpoint.json")
}

/// A rule that spins the CPU long enough to accrue measurable CPU-seconds, then
/// leaves a marker. The loop is a *fixture*, not a workload: the point is to
/// generate real `cpu_seconds` so a tiny `cpu_second_rate` cap can be tripped
/// deterministically. Guards against the unknown-metric case by keeping the
/// spin well past the 200 ms sampler tick.
const BURN_RULE: &str = r#"
[workflow]
name = "cost-budget-cap"
version = "1.0"

[resource_budget]
max_cost = { amount = 0.0001, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "burn"
shell = "i=0; while [ $i -lt 600000 ]; do i=$((i+1)); done; echo done > burn.txt"

[[rules]]
name = "after"
depends_on = ["burn"]
shell = "echo after > after.txt"
"#;

/// Two sub-200 ms rules (they finish before the sampler's first tick, so they
/// report no CPU/RSS metrics — the natural "unknown accounting" fixture).
fn unknown_workflow(on_unknown: Option<&str>) -> String {
    let policy = on_unknown
        .map(|p| format!(", on_unknown = \"{p}\""))
        .unwrap_or_default();
    format!(
        r#"
[workflow]
name = "cost-budget-unknown"
version = "1.0"

[resource_budget]
max_cost = {{ amount = 1.0, currency = "USD", gb_second_rate = 0.00001{policy} }}

[[rules]]
name = "a"
shell = "echo a > a.txt"

[[rules]]
name = "b"
depends_on = ["a"]
shell = "echo b > b.txt"
"#
    )
}

// 1. Cap hit stops new dispatch; in-flight work settled.
#[test]
fn cap_hit_stops_dispatch_and_reports_outcome() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "wf.oxoflow", BURN_RULE);
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 1, "a stopped run exits non-zero: {stderr}");
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "cost_budget_exceeded", "{doc}");
    let cb = doc
        .get("cost_budget")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("cost_budget detail must be present: {doc}"));
    // The cap and currency are echoed back verbatim.
    assert_eq!(cb["currency"], "USD");
    assert_eq!(cb["limit"], serde_json::json!(0.0001));
    // The pending rule that must NOT have been dispatched is named.
    assert_eq!(
        cb["pending_ready"],
        serde_json::json!(["after"]),
        "the ready-but-unrun rule must be reported: {doc}"
    );
    // Behavioural proof of "no new dispatch, in-flight settled": the rule that
    // ran left its side effect; the rule gated off never did.
    assert!(
        dir.path().join("burn.txt").exists(),
        "the rule that executed keeps its side effect"
    );
    assert!(
        !dir.path().join("after.txt").exists(),
        "no rule scheduled after the gate fired may run"
    );
    // Consistency: if the accrual is known it must be a number; otherwise the
    // unknown rules must be the reason (never a silent partial).
    if cb["accrued"].is_null() {
        assert!(
            !cb["unknown_rules"].as_array().unwrap().is_empty(),
            "unknown accrual must name the offending rule: {doc}"
        );
    } else {
        assert!(cb["accrued"].as_f64().unwrap() >= 0.0001);
    }
}

// 2. Unknown accounting fails closed by default.
#[test]
fn unknown_accounting_refuses_when_default() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "wf.oxoflow", &unknown_workflow(None));
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 1, "refuse stops the run: {stderr}");
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "cost_budget_exceeded", "{doc}");
    let cb = &doc["cost_budget"];
    assert!(cb["accrued"].is_null(), "unknown accrual is null: {doc}");
    // Issue #1773: the configured GB rate's contribution is null, never a
    // 0.0 derived from the incomplete sum, beside `accrued: null`.
    assert!(
        cb["gb_cost"].is_null(),
        "gb_cost is null when its input is incomplete: {doc}"
    );
    assert!(cb["cpu_cost"].is_null(), "cpu rate not configured: {doc}");
    assert_eq!(cb["on_unknown"], "refuse");
    assert_eq!(
        cb["unknown_rules"],
        serde_json::json!(["a"]),
        "the offending executed rule is named: {doc}"
    );
    // `a` executed (its effect exists); `b` was never dispatched.
    assert!(dir.path().join("a.txt").exists());
    assert!(
        !dir.path().join("b.txt").exists(),
        "refuse must stop before dispatching the next rule"
    );
}

// 3. `on_unknown = "report"` keeps running (the gate never stops dispatch),
// and the unbounded residual is surfaced in the run summary and console
// (issue #1837) — not in the ledger alone.
#[test]
fn unknown_accounting_reports_when_policy_report() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "wf.oxoflow", &unknown_workflow(Some("report")));
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "report lets the run complete: {stderr}");
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "completed", "{doc}");
    let cb = doc
        .get("cost_budget")
        .and_then(Value::as_object)
        .unwrap_or_else(|| {
            panic!("the report-policy residual must ride the run summary: {doc}")
        });
    assert!(
        cb["accrued"].is_null(),
        "the residual is an explicit unknown, never a number: {doc}"
    );
    assert_eq!(cb["on_unknown"], "report", "{doc}");
    assert_eq!(cb["limit"], serde_json::json!(1.0), "{doc}");
    assert_eq!(cb["currency"], "USD", "{doc}");
    assert_eq!(
        cb["unknown_rules"],
        serde_json::json!(["a", "b"]),
        "every executed rule missing the configured-rate metric is named: {doc}"
    );
    assert_eq!(
        cb["pending_ready"],
        serde_json::json!([]),
        "nothing was withheld or stranded — the run completed: {doc}"
    );
    assert!(
        cb["gb_cost"].is_null() && cb["cpu_cost"].is_null(),
        "no contribution is derived from a partial sum: {doc}"
    );
    // The human summary/console carries the same residual.
    assert!(
        stderr.contains("Cost budget:") && stderr.contains("on_unknown = \"report\""),
        "the console must surface the residual: {stderr}"
    );
    assert!(
        stderr.contains("a, b"),
        "the console must name the offending rules: {stderr}"
    );
    assert!(dir.path().join("a.txt").exists());
    assert!(dir.path().join("b.txt").exists());
}

// 3b. Issue #1837: a known accrual under the cap keeps the pre-existing
// behavior — `on_unknown = "report"` with every metric reported attaches no
// `cost_budget` key and prints no cost-budget console line.
#[test]
fn known_accrual_under_cap_carries_no_cost_budget_key() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "cost-budget-known"
version = "1.0"

[resource_budget]
max_cost = { amount = 1000000.0, currency = "USD", gb_second_rate = 0.00001, on_unknown = "report" }

[[rules]]
name = "a"
shell = "sleep 1; echo a > a.txt"
"#,
    );
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "completed", "{doc}");
    assert!(
        doc.get("cost_budget").is_none(),
        "a known accrual under a report-policy cap must not gain a cost_budget key: {doc}"
    );
    assert!(
        !stderr.contains("Cost budget:"),
        "no residual console line when the accrual is known: {stderr}"
    );
}

// 4. Budget-free workflow is unchanged.
#[test]
fn budget_free_workflow_carries_no_cost_budget_key() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        "[workflow]\nname = \"free\"\nversion = \"1.0\"\n\n[[rules]]\nname = \"c\"\nshell = \"echo c > c.txt\"\n",
    );
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "completed");
    assert!(
        doc.get("cost_budget").is_none(),
        "a budget-free run must not gain a cost_budget key (byte-compat): {doc}"
    );
    assert!(dir.path().join("c.txt").exists());
}

// 5. Report ledger attaches budget + cost_accrual; legacy checkpoint tolerated.
#[test]
fn report_ledger_carries_budget_and_tolerates_legacy_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "report-ledger"
version = "1.0"

[resource_budget]
max_cost = { amount = 1.0, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "a"
shell = "sleep 1; echo a > a.txt"
"#,
    );
    let (code, _stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "{stderr}");

    // Healthy checkpoint: budget echoed, accrual computed from measured metrics.
    let (code, stdout, stderr) = run_in(
        dir.path(),
        &["report", "--resource-ledger", "-f", "json", "wf.oxoflow"],
    );
    assert_eq!(code, 0, "{stderr}");
    let ledger = parse_json(&stdout);
    assert_eq!(ledger["budget"]["currency"], "USD");
    assert_eq!(ledger["cost_accrual"]["limit"], serde_json::json!(1.0));
    assert_eq!(ledger["cost_accrual"]["on_unknown"], "refuse");
    // Issue #1839: the ledger `budget` echoes the EFFECTIVE policy — the
    // resolved default when the workflow did not declare `on_unknown` — and
    // omits an undeclared rate, matching the plan-time budget object.
    assert_eq!(ledger["budget"]["amount"], serde_json::json!(1.0));
    assert_eq!(ledger["budget"]["cpu_second_rate"], serde_json::json!(0.001));
    assert!(
        ledger["budget"].get("gb_second_rate").is_none(),
        "an undeclared rate is not echoed: {ledger}"
    );
    assert_eq!(
        ledger["budget"]["on_unknown"], "refuse",
        "the default policy is resolved, not omitted: {ledger}"
    );
    assert_eq!(
        ledger["cost_accrual"]["currency_mismatch"],
        serde_json::json!([]),
        "the mismatch list is always present: {ledger}"
    );

    // Legacy checkpoint: strip the maps #1371 added. The ledger must still
    // render (unknown metrics, never a crash).
    let text = std::fs::read_to_string(checkpoint_path(dir.path())).unwrap();
    let mut doc: Value = serde_json::from_str(&text).unwrap();
    let obj = doc.as_object_mut().unwrap();
    obj.remove("resource_usage");
    obj.remove("rule_runs");
    obj.remove("skipped_attempts");
    write(dir.path(), ".oxo-flow/checkpoint.json", &doc.to_string());

    let (code, stdout, stderr) = run_in(
        dir.path(),
        &["report", "--resource-ledger", "-f", "json", "wf.oxoflow"],
    );
    assert_eq!(
        code, 0,
        "legacy checkpoint must not crash the ledger: {stderr}"
    );
    let ledger = parse_json(&stdout);
    assert!(
        ledger.get("cost_accrual").is_some(),
        "budget still attaches on a legacy checkpoint: {ledger}"
    );
}

// 5b. Issue #1839: the ledger `budget` carries the resolved `on_unknown`
// (explicit `"report"` echoed) and agrees with the plan-time `budget` object
// on every declaration field.
#[test]
fn report_ledger_budget_matches_plan_time_declaration() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "ledger-plan-parity"
version = "1.0"

[resource_budget]
max_cost = { amount = 2.5, currency = "USD", cpu_second_rate = 0.001, gb_second_rate = 0.00002, on_unknown = "report" }

[[rules]]
name = "a"
shell = "echo a > a.txt"
"#,
    );
    let (code, _stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "{stderr}");

    let (code, stdout, stderr) = run_in(
        dir.path(),
        &["report", "--resource-ledger", "-f", "json", "wf.oxoflow"],
    );
    assert_eq!(code, 0, "{stderr}");
    let ledger = parse_json(&stdout);

    let (code, stdout, stderr) = run_in(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let plan = parse_json(&stdout);

    for key in [
        "amount",
        "currency",
        "cpu_second_rate",
        "gb_second_rate",
        "on_unknown",
    ] {
        assert_eq!(
            ledger["budget"][key], plan["budget"][key],
            "ledger and plan-time budget must agree on `{key}`: ledger={ledger} plan={plan}"
        );
    }
    assert_eq!(ledger["budget"]["on_unknown"], "report");
    assert_eq!(ledger["cost_accrual"]["on_unknown"], "report");
    assert_eq!(
        ledger["cost_accrual"]["currency_mismatch"],
        serde_json::json!([])
    );
}

// 6. Report ledger CSV carries the budget columns.
#[test]
fn report_ledger_csv_has_budget_columns() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "csv-budget"
version = "1.0"

[resource_budget]
max_cost = { amount = 1.0, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "a"
shell = "sleep 1; echo a > a.txt"
"#,
    );
    assert_eq!(run_in(dir.path(), &["run", "wf.oxoflow", "--json"]).0, 0);
    let (code, stdout, stderr) = run_in(
        dir.path(),
        &["report", "--resource-ledger", "-f", "csv", "wf.oxoflow"],
    );
    assert_eq!(code, 0, "{stderr}");
    let header = stdout.lines().next().unwrap_or_default();
    assert!(header.contains("budget_amount"), "header: {header}");
    assert!(header.contains("budget_currency"), "header: {header}");
    assert!(header.contains("accrued_cost"), "header: {header}");
}

// 7. Plan-time surfaces report the budget as unestimable.
#[test]
fn plan_time_surfaces_declare_budget_unestimable() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "plan-budget"
version = "1.0"

[resource_budget]
max_cost = { amount = 2.5, currency = "USD", cpu_second_rate = 0.001, gb_second_rate = 0.00002 }

[[rules]]
name = "a"
shell = "echo a > a.txt"
"#,
    );
    for cmd in ["dry-run", "validate"] {
        let (code, stdout, stderr) = run_in(dir.path(), &[cmd, "wf.oxoflow", "--json"]);
        assert_eq!(code, 0, "{cmd}: {stderr}");
        let doc = parse_json(&stdout);
        let budget = doc
            .get("budget")
            .unwrap_or_else(|| panic!("{cmd} must carry a budget object: {doc}"));
        assert_eq!(budget["amount"], serde_json::json!(2.5), "{cmd}");
        assert_eq!(budget["currency"], "USD", "{cmd}");
        assert!(
            budget["accrued"].is_null(),
            "{cmd}: plan-time cost is never a fabricated number: {doc}"
        );
        assert_eq!(
            budget["estimate_available"],
            serde_json::json!(false),
            "{cmd}: plan-time estimate is unestimable: {doc}"
        );
    }
}

// 8. Plan-time surfaces stay byte-identical when no budget is declared: the
// `budget` key must be ABSENT, not `null`. This is the regression guard for the
// four unconditional-`"budget"` sites that serialized `null` for every workflow.
#[test]
fn plan_time_surfaces_have_no_budget_key_when_undeclared() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        "[workflow]\nname = \"plan-free\"\nversion = \"1.0\"\n\n[[rules]]\nname = \"a\"\nshell = \"echo a > a.txt\"\n",
    );
    for cmd in ["dry-run", "validate"] {
        let (code, stdout, stderr) = run_in(dir.path(), &[cmd, "wf.oxoflow", "--json"]);
        assert_eq!(code, 0, "{cmd}: {stderr}");
        let doc = parse_json(&stdout);
        assert!(
            doc.get("budget").is_none(),
            "{cmd}: no `budget` key when `max_cost` is undeclared (not null): {doc}"
        );
    }
}

// 9. Review F1 (#1400): a budget-stopped run whose remaining rule is blocked
// on a FAILED upstream must end as the budget outcome — never as a DAG
// "Deadlock detected" mis-report, and never silently without the cost detail.
// The executed rule breaches the cap (its CPU metrics accrue), so the gate
// latches while its dependent is still stranded.
#[test]
fn budget_stop_with_blocked_remaining_rule_is_not_a_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "cost-budget-no-deadlock"
version = "1.0"

[resource_budget]
max_cost = { amount = 0.0001, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "boom"
shell = "i=0; while [ $i -lt 600000 ]; do i=$((i+1)); done; echo boom > boom.txt; exit 1"

[[rules]]
name = "after"
depends_on = ["boom"]
shell = "echo after > after.txt"
"#,
    );
    let (code, stdout, stderr) =
        run_in(dir.path(), &["run", "wf.oxoflow", "--json", "--keep-going"]);
    assert_ne!(
        code, 0,
        "a breached budget run must exit non-zero: {stderr}"
    );
    assert!(
        !stderr.contains("Deadlock detected"),
        "a budget stop must never be mis-reported as a DAG deadlock: {stderr}"
    );
    let doc = parse_json(&stdout);
    assert!(
        matches!(
            doc["status"].as_str(),
            Some("cost_budget_exceeded") | Some("failed")
        ),
        "the run ends by the budget or by its own failure, never a deadlock: {doc}"
    );
    let cb = doc
        .get("cost_budget")
        .unwrap_or_else(|| panic!("the latched cap breach must carry its detail: {doc}"));
    assert_eq!(cb["currency"], "USD", "{doc}");
    // The executed rule keeps its side effect; the blocked rule never ran.
    assert!(dir.path().join("boom.txt").exists());
    assert!(!dir.path().join("after.txt").exists());
}

// 11. Issue #1770: a typo'd `on_unknown` policy is a load-time config error —
// it must never silently turn the fail-closed default into fail-open.
#[test]
fn typoed_on_unknown_policy_is_rejected_by_dry_run_and_run() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "wf.oxoflow", &unknown_workflow(Some("bogus")));

    // `dry-run --json` fails the same way (load-time gate).
    let (code, _stdout, stderr) = run_in(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    assert_ne!(code, 0, "typo'd on_unknown must fail dry-run: {stderr}");
    assert!(
        stderr.contains("on_unknown")
            && stderr.contains("bogus")
            && stderr.contains("refuse")
            && stderr.contains("report"),
        "dry-run error names the bad value and both legal policies: {stderr}"
    );

    // `run --json` refuses before any rule executes: the gate is fail-closed.
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_ne!(code, 0, "typo'd on_unknown must not run: {stderr}");
    assert!(
        stderr.contains("on_unknown") && stderr.contains("bogus"),
        "run error names the bad policy: {stderr}"
    );
    let doc = parse_json(&stdout);
    assert_eq!(doc["command"], "run");
    assert_eq!(doc["status"], "failed", "{doc}");
    assert!(
        !dir.path().join("a.txt").exists() && !dir.path().join("b.txt").exists(),
        "no rule may execute under a rejected budget"
    );
}

// 10. Review F3 (#1400): when the LAST executed rule pushes the accrual over
// the cap, nothing is stranded — the run completes by its own counts, but the
// summary must carry the breach detail so a cap breach is never invisible
// (previously it emitted a plain `completed` indistinguishable from a run
// under budget).
#[test]
fn terminal_breach_completes_with_cost_budget_detail() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "wf.oxoflow",
        r#"
[workflow]
name = "cost-budget-terminal-breach"
version = "1.0"

[resource_budget]
max_cost = { amount = 0.0001, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "burn"
shell = "i=0; while [ $i -lt 600000 ]; do i=$((i+1)); done; echo done > burn.txt"
"#,
    );
    let (code, stdout, stderr) = run_in(dir.path(), &["run", "wf.oxoflow", "--json"]);
    assert_eq!(
        code, 0,
        "nothing is stranded, so the run completes: {stderr}"
    );
    let doc = parse_json(&stdout);
    assert_eq!(doc["status"], "completed", "{doc}");
    let cb = doc
        .get("cost_budget")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("a terminal cap breach must surface its detail: {doc}"));
    assert_eq!(cb["currency"], "USD");
    let accrued = cb["accrued"]
        .as_f64()
        .unwrap_or_else(|| panic!("terminal breach accrual is known here: {doc}"));
    assert!(
        accrued >= 0.0001,
        "the breach detail must show the cap was reached: {doc}"
    );
    assert!(dir.path().join("burn.txt").exists());
}

// 12. Issue #1771: `validate_cost_budget` is part of `WorkflowConfig::validate`,
// so `validate --json` and `lock` reject the same malformed budgets `dry-run`
// rejects — not only `run`'s local preflight.
#[test]
fn malformed_budget_is_rejected_by_validate_and_lock() {
    let cases: &[(&str, &str)] = &[
        (
            r#"max_cost = { amount = 0, currency = "USD", cpu_second_rate = 0.001 }"#,
            "must be a finite value greater than 0",
        ),
        (
            r#"max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = -1.0 }"#,
            "must be a finite value >= 0",
        ),
        (
            r#"max_cost = { amount = 10.0, currency = "USD", gb_second_rate = 0.0 }"#,
            "at least one of cpu_second_rate",
        ),
    ];
    for (budget_line, needle) in cases {
        let dir = tempfile::tempdir().unwrap();
        let wf = format!(
            "[workflow]\nname = \"bad-budget\"\nversion = \"1.0\"\n\n[resource_budget]\n{budget_line}\n\n[[rules]]\nname = \"a\"\nshell = \"echo a > a.txt\"\n"
        );
        write(dir.path(), "wf.oxoflow", &wf);

        // `dry-run` fails (the historical baseline).
        let (code, _stdout, stderr) = run_in(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
        assert_ne!(code, 0, "dry-run must reject: {budget_line}: {stderr}");
        assert!(
            stderr.contains(needle),
            "dry-run error names the problem: {stderr}"
        );

        // `validate --json` now reports invalid with the same message.
        let (code, stdout, stderr) = run_in(dir.path(), &["validate", "wf.oxoflow", "--json"]);
        assert_ne!(code, 0, "validate must reject: {budget_line}: {stderr}");
        let doc = parse_json(&stdout);
        assert_eq!(doc["valid"], serde_json::json!(false), "{doc}");
        let message = doc["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(needle),
            "validate error must carry the budget message ({needle}): {doc}"
        );

        // `lock` fails with the documented usage code (4) and prints the
        // full cause chain — the same budget diagnostic `run`/`validate`
        // print — instead of only the outer "failed to load" context, and
        // writes no lock file (issue #1836).
        let (code, _stdout, stderr) = run_in(dir.path(), &["lock", "wf.oxoflow"]);
        assert_eq!(code, 4, "lock must reject: {budget_line}: {stderr}");
        assert!(
            stderr.contains("failed to load"),
            "lock reports the workflow load failure: {stderr}"
        );
        assert!(
            stderr.contains(needle),
            "lock stderr must carry the budget diagnostic ({needle}): {stderr}"
        );
        let (code, stdout, _stderr) = run_in(dir.path(), &["lock", "--json", "wf.oxoflow"]);
        assert_eq!(code, 4, "lock --json uses the same usage exit code");
        let doc = parse_json(&stdout);
        assert_eq!(doc["ok"], serde_json::json!(false), "{doc}");
        assert!(
            doc["error"]
                .as_str()
                .is_some_and(|error| error.contains(needle)),
            "lock --json error must carry the budget diagnostic ({needle}): {doc}"
        );
        assert!(
            !dir.path().join("oxo-flow.lock").exists(),
            "a malformed budget must not be pinned into a lock file"
        );
    }
}

// 13. Issue #1836: a missing workflow is a load/not-found error, not
// "failed to parse", and the JSON error field carries the full cause chain.
#[test]
fn lock_reports_missing_workflow_as_load_error() {
    let dir = tempfile::tempdir().unwrap();
    let (code, _stdout, stderr) = run_in(dir.path(), &["lock", "nosuch.oxoflow"]);
    assert_eq!(code, 4, "{stderr}");
    assert!(
        stderr.contains("failed to load"),
        "missing workflow is a load failure: {stderr}"
    );
    assert!(
        stderr.contains("workflow file not found") && stderr.contains("nosuch.oxoflow"),
        "the cause chain names the missing file: {stderr}"
    );
    assert!(
        !stderr.contains("failed to parse"),
        "a missing file must not be reported as a parse failure: {stderr}"
    );

    let (code, stdout, _stderr) = run_in(dir.path(), &["lock", "--json", "nosuch.oxoflow"]);
    assert_eq!(code, 4);
    let doc = parse_json(&stdout);
    assert_eq!(doc["ok"], serde_json::json!(false), "{doc}");
    assert!(
        doc["error"]
            .as_str()
            .is_some_and(|error| error.contains("not found")),
        "the JSON error field carries the cause: {doc}"
    );
}
