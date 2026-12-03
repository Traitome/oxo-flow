//! Container build and packaging utilities.
//!
//! Provides functionality to package oxo-flow workflows into self-contained
//! container images (Docker/Singularity) for portable execution.

use crate::config::WorkflowConfig;
use crate::error::Result;

/// Container format to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerFormat {
    /// Dockerfile for Docker/Podman builds.
    Docker,
    /// Singularity definition file.
    Singularity,
    /// Docker Compose file for multi-service orchestration.
    Compose,
}

impl std::fmt::Display for ContainerFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Docker => write!(f, "docker"),
            Self::Singularity => write!(f, "singularity"),
            Self::Compose => write!(f, "compose"),
        }
    }
}

/// Configuration for container packaging.
#[derive(Debug, Clone)]
pub struct PackageConfig {
    /// Container format to generate.
    pub format: ContainerFormat,

    /// Base image to use.
    pub base_image: String,

    /// Whether to include reference data.
    pub include_data: bool,

    /// Additional labels/metadata.
    pub labels: Vec<(String, String)>,

    /// Additional system packages to install (e.g., "samtools", "bcftools").
    pub extra_packages: Vec<String>,

    /// Enable multi-stage Docker builds to reduce final image size.
    pub multi_stage: bool,

    /// Run container as a non-root user for improved security.
    pub rootless: bool,

    /// Custom HEALTHCHECK command for the container.
    pub healthcheck: Option<String>,

    /// Version of oxo-flow to install in the container image.
    /// Defaults to the current crate version.
    pub oxo_flow_version: String,

    /// Workflow file the export should run (e.g. `main.oxoflow`).
    ///
    /// `export -f` knows the file it loaded; the compose file needs it,
    /// because the image ENTRYPOINT already carries `run`. When unset the
    /// compose file hands the choice to the engine's own discovery
    /// (`main.oxoflow`, else the first `*.oxoflow`) instead of assuming a
    /// name the exported directory may not have.
    pub workflow_file: Option<String>,

    /// Override the oxo-flow binary download URL (for custom registries).
    pub oxo_flow_download_url: Option<String>,
}

impl Default for PackageConfig {
    fn default() -> Self {
        Self {
            format: ContainerFormat::Docker,
            base_image: "ubuntu:22.04".to_string(),
            include_data: false,
            labels: Vec::new(),
            extra_packages: Vec::new(),
            multi_stage: false,
            rootless: true,
            healthcheck: None,
            oxo_flow_version: env!("CARGO_PKG_VERSION").to_string(),
            oxo_flow_download_url: None,
            workflow_file: None,
        }
    }
}

/// Returns `true` if a conda environment spec is a package specifier
/// (e.g., "bioconda::fastp=0.23.4") rather than a YAML file path.
fn is_package_specifier(env_spec: &str) -> bool {
    env_spec.contains("::") && !env_spec.ends_with(".yaml") && !env_spec.ends_with(".yml")
}

/// The conda env name the RUNTIME resolves for `spec`.
///
/// Must match [`crate::environment::conda_env_name_from_spec`] exactly:
/// the runtime wraps rules as `conda run -n <name>` with a
/// content-hash-suffixed name (`<yaml name|file stem>-<hash8>`), so an
/// image that pre-builds a plain `{rule.name}` env never hits that name —
/// every rule then re-creates its env at run time and needs network.
/// Falls back to the rule name when the spec derives no valid name (the
/// runtime rejects those specs too), keeping `export` best-effort.
fn runtime_conda_env_name(rule_name: &str, spec: &str) -> String {
    crate::environment::conda_env_name_from_spec("conda", spec).unwrap_or_else(|e| {
        tracing::warn!(
            rule = rule_name,
            spec,
            error = %e,
            "cannot derive the runtime conda env name for the container image — using the rule name"
        );
        rule_name.to_string()
    })
}

/// Write the environment-installation instructions shared by both single-stage
/// and multi-stage Dockerfiles.
fn write_env_setup(
    dockerfile: &mut String,
    workflow: &WorkflowConfig,
    needs_conda: bool,
    needs_pixi: bool,
) {
    if needs_conda {
        dockerfile.push_str("# Install Miniforge (conda)\n");
        dockerfile.push_str("RUN curl -L -O https://github.com/conda-forge/miniforge/releases/latest/download/Miniforge3-Linux-x86_64.sh \\\n");
        dockerfile.push_str("    && bash Miniforge3-Linux-x86_64.sh -b -p /opt/conda \\\n");
        dockerfile.push_str("    && rm Miniforge3-Linux-x86_64.sh\n");
        dockerfile.push_str("ENV PATH=/opt/conda/bin:$PATH\n\n");

        // Envs are content-keyed (conda_env_name_from_spec), so rules
        // sharing one YAML derive the SAME name — a second `conda env
        // create -n <name>` would abort the whole build with "prefix
        // already exists". Dedupe by derived name; the first rule's
        // comment documents the owner.
        let mut emitted_envs = std::collections::BTreeSet::new();
        for rule in &workflow.rules {
            if let Some(ref conda_env) = rule.environment.conda {
                let env_name = runtime_conda_env_name(&rule.name, conda_env);
                if !emitted_envs.insert(env_name.clone()) {
                    continue;
                }
                dockerfile.push_str(&format!("# Conda environment for rule: {}\n", rule.name));
                if is_package_specifier(conda_env) {
                    // Package specifier like "bioconda::fastp=0.23.4" —
                    // install directly, no YAML file needed. -c conda-forge
                    // stands in for the channels block a YAML would declare
                    // (bioconda transitive deps live on conda-forge).
                    // #535: the env name MUST match the runtime derivation
                    // (conda_env_name_from_spec: {first-pkg}-{hash8} for
                    // inline specs) — the plain rule name made the
                    // pre-built env unreachable at run time and every rule
                    // re-created its env from the network.
                    dockerfile.push_str(&format!(
                        "RUN conda create -n {env_name} -y -c conda-forge {conda_env}\n\n"
                    ));
                } else {
                    // YAML file path — copy and create from file.
                    dockerfile.push_str(&format!("COPY {conda_env} /workflow/envs/\n"));
                    let env_filename = std::path::Path::new(conda_env)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_else(|| conda_env.clone());
                    dockerfile.push_str(&format!(
                        "RUN conda env create -f /workflow/envs/{env_filename} -n {env_name}\n\n"
                    ));
                }
            }
        }
    }

    if needs_pixi {
        dockerfile.push_str("# Install pixi\n");
        dockerfile.push_str("RUN curl -fsSL https://pixi.sh/install.sh | bash \\\n");
        dockerfile.push_str("    && mv /root/.pixi/bin/pixi /usr/local/bin/pixi\n");
        dockerfile.push_str("ENV PATH=/usr/local/bin:$PATH\n\n");

        for rule in &workflow.rules {
            if let Some(ref pixi_env) = rule.environment.pixi {
                dockerfile.push_str(&format!("# Pixi environment for rule: {}\n", rule.name));
                dockerfile.push_str(&format!("COPY {pixi_env} /workflow/envs/\n"));
                let env_filename = std::path::Path::new(pixi_env)
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_else(|| pixi_env.clone());
                dockerfile.push_str(&format!(
                    "RUN cd /workflow/envs && pixi install --manifest-path {env_filename}\n\n"
                ));
            }
        }
    }
}

