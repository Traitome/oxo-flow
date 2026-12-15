//! Runtime-discovered `output_pattern` fan-out (issue #227 item 5), shared by
//! the local scheduler loop and the cluster driver (issue #1581).
//!
//! When a producer instance succeeds, its baked `output_pattern` is scanned on
//! the filesystem, the discovered combos are contributed to the producer
//! template's accumulated domain and persisted to the checkpoint FIRST (so a
//! crash resumes without re-running the producer), and — once ALL of the
//! producer's instances are complete — the deferred consumers are instantiated
//! on the final domain.

use crate::config::WorkflowConfig;
use crate::error::Result;
use crate::executor::checkpoint::CheckpointState;
use crate::rule::Rule;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Result of running discovery for one completed producer instance.
#[derive(Debug, Default)]
pub struct OutputPatternDiscovery {
    /// Newly instantiated consumer rule names (empty unless the final domain
    /// expanded and new instances were created).
    pub new_instances: Vec<String>,
    /// True when the filesystem scan matched no files (the caller narrates
    /// the zero-discovery warning).
    pub matched_no_files: bool,
    /// The producer template that owns this instance, when it is one.
    pub producer_template: Option<String>,
}

/// Resolve the pattern text shown in the zero-discovery warning for
/// `instance_name`: the producer template's `output_pattern` when that
/// template declares one, else the instance's own — the same fallback the
/// local scheduler loop and the cluster driver must agree on (reuse, never
/// retype).
pub fn output_pattern_display(
    config: &WorkflowConfig,
    instance_name: &str,
    producer_template: Option<&str>,
) -> String {
    producer_template
        .and_then(|template| config.get_rule(template))
        .and_then(|rule| rule.output_pattern.clone())
        .or_else(|| {
            config
                .get_rule(instance_name)
                .and_then(|rule| rule.output_pattern.clone())
        })
        .unwrap_or_default()
}

/// The zero-discovery warning body, shared by the local scheduler loop and
/// the cluster driver so both surface identical wording.
pub fn output_pattern_no_files_warning(pattern: &str, instance_name: &str) -> String {
    format!(
        "output_pattern '{pattern}' of rule '{instance_name}' matched no files — \
         downstream consumers stay uninstantiated"
    )
}

/// Does `rule` (an instance or template) belong to the producer template
/// `template`'s output_pattern fan-out?
pub fn belongs_to_output_pattern_producer(
    config: &WorkflowConfig,
    rule: &Rule,
    template: &str,
) -> bool {
    rule.output_pattern.is_some()
        && (rule.name == template
            || config
                .expansion_templates
                .get(&rule.name)
                .map(String::as_str)
                == Some(template))
}

/// Are all instances belonging to `template` complete according to `is_complete`?
pub fn all_producer_instances_complete(
    config: &WorkflowConfig,
    template: &str,
    is_complete: &(dyn Fn(&Rule) -> bool + Send + Sync),
) -> bool {
    !config
        .rules
        .iter()
        .any(|r| belongs_to_output_pattern_producer(config, r, template) && !is_complete(r))
}

/// Run the runtime-discovered `output_pattern` fan-out for the producer
/// instance `instance_name`, which just completed successfully.
///
/// `is_complete` reports whether a producer instance is already successful in
/// this run (local scheduler status, or the checkpoint's completed set on the
/// cluster path — where the settling instance itself counts as complete).
pub async fn process_output_pattern_instance(
    config: &mut WorkflowConfig,
    instance_name: &str,
    workdir: &Path,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    is_complete: &(dyn Fn(&Rule) -> bool + Send + Sync),
) -> Result<OutputPatternDiscovery> {
    let Some(template) = config.output_pattern_template_of(instance_name) else {
        return Ok(OutputPatternDiscovery::default());
    };
    let Some(instance) = config.get_rule(instance_name).cloned() else {
        return Ok(OutputPatternDiscovery {
            producer_template: Some(template),
            ..Default::default()
        });
    };

    // 1. Scan the filesystem for this instance's output_pattern files.
    //
    // A fully-bound baked pattern (issue #296) is a static contract:
    // plan-time fan-out already IS the domain and plan-time consumers hold
    // their DAG edges — discovery has nothing to enumerate and the
    // zero-discovery warning would be spurious. Deferred consumers can
    // still be attached, though, when the binding came from a fan-out the
    // engine baked itself (scatter writes its variable into the pattern):
    // their domain is the instance's own bindings, not the filesystem, so
    // contribute that directly instead of starving them silently.
    let combos = if config.output_pattern_needs_discovery(&instance) {
        config.discover_output_pattern_files(&instance, workdir)?
    } else {
        let bindings = config.instance_bindings(instance_name);
        if bindings.is_empty()
            || config
                .pending_output_pattern_consumers_of(&template)
                .is_empty()
        {
            return Ok(OutputPatternDiscovery {
                producer_template: Some(template),
                ..Default::default()
            });
        }
        vec![bindings]
    };
    if combos.is_empty() {
        // Zero discoveries after producer success: loud, but legal — the
        // consumers stay uninstantiated (a later instance of the same
        // producer may still contribute the domain).
        tracing::warn!(
            rule = instance_name,
            pattern = ?instance.output_pattern,
            "output_pattern discovery matched no files"
        );
        return Ok(OutputPatternDiscovery {
            matched_no_files: true,
            producer_template: Some(template),
            ..Default::default()
        });
    }

    // 2. Contribute to the template's domain (union across instances) and
    //    persist FIRST — a crash after this point resumes without
    //    re-running the producer.
    config.contribute_output_pattern_domain(&template, combos.clone());
    {
        let mut ck = checkpoint.lock().await;
        ck.record_output_pattern_domain(&template, combos);
        if let Err(save_err) = ck.save_to_file(checkpoint_path) {
            tracing::warn!("Failed to save checkpoint: {save_err}");
        }
    }

    // 3. Gate: only instantiate consumers once ALL of the producer's
    //    instances are completed — the domain union must be final (a
    //    partial domain would drop values discovered later).
    if !all_producer_instances_complete(config, &template, is_complete) {
        return Ok(OutputPatternDiscovery {
            producer_template: Some(template),
            ..Default::default()
        });
    }

    // 4. Instantiate the deferred consumers on the final domain.
    let new_names = config.expand_output_pattern_consumers()?;
    if new_names.is_empty() {
        return Ok(OutputPatternDiscovery {
            producer_template: Some(template),
            ..Default::default()
        });
    }
    tracing::info!(
        producer = template,
        new_instances = ?new_names,
        "output_pattern discovery expanded the plan"
    );
    Ok(OutputPatternDiscovery {
        new_instances: new_names,
        producer_template: Some(template),
        ..Default::default()
    })
}