/// Write the oxo-flow installation step to the Dockerfile.
fn write_oxo_flow_install(dockerfile: &mut String, config: &PackageConfig) {
    let version = &config.oxo_flow_version;
    dockerfile.push_str("# Install oxo-flow\n");
    if let Some(ref url) = config.oxo_flow_download_url {
        if url == "COPY" || url == "copy" {
            dockerfile.push_str(
                "COPY oxo-flow /usr/local/bin/oxo-flow\nRUN chmod +x /usr/local/bin/oxo-flow\n",
            );
        } else {
            let install_line = format!(
                "RUN curl -fsSL {url} -o /usr/local/bin/oxo-flow && chmod +x /usr/local/bin/oxo-flow\n"
            );
            dockerfile.push_str(&install_line);
        }
    } else {
        // Default: cargo install from git tag with a reachable GitHub release
        // tarball fallback (the tarball name matches ci.yml's release assets:
        // `oxo-flow-v{version}-{arch}-unknown-linux-gnu.tar.gz`).
        let install_block = format!(
            "RUN (curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y \\\n\
             \x20    && . $HOME/.cargo/env \\\n\
             \x20    && cargo install --git https://github.com/Traitome/oxo-flow.git --tag v{version} oxo-flow-cli \\\n\
             \x20    && cp $HOME/.cargo/bin/oxo-flow /usr/local/bin/oxo-flow) || true; \\\n\
             \x20   rm -rf $HOME/.cargo $HOME/.rustup; \\\n\
             \x20   if [ ! -f /usr/local/bin/oxo-flow ]; then \\\n\
             \x20       case \"$(uname -m)\" in aarch64|arm64) ARCH=aarch64;; *) ARCH=x86_64;; esac; \\\n\
             \x20       curl -fsSL \"https://github.com/Traitome/oxo-flow/releases/download/v{version}/oxo-flow-v{version}-${{ARCH}}-unknown-linux-gnu.tar.gz\" \\\n\
             \x20           -o /tmp/oxo-flow.tar.gz \\\n\
             \x20           && tar -xzf /tmp/oxo-flow.tar.gz -C /usr/local/bin/ \\\n\
             \x20           && chmod +x /usr/local/bin/oxo-flow \\\n\
             \x20           && rm /tmp/oxo-flow.tar.gz; \\\n\
             \x20   fi\n"
        );
        dockerfile.push_str(&install_block);
    }
    dockerfile.push('\n');
}

/// Collect which environment managers the workflow rules require.
fn collect_env_requirements(workflow: &WorkflowConfig) -> (bool, bool, Vec<String>) {
    let mut needs_conda = false;
    let mut needs_pixi = false;
    let mut docker_images = Vec::new();

    for rule in &workflow.rules {
        if rule.environment.conda.is_some() {
            needs_conda = true;
        }
        if rule.environment.pixi.is_some() {
            needs_pixi = true;
        }
        if let Some(ref img) = rule.environment.docker
            && !docker_images.contains(img)
        {
            docker_images.push(img.clone());
        }
    }

    (needs_conda, needs_pixi, docker_images)
}

/// Check if workflow requires GPU resources and return GPU info.
fn detect_gpu_requirements(workflow: &WorkflowConfig) -> Option<crate::rule::GpuSpec> {
    for rule in &workflow.rules {
        // Check for direct GPU spec
        if let Some(ref spec) = rule.resources.gpu_spec {
            return Some(spec.clone());
        }
        // Check for simple GPU count
        if let Some(count) = rule.resources.gpu {
            return Some(crate::rule::GpuSpec {
                count,
                model: None,
                memory_gb: None,
                compute_capability: None,
            });
        }
    }
    None
}

/// Determine the appropriate base image, using CUDA for GPU workflows.
fn select_base_image(workflow: &WorkflowConfig, config: &PackageConfig) -> String {
    // If user explicitly set a base image, respect it
    if config.base_image != "ubuntu:22.04" {
        return config.base_image.clone();
    }

    // Auto-select CUDA base image for GPU workflows
    if let Some(ref gpu_spec) = detect_gpu_requirements(workflow) {
        // Use CUDA runtime base image
        // nvidia/cuda:12.0.0-runtime-ubuntu22.04 is a common choice
        match &gpu_spec.compute_capability {
            Some(cap) if cap.starts_with('8') => {
                // For compute capability 8.x (A100, RTX 30/40 series), use CUDA 12
                "nvidia/cuda:12.0.0-runtime-ubuntu22.04".to_string()
            }
            Some(cap) if cap.starts_with('7') => {
                // For compute capability 7.x (V100, T4), use CUDA 11.8
                "nvidia/cuda:11.8.0-runtime-ubuntu22.04".to_string()
            }
            _ => {
                // Default to CUDA 12 for modern GPUs
                "nvidia/cuda:12.0.0-runtime-ubuntu22.04".to_string()
            }
        }
    } else {
        config.base_image.clone()
    }
}

/// Generate a Dockerfile from a workflow configuration.
pub fn generate_dockerfile(workflow: &WorkflowConfig, config: &PackageConfig) -> Result<String> {
    if config.multi_stage {
        generate_multistage_dockerfile(workflow, config)
    } else {
        generate_singlestage_dockerfile(workflow, config)
    }
}

/// Generate a single-stage Dockerfile.
fn generate_singlestage_dockerfile(
    workflow: &WorkflowConfig,
    config: &PackageConfig,
) -> Result<String> {
    let mut dockerfile = String::new();

    // Select appropriate base image (CUDA for GPU workflows)
    let base_image = select_base_image(workflow, config);

    // Header
    dockerfile.push_str(&format!(
        "# Auto-generated by oxo-flow for workflow: {}\n",
        workflow.workflow.name
    ));
    dockerfile.push_str(&format!("FROM {}\n\n", base_image));

    // Add NVIDIA environment variables for CUDA containers
    if detect_gpu_requirements(workflow).is_some() {
        dockerfile.push_str("# NVIDIA GPU environment\n");
        dockerfile.push_str("ENV NVIDIA_VISIBLE_DEVICES=all\n");
        dockerfile.push_str("ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility\n\n");
    }

    // Labels
    write_labels(&mut dockerfile, workflow, config);

    // Install system dependencies
    write_system_deps(&mut dockerfile, config);

    // Environment setup (conda / pixi)
    let (needs_conda, needs_pixi, _docker_images) = collect_env_requirements(workflow);
    write_env_setup(&mut dockerfile, workflow, needs_conda, needs_pixi);

    // Install oxo-flow binary
    write_oxo_flow_install(&mut dockerfile, config);

    // Copy workflow files
    dockerfile.push_str("# Copy workflow\n");
    dockerfile.push_str("WORKDIR /workflow\n");
    dockerfile.push_str("COPY . /workflow/\n\n");

    // Include reference data if configured
    if config.include_data {
        dockerfile.push_str("# Include reference data\n");
        dockerfile.push_str("COPY data/ /workflow/data/\n\n");
    }

    // Rootless user
    if config.rootless {
        write_rootless(&mut dockerfile);
    }

    // Entry point
    dockerfile.push_str("# Entrypoint + default CMD\n");
    dockerfile.push_str("ENTRYPOINT [\"oxo-flow\", \"run\"]\n");
    dockerfile.push_str("CMD [\"--help\"]\n\n");

    // Health check
    write_healthcheck(&mut dockerfile, config);

    Ok(dockerfile)
}

/// Generate a multi-stage Dockerfile that separates build and runtime stages.
fn generate_multistage_dockerfile(
    workflow: &WorkflowConfig,
    config: &PackageConfig,
) -> Result<String> {
    let mut dockerfile = String::new();

    // Select appropriate base image (CUDA for GPU workflows)
    let base_image = select_base_image(workflow, config);
    let has_gpu = detect_gpu_requirements(workflow).is_some();

    // Header
    dockerfile.push_str(&format!(
        "# Auto-generated by oxo-flow for workflow: {}\n",
        workflow.workflow.name
    ));

    // ── Stage 1: builder ──
    dockerfile.push_str(&format!("FROM {} AS builder\n\n", base_image));

    // Add NVIDIA environment variables for CUDA containers
    if has_gpu {
        dockerfile.push_str("# NVIDIA GPU environment\n");
        dockerfile.push_str("ENV NVIDIA_VISIBLE_DEVICES=all\n");
        dockerfile.push_str("ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility\n\n");
    }

    // Install build dependencies
    write_system_deps(&mut dockerfile, config);

    // Environment setup (conda / pixi)
    let (needs_conda, needs_pixi, _docker_images) = collect_env_requirements(workflow);
    write_env_setup(&mut dockerfile, workflow, needs_conda, needs_pixi);

    // Copy workflow files into builder
    dockerfile.push_str("# Copy workflow\n");
    dockerfile.push_str("WORKDIR /workflow\n");
    dockerfile.push_str("COPY . /workflow/\n\n");

    // ── Stage 2: runtime ──
    dockerfile.push_str(&format!("FROM {}\n\n", base_image));

    // NVIDIA environment for runtime stage
    if has_gpu {
        dockerfile.push_str("# NVIDIA GPU environment\n");
        dockerfile.push_str("ENV NVIDIA_VISIBLE_DEVICES=all\n");
        dockerfile.push_str("ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility\n\n");
    }

    // Labels go on the final image
    write_labels(&mut dockerfile, workflow, config);

    // Copy installed environments from builder
    if needs_conda {
        dockerfile.push_str("# Copy conda from builder\n");
        dockerfile.push_str("COPY --from=builder /opt/conda /opt/conda\n");
        dockerfile.push_str("ENV PATH=/opt/conda/bin:$PATH\n\n");
    }
    if needs_pixi {
        dockerfile.push_str("# Copy pixi from builder\n");
        dockerfile.push_str("COPY --from=builder /usr/local/bin/pixi /usr/local/bin/pixi\n");
        dockerfile.push_str("ENV PATH=/usr/local/bin:$PATH\n\n");
    }

    // Copy workflow files from builder
    dockerfile.push_str("# Copy workflow from builder\n");
    dockerfile.push_str("COPY --from=builder /workflow /workflow\n");
    dockerfile.push_str("WORKDIR /workflow\n\n");

    // Install oxo-flow binary in runtime stage
    write_oxo_flow_install(&mut dockerfile, config);

    // Include reference data if configured
    if config.include_data {
        dockerfile.push_str("# Include reference data\n");
        dockerfile.push_str("COPY data/ /workflow/data/\n\n");
    }

    // Rootless user
    if config.rootless {
        write_rootless(&mut dockerfile);
    }

    // Entry point
    dockerfile.push_str("# Entrypoint + default CMD\n");
    dockerfile.push_str("ENTRYPOINT [\"oxo-flow\", \"run\"]\n");
    dockerfile.push_str("CMD [\"--help\"]\n\n");

    // Health check
    write_healthcheck(&mut dockerfile, config);

    Ok(dockerfile)
}

/// Write OCI labels to the Dockerfile.
fn write_labels(dockerfile: &mut String, workflow: &WorkflowConfig, config: &PackageConfig) {
    dockerfile.push_str(&format!(
        "LABEL org.opencontainers.image.title=\"{}\"\n",
        workflow.workflow.name
    ));
    dockerfile.push_str(&format!(
        "LABEL org.opencontainers.image.version=\"{}\"\n",
        workflow.workflow.version
    ));
    for (key, value) in &config.labels {
        dockerfile.push_str(&format!("LABEL {key}=\"{value}\"\n"));
    }
    dockerfile.push('\n');
}

/// Write system dependency installation to the Dockerfile.
fn write_system_deps(dockerfile: &mut String, config: &PackageConfig) {
    dockerfile.push_str("# System dependencies\n");
    dockerfile.push_str("RUN apt-get update && apt-get install -y \\\n");
    dockerfile.push_str("    curl wget git build-essential \\\n");
    if !config.extra_packages.is_empty() {
        dockerfile.push_str(&format!("    {} \\\n", config.extra_packages.join(" ")));
    }
    dockerfile.push_str("    && rm -rf /var/lib/apt/lists/*\n\n");
}

/// Write rootless user directives to the Dockerfile.
///
/// The user is switched, but the working directory stays on the copied
/// workflow tree: `WORKDIR /home/oxoflow` left both the image CMD and the
/// compose command looking for a workflow in a directory that has none.
fn write_rootless(dockerfile: &mut String) {
    dockerfile.push_str("# Run as non-root user\n");
    dockerfile.push_str(
        "RUN groupadd -r oxoflow && useradd -r -g oxoflow -d /home/oxoflow -s /bin/bash oxoflow\n",
    );
    // The copied tree is root-owned; the run user has to be able to write
    // results into it (compose mounts ./results:/workflow/results).
    dockerfile.push_str("RUN chown -R oxoflow:oxoflow /workflow\n");
    dockerfile.push_str("USER oxoflow\n");
    dockerfile.push_str("WORKDIR /workflow\n\n");
}

/// Write the HEALTHCHECK directive to the Dockerfile.
fn write_healthcheck(dockerfile: &mut String, config: &PackageConfig) {
    match &config.healthcheck {
        Some(cmd) => {
            dockerfile.push_str(&format!("HEALTHCHECK CMD {cmd}\n"));
        }
        None => {
            dockerfile.push_str("HEALTHCHECK CMD [\"oxo-flow\", \"--version\"]\n");
        }
    }
}

/// Generate a Singularity definition file from a workflow configuration.
pub fn generate_singularity_def(
    workflow: &WorkflowConfig,
    config: &PackageConfig,
) -> Result<String> {
    let mut def = String::new();

    def.push_str(&format!(
        "# Auto-generated by oxo-flow for workflow: {}\n",
        workflow.workflow.name
    ));
    def.push_str("Bootstrap: docker\n");
    let base_image = select_base_image(workflow, config);
    def.push_str(&format!("From: {base_image}\n\n"));

    def.push_str("%labels\n");
    def.push_str(&format!(
        "    Author {}\n",
        workflow.workflow.author.as_deref().unwrap_or("oxo-flow")
    ));
    def.push_str(&format!("    Version {}\n", workflow.workflow.version));
    def.push_str(&format!(
        "    Description {}\n\n",
        workflow
            .workflow
            .description
            .as_deref()
            .unwrap_or("oxo-flow workflow")
    ));

    // Collect environment requirements
    let mut needs_conda = false;
    let mut needs_pixi = false;
    for rule in &workflow.rules {
        if rule.environment.conda.is_some() {
            needs_conda = true;
        }
        if rule.environment.pixi.is_some() {
            needs_pixi = true;
        }
    }

    // Files section (data + environment specs)
    if config.include_data {
        def.push_str("%files\n");
        def.push_str("    data/ /workflow/data/\n\n");
    }

    // Post section: install system deps, conda, pixi
    def.push_str("%post\n");
    let mut apt_packages = vec!["curl", "wget", "git", "build-essential"];
    for pkg in &config.extra_packages {
        apt_packages.push(pkg);
    }
    def.push_str(&format!(
        "    apt-get update && apt-get install -y {}\n",
        apt_packages.join(" ")
    ));
    def.push_str("    rm -rf /var/lib/apt/lists/*\n");

    if needs_conda {
        def.push_str("\n    # Install Miniforge (conda)\n");
        def.push_str("    curl -L -O https://github.com/conda-forge/miniforge/releases/latest/download/Miniforge3-Linux-x86_64.sh\n");
        def.push_str("    bash Miniforge3-Linux-x86_64.sh -b -p /opt/conda\n");
        def.push_str("    rm Miniforge3-Linux-x86_64.sh\n");

        // Same content-key dedupe as the Dockerfile generator: shared
        // YAMLs derive one name and a second create aborts %post.
        let mut emitted_envs = std::collections::BTreeSet::new();
        for rule in &workflow.rules {
            if let Some(ref conda_env) = rule.environment.conda {
                let env_name = runtime_conda_env_name(&rule.name, conda_env);
                if !emitted_envs.insert(env_name.clone()) {
                    continue;
                }
                if is_package_specifier(conda_env) {
                    // Package specifier — install directly.
                    // #535: same runtime-name derivation as the Dockerfile
                    // branch.
                    def.push_str(&format!(
                        "    /opt/conda/bin/conda create -n {env_name} -y -c conda-forge {conda_env}\n"
                    ));
                } else {
                    // YAML file path.
                    let env_filename = std::path::Path::new(conda_env)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_else(|| conda_env.clone());
                    def.push_str(&format!(
                        "    /opt/conda/bin/conda env create -f /workflow/envs/{env_filename} -n {env_name}\n"
                    ));
                }
            }
        }
    }

    if needs_pixi {
        def.push_str("\n    # Install pixi\n");
        def.push_str("    curl -fsSL https://pixi.sh/install.sh | bash\n");
        def.push_str("    mv /root/.pixi/bin/pixi /usr/local/bin/pixi\n");

        for rule in &workflow.rules {
            if let Some(ref pixi_env) = rule.environment.pixi {
                let env_filename = std::path::Path::new(pixi_env)
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_else(|| pixi_env.clone());
                def.push_str(&format!(
                    "    cd /workflow/envs && pixi install --manifest-path {env_filename}\n"
                ));
            }
        }
    }

    // Install oxo-flow
    def.push_str("\n    # Install oxo-flow\n");
    if let Some(ref url) = config.oxo_flow_download_url {
        if url == "COPY" || url == "copy" {
            def.push_str("    # Copy local binary into container\n");
            def.push_str("    cp /workflow/oxo-flow /usr/local/bin/oxo-flow\n");
            def.push_str("    chmod +x /usr/local/bin/oxo-flow\n");
        } else {
            def.push_str(&format!(
                "    curl -fsSL {url} -o /usr/local/bin/oxo-flow\n"
            ));
            def.push_str("    chmod +x /usr/local/bin/oxo-flow\n");
        }
    } else {
        // Default: try cargo install first, fall back to GitHub releases.
        // Apptainer/Singularity runs `%post` with `set -e`, so the primary
        // cargo install chain must be grouped with `|| true` for the release
        // fallback to be reachable.
        let version = &config.oxo_flow_version;
        def.push_str(&format!(
            "    # Primary: install via cargo from git tag v{version}\n"
        ));
        def.push_str(
            "    (curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y \\\n",
        );
        def.push_str("        && . $HOME/.cargo/env \\\n");
        def.push_str(&format!(
            "        && cargo install --git https://github.com/Traitome/oxo-flow.git --tag v{version} oxo-flow-cli \\\n"
        ));
        def.push_str("        && cp $HOME/.cargo/bin/oxo-flow /usr/local/bin/oxo-flow) || true\n");
        def.push_str("    rm -rf $HOME/.cargo $HOME/.rustup\n");
        def.push_str(
            "    # Fallback: download from GitHub releases if cargo install not available\n",
        );
        def.push_str("    if [ ! -f /usr/local/bin/oxo-flow ]; then\n");
        def.push_str(
            "        case \"$(uname -m)\" in aarch64|arm64) ARCH=aarch64;; *) ARCH=x86_64;; esac\n",
        );
        def.push_str(&format!(
            "        curl -fsSL \"https://github.com/Traitome/oxo-flow/releases/download/v{version}/oxo-flow-v{version}-${{ARCH}}-unknown-linux-gnu.tar.gz\" -o /tmp/oxo-flow.tar.gz\n"
        ));
        def.push_str("        tar -xzf /tmp/oxo-flow.tar.gz -C /usr/local/bin/\n");
        def.push_str("        chmod +x /usr/local/bin/oxo-flow\n");
        def.push_str("        rm /tmp/oxo-flow.tar.gz\n");
        def.push_str("    fi\n");
    }

    def.push('\n');

    // Environment section
    def.push_str("%environment\n");
    let mut path_entries = vec!["/usr/local/bin"];
    if needs_conda {
        path_entries.push("/opt/conda/bin");
    }
    def.push_str(&format!(
        "    export PATH={}:$PATH\n\n",
        path_entries.join(":")
    ));

    def.push_str("%runscript\n");
    def.push_str("    exec oxo-flow run \"$@\"\n\n");

    // Test section
    def.push_str("%test\n");
    def.push_str("    oxo-flow --version\n");

    Ok(def)
}

/// Generate a docker-compose.yml string for running the workflow.
pub fn generate_compose_file(workflow: &WorkflowConfig, config: &PackageConfig) -> Result<String> {
    let mut compose = String::new();

    compose.push_str(&format!(
        "# Auto-generated by oxo-flow for workflow: {}\n",
        workflow.workflow.name
    ));
    compose.push_str("version: \"3.8\"\n");
    compose.push_str("services:\n");
    compose.push_str("  oxo-flow:\n");
    compose.push_str("    build: .\n");
    compose.push_str("    volumes:\n");

    if config.include_data {
        compose.push_str("      - ./data:/workflow/data\n");
    }
    compose.push_str("      - ./results:/workflow/results\n");

    // The image ENTRYPOINT already carries `run`, so `command` holds only
    // the workflow path — `["run", "workflow.oxoflow"]` rendered
    // `oxo-flow run run workflow.oxoflow` and no exported stack could boot.
    // Without a recorded file name the engine's own discovery decides
    // (`oxo-flow run` finds main.oxoflow, else the first *.oxoflow), which
    // beats a hardcoded name the directory may not have.
    match &config.workflow_file {
        Some(file) => compose.push_str(&format!("    command: [\"{file}\"]\n")),
        None => compose.push_str("    command: []\n"),
    }

    Ok(compose)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to create a non-rootless config for backward-compatible tests.
    fn default_non_rootless() -> PackageConfig {
        PackageConfig {
            rootless: false,
            ..Default::default()
        }
    }

    #[test]
    fn generate_basic_dockerfile() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = default_non_rootless();
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("FROM ubuntu:22.04"));
        assert!(dockerfile.contains("test"));
    }

    #[test]
    fn generate_dockerfile_with_conda() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "conda-test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"

            [rules.environment]
            conda = "envs/tools.yaml"
        "#,
        )
        .unwrap();

        let config = default_non_rootless();
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("Miniforge"));
        assert!(dockerfile.contains("conda env create"));
    }

    #[test]
    fn container_prebuilds_the_runtime_conda_env_name() {
        // The runtime wraps rules as `conda run -n <yaml name|stem>-<hash8>`
        // (environment.rs `conda_env_name_from_spec`); an image that
        // pre-builds a plain `{rule.name}` env never hits that name, so the
        // pre-built env is dead weight and every rule re-creates it at run
        // time (network required).
        let dir = tempfile::tempdir().unwrap();
        let env_dir = dir.path().join("envs");
        std::fs::create_dir_all(&env_dir).unwrap();
        let spec = env_dir.join("tools.yaml");
        std::fs::write(&spec, "name: tools\ndependencies:\n  - bwa\n").unwrap();

        let workflow = WorkflowConfig::parse(&format!(
            r#"
            [workflow]
            name = "conda-test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"

            [rules.environment]
            conda = "{}"
        "#,
            spec.display()
        ))
        .unwrap();

        let expected =
            crate::environment::conda_env_name_from_spec("conda", spec.to_str().unwrap()).unwrap();
        assert!(expected.starts_with("tools-"), "derived name: {expected}");

        let dockerfile = generate_dockerfile(&workflow, &default_non_rootless()).unwrap();
        assert!(
            dockerfile.contains(&format!(
                "conda env create -f /workflow/envs/tools.yaml -n {expected}"
            )),
            "{dockerfile}"
        );
        assert!(!dockerfile.contains("-n step1"), "{dockerfile}");

        // #535: inline package specifiers derive the SAME runtime name —
        // the old `conda create -n {rule.name}` pre-built an env the
        // runtime could never address.
        let inline = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "conda-test"
            version = "1.0.0"

            [[rules]]
            name = "fastp_step"
            output = ["clean.fq"]
            shell = "echo hi"

            [rules.environment]
            conda = "bioconda::fastp=0.23.4"
        "#,
        )
        .unwrap();
        let inline_expected =
            crate::environment::conda_env_name_from_spec("conda", "bioconda::fastp=0.23.4")
                .unwrap();
        assert!(
            inline_expected.starts_with("fastp-"),
            "derived: {inline_expected}"
        );
        let dockerfile = generate_dockerfile(&inline, &default_non_rootless()).unwrap();
        assert!(
            dockerfile.contains(&format!(
                "conda create -n {inline_expected} -y -c conda-forge"
            )),
            "inline spec must pre-build under the runtime name: {dockerfile}"
        );
        assert!(
            !dockerfile.contains("-n fastp_step"),
            "the plain rule name must not be used: {dockerfile}"
        );

        let def = generate_singularity_def(&workflow, &default_non_rootless()).unwrap();
        assert!(
            def.contains(&format!(
                "conda env create -f /workflow/envs/tools.yaml -n {expected}"
            )),
            "{def}"
        );
    }

    #[test]
    fn generate_dockerfile_package_specifier_uses_forge_channel() {
        // The inline package form has no channels block of its own — the
        // rendered create must add conda-forge so bioconda transitive
        // dependencies (libdeflate, ...) resolve.
        let dir = tempfile::tempdir().unwrap();
        let workflow: WorkflowConfig = toml::from_str(
            r#"
            [workflow]
            name = "pkg"

            [[rules]]
            name = "qc"
            output = ["out.txt"]
            shell = "echo hello"

            [rules.environment]
            conda = "bioconda::fastp=0.23.4 bioconda::samtools=1.24"
        "#,
        )
        .unwrap();

        let dockerfile = generate_dockerfile(&workflow, &default_non_rootless()).unwrap();
        // #535: the env name is the RUNTIME derivation (fastp-<hash8> for
        // inline specs), no longer the plain rule name.
        let expected_name = crate::environment::conda_env_name_from_spec(
            "conda",
            "bioconda::fastp=0.23.4 bioconda::samtools=1.24",
        )
        .unwrap();
        assert!(
            dockerfile.contains(&format!(
                "conda create -n {expected_name} -y -c conda-forge bioconda::fastp=0.23.4 bioconda::samtools=1.24"
            )),
            "{dockerfile}"
        );
        assert!(!dockerfile.contains("-n qc "), "{dockerfile}");
        let _ = dir.keep();
    }

    #[test]
    fn generate_dockerfile_with_pixi() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "pixi-test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"

            [rules.environment]
            pixi = "envs/pixi.toml"
        "#,
        )
        .unwrap();

        let config = default_non_rootless();
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("pixi.sh/install.sh"));
        assert!(dockerfile.contains("pixi install --manifest-path pixi.toml"));
        assert!(
            !dockerfile.contains("Miniforge"),
            "pixi-only should not install conda"
        );
    }

    #[test]
    fn generate_dockerfile_with_extra_packages() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "extras-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            extra_packages: vec!["samtools".to_string(), "bcftools".to_string()],
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("samtools bcftools"));
    }

    #[test]
    fn generate_dockerfile_with_include_data() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "data-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            include_data: true,
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("COPY data/ /workflow/data/"));
    }

    #[test]
    fn generate_dockerfile_has_healthcheck() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "hc-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = default_non_rootless();
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("HEALTHCHECK"));
    }

    #[test]
    fn generate_dockerfile_has_oxo_flow_install() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "install-test"
            version = "1.0.0"
            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(
            dockerfile.contains("Install oxo-flow"),
            "Dockerfile should contain oxo-flow installation step"
        );
        assert!(
            dockerfile.contains("cargo install") || dockerfile.contains("oxo-flow-cli"),
            "Dockerfile should install oxo-flow binary"
        );
        let version = env!("CARGO_PKG_VERSION");
        let expected_asset = format!("oxo-flow-v{version}-${{ARCH}}-unknown-linux-gnu.tar.gz");
        assert!(
            dockerfile.contains(&expected_asset) && dockerfile.contains("uname -m"),
            "Dockerfile fallback should reference the real CI release asset {expected_asset}"
        );
        assert!(
            dockerfile.contains("|| true") && dockerfile.contains("$HOME/.rustup"),
            "Dockerfile cargo install should allow fallback to run and clean up rustup"
        );
    }

    #[test]
    fn generate_singularity_def_has_oxo_flow_install() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "sing-install-test"
            version = "1.0.0"
            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            format: ContainerFormat::Singularity,
            rootless: false,
            ..Default::default()
        };
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(
            def.contains("Install oxo-flow"),
            "Singularity def should contain oxo-flow installation step"
        );
        let version = env!("CARGO_PKG_VERSION");
        let expected_asset = format!("oxo-flow-v{version}-${{ARCH}}-unknown-linux-gnu.tar.gz");
        assert!(
            def.contains(&expected_asset) && def.contains("uname -m"),
            "Singularity fallback should reference the real CI release asset {expected_asset}"
        );
        assert!(
            def.contains("|| true") && def.contains("$HOME/.rustup"),
            "Singularity %post cargo install should allow fallback to run under set -e"
        );
    }

    #[test]
    fn generate_dockerfile_with_copy_mode() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "copy-test"
            version = "1.0.0"
            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            oxo_flow_download_url: Some("COPY".to_string()),
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(
            dockerfile.contains("COPY oxo-flow /usr/local/bin/oxo-flow"),
            "COPY mode should copy local binary"
        );
    }

    #[test]
    fn generate_dockerfile_with_custom_download_url() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "url-test"
            version = "1.0.0"
            [[rules]]
            name = "step1"
            shell = "echo hi"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            oxo_flow_download_url: Some(
                "https://custom.registry/oxo-flow/v0.6.1/oxo-flow".to_string(),
            ),
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("custom.registry"));
    }

    #[test]
    fn generate_singularity_def_basic() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "sing-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            format: ContainerFormat::Singularity,
            rootless: false,
            ..Default::default()
        };
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("Bootstrap: docker"));
        assert!(def.contains("From: ubuntu:22.04"));
    }

    #[test]
    fn generate_singularity_def_with_conda() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "sing-conda"
            version = "1.0.0"

            [[rules]]
            name = "align"
            output = ["out.bam"]
            shell = "bwa mem ref.fa in.fq > out.bam"

            [rules.environment]
            conda = "envs/align.yaml"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            format: ContainerFormat::Singularity,
            rootless: false,
            ..Default::default()
        };
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("Miniforge"));
        assert!(def.contains("conda env create"));
        assert!(def.contains("/opt/conda/bin"));
    }

    #[test]
    fn generate_singularity_def_with_pixi() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "sing-pixi"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi"

            [rules.environment]
            pixi = "envs/pixi.toml"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            format: ContainerFormat::Singularity,
            rootless: false,
            ..Default::default()
        };
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("pixi.sh/install.sh"));
        assert!(def.contains("pixi install --manifest-path pixi.toml"));
    }

    #[test]
    fn generate_singularity_def_has_environment_section() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "env-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("%environment"));
        assert!(def.contains("export PATH="));
    }

    #[test]
    fn generate_singularity_def_has_test_section() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "test-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("%test"));
        assert!(def.contains("oxo-flow --version"));
    }

    #[test]
    fn generate_singularity_def_with_data() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "data-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            format: ContainerFormat::Singularity,
            include_data: true,
            rootless: false,
            ..Default::default()
        };
        let def = generate_singularity_def(&workflow, &config).unwrap();
        assert!(def.contains("%files"));
        assert!(def.contains("data/ /workflow/data/"));
    }

    #[test]
    fn container_format_display() {
        assert_eq!(ContainerFormat::Docker.to_string(), "docker");
        assert_eq!(ContainerFormat::Singularity.to_string(), "singularity");
    }

    #[test]
    fn generate_compose_file_basic() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "compose-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let compose = generate_compose_file(&workflow, &config).unwrap();
        assert!(compose.contains("version: \"3.8\""));
        assert!(compose.contains("oxo-flow:"));
        assert!(compose.contains("build: ."));
        assert!(compose.contains("./results:/workflow/results"));
        // The image ENTRYPOINT already carries `run`; a command that repeats
        // it renders `oxo-flow run run …` and no exported stack boots.
        assert!(
            !compose.contains("\"run\""),
            "compose command must not repeat the entrypoint: {compose}"
        );
        // No file recorded at export time → the engine's own discovery runs
        // instead of a name the directory may not have.
        assert!(compose.contains("command: []"), "{compose}");
    }

    #[test]
    fn compose_command_targets_the_exported_workflow_file() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "compose-named"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            workflow_file: Some("rnaseq.oxoflow".to_string()),
            ..Default::default()
        };
        let compose = generate_compose_file(&workflow, &config).unwrap();
        assert!(
            compose.contains("command: [\"rnaseq.oxoflow\"]"),
            "{compose}"
        );
        assert!(
            !compose.contains("workflow.oxoflow"),
            "the hardcoded default name must be gone: {compose}"
        );
    }

    #[test]
    fn exported_image_and_compose_agree_on_where_the_workflow_lives() {
        // The export is only runnable as a set: the image must end in the
        // directory the workflow was copied into, and the compose command
        // must be a workflow path for that entrypoint.
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "compose-consistency"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let dockerfile = generate_dockerfile(&workflow, &PackageConfig::default()).unwrap();
        let compose = generate_compose_file(&workflow, &PackageConfig::default()).unwrap();
        let last_workdir = dockerfile
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("WORKDIR "));
        assert_eq!(
            last_workdir,
            Some("/workflow"),
            "the run must start where the workflow was copied:\
             \n{dockerfile}"
        );
        assert!(dockerfile.contains("COPY . /workflow/"));
        assert!(compose.contains("./results:/workflow/results"));
    }

    #[test]
    fn generate_compose_file_with_data() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "compose-data"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            include_data: true,
            ..Default::default()
        };
        let compose = generate_compose_file(&workflow, &config).unwrap();
        assert!(compose.contains("./data:/workflow/data"));
        assert!(compose.contains("./results:/workflow/results"));
    }

    #[test]
    fn compose_file_without_data_excludes_data_volume() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "compose-no-data"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let compose = generate_compose_file(&workflow, &config).unwrap();
        assert!(!compose.contains("./data:/workflow/data"));
    }

    // ── New feature tests ──────────────────────────────────────────

    #[test]
    fn generate_multistage_dockerfile() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "multi-test"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hello"

            [rules.environment]
            conda = "envs/tools.yaml"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            multi_stage: true,
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();

        assert!(dockerfile.contains("FROM ubuntu:22.04 AS builder"));
        assert!(dockerfile.contains("COPY --from=builder /opt/conda /opt/conda"));
        assert!(dockerfile.contains("COPY --from=builder /workflow /workflow"));
        // Two FROM directives (builder + runtime)
        assert_eq!(dockerfile.matches("FROM ").count(), 2);
    }

    #[test]
    fn generate_multistage_dockerfile_with_pixi() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "multi-pixi"
            version = "1.0.0"

            [[rules]]
            name = "step1"
            output = ["out.txt"]
            shell = "echo hi"

            [rules.environment]
            pixi = "envs/pixi.toml"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            multi_stage: true,
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();

        assert!(dockerfile.contains("COPY --from=builder /usr/local/bin/pixi"));
    }

    #[test]
    fn rootless_dockerfile() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "rootless-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            rootless: true,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("groupadd -r oxoflow"));
        assert!(dockerfile.contains("useradd -r -g oxoflow -d /home/oxoflow -s /bin/bash oxoflow"));
        assert!(dockerfile.contains("USER oxoflow"));
        // The user is switched, but the working directory stays on the
        // copied workflow tree — /home/oxoflow holds no workflow file, so
        // `oxo-flow run <file>` (and the compose command) could not find one.
        let user_pos = dockerfile.find("USER oxoflow").unwrap();
        assert!(
            dockerfile[user_pos..].contains("WORKDIR /workflow"),
            "the run must start in the workflow directory, as the run user:\n{dockerfile}"
        );
        assert!(!dockerfile[user_pos..].contains("WORKDIR /home/oxoflow"));
    }

    #[test]
    fn rootless_is_default() {
        let config = PackageConfig::default();
        assert!(config.rootless);
    }

    #[test]
    fn non_rootless_dockerfile_omits_user() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "root-test"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(!dockerfile.contains("USER oxoflow"));
        assert!(!dockerfile.contains("groupadd"));
    }

    #[test]
    fn custom_healthcheck() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "hc-custom"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            healthcheck: Some(r#"["test", "-f", "/home/oxoflow/.ready"] || exit 1"#.to_string()),
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(
            dockerfile
                .contains(r#"HEALTHCHECK CMD ["test", "-f", "/home/oxoflow/.ready"] || exit 1"#)
        );
    }

    #[test]
    fn default_healthcheck_when_none() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "hc-default"
            version = "1.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            healthcheck: None,
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("HEALTHCHECK CMD [\"oxo-flow\", \"--version\"]"));
    }

    #[test]
    fn multistage_with_rootless() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "full-test"
            version = "2.0.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            multi_stage: true,
            rootless: true,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();
        assert!(dockerfile.contains("AS builder"));
        assert!(dockerfile.contains("USER oxoflow"));
        assert!(dockerfile.contains("HEALTHCHECK"));
    }

    #[test]
    fn detect_gpu_requirements_from_simple_gpu() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "gpu-workflow"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 2
        "#,
        )
        .unwrap();

        let gpu_spec = detect_gpu_requirements(&workflow);
        assert!(gpu_spec.is_some());
        let spec = gpu_spec.unwrap();
        assert_eq!(spec.count, 2);
        assert!(spec.model.is_none());
    }

    #[test]
    fn detect_gpu_requirements_from_gpu_spec() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "gpu-spec-workflow"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources.gpu_spec]
            count = 4
            model = "V100"
            compute_capability = "7.0"
        "#,
        )
        .unwrap();

        let gpu_spec = detect_gpu_requirements(&workflow);
        assert!(gpu_spec.is_some());
        let spec = gpu_spec.unwrap();
        assert_eq!(spec.count, 4);
        assert_eq!(spec.model, Some("V100".to_string()));
    }

    #[test]
    fn select_base_image_cuda_for_gpu_workflow() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "cuda-workflow"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 1
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let base_image = select_base_image(&workflow, &config);
        assert!(base_image.contains("nvidia/cuda"));
        assert!(base_image.contains("ubuntu22.04"));
    }

    #[test]
    fn select_base_image_cuda_for_compute_cap_8() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "a100-workflow"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources.gpu_spec]
            count = 2
            compute_capability = "8.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let base_image = select_base_image(&workflow, &config);
        assert!(base_image == "nvidia/cuda:12.0.0-runtime-ubuntu22.04");
    }

    #[test]
    fn select_base_image_cuda_for_compute_cap_7() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "v100-workflow"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources.gpu_spec]
            count = 2
            compute_capability = "7.0"
        "#,
        )
        .unwrap();

        let config = PackageConfig::default();
        let base_image = select_base_image(&workflow, &config);
        assert!(base_image == "nvidia/cuda:11.8.0-runtime-ubuntu22.04");
    }

    #[test]
    fn select_base_image_respects_custom_config() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "gpu-custom"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 1
        "#,
        )
        .unwrap();

        // User explicitly sets base image
        let config = PackageConfig {
            base_image: "my-custom-cuda:latest".to_string(),
            ..Default::default()
        };
        let base_image = select_base_image(&workflow, &config);
        assert_eq!(base_image, "my-custom-cuda:latest");
    }

    #[test]
    fn dockerfile_gpu_workflow_uses_cuda_base() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "gpu-container"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 2
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();

        assert!(dockerfile.contains("FROM nvidia/cuda"));
        assert!(dockerfile.contains("NVIDIA_VISIBLE_DEVICES=all"));
        assert!(dockerfile.contains("NVIDIA_DRIVER_CAPABILITIES=compute,utility"));
    }

    #[test]
    fn multistage_dockerfile_with_gpu() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "gpu-multistage"
            version = "1.0.0"

            [[rules]]
            name = "train"
            output = ["model.pt"]
            shell = "python train.py"

            [rules.resources]
            gpu = 4
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            multi_stage: true,
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();

        assert!(dockerfile.contains("FROM nvidia/cuda"));
        assert!(dockerfile.contains("AS builder"));
        assert!(dockerfile.contains("NVIDIA_VISIBLE_DEVICES=all"));
    }

    #[test]
    fn no_gpu_workflow_uses_default_base() {
        let workflow = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "cpu-only"
            version = "1.0.0"

            [[rules]]
            name = "process"
            output = ["output.txt"]
            shell = "echo hello"
        "#,
        )
        .unwrap();

        let config = PackageConfig {
            rootless: false,
            ..Default::default()
        };
        let dockerfile = generate_dockerfile(&workflow, &config).unwrap();

        assert!(dockerfile.contains("FROM ubuntu:22.04"));
        assert!(!dockerfile.contains("nvidia/cuda"));
        assert!(!dockerfile.contains("NVIDIA_VISIBLE_DEVICES"));
    }
}
