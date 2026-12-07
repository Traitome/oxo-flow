#!/usr/bin/env python3
"""Independent declared-artifact truth for the import-equivalence corpus.

Every expected fact below was derived by READING THE SOURCE fixture
(tests/fixtures/import/<fmt>/<name>) by hand -- NOT by copying the importer's
output. `cited` records the source line ranges each fact came from.

A rule spec's `environment` key follows one of three conventions:
  - a dict: the imported rule's environment must equal it exactly;
  - `None`: the source declares NO environment directive, and the imported
    rule must carry no environment block (asserted absent, not skipped);
  - omitted: do not check the environment for that rule.

Memory strings are written in the canonical form the engine normalizes to
(see crates/oxo-flow-core/src/transpile/mod.rs::normalize_memory and
crates/oxo-flow-core/src/scheduler.rs::parse_memory_mb):
  Nextflow '8 GB'   -> '8G'      Snakemake mem_mb=8000 -> '8000M'
Both denote the same byte quantity; the unit spelling is a normalized form,
not a semantic change.
"""

# status: "supported" (importer is expected to accept) or "rejected" (hard error).
EXPECTED = {
    "nextflow/rnaseq.ok.nf": {
        "status": "supported",
        "cited": "process TRIM L2-13, ALIGN L15-29, COUNT L31-42; wiring L58-60",
        "workflow_name_advisory": "trim_pipeline",
        "rules": ["trim", "align", "count"],
        "edges": [["trim", "align"], ["align", "count"]],
        "rule_specs": {
            "trim": {
                "threads": 4, "memory": "8G", "time_limit": "2h",
                "environment": {"conda": "bioconda::trimmomatic=0.39"},
                "input": ["data/{sample}.fastq.gz"],
                "output": ["{sample}.trimmed.fastq.gz"],
                "shell_verb": "trimmomatic",
                "shell_tokens": ["threads", "input", "sample"],
            },
            "align": {
                "threads": 12, "memory": "32G", "time_limit": "6h",
                "environment": {"conda": "bioconda::star=2.7.10b"},
                "input": ["{sample}.trimmed.fastq.gz"],
                "output": ["{sample}.bam"],
                "shell_verb": "STAR",
                "shell_tokens": ["threads", "input", "sample"],
            },
            "count": {
                "threads": 2, "memory": None, "time_limit": None,
                "environment": {"conda": "bioconda::subread=2.0.6"},
                "input": ["{sample}.bam"],
                "output": ["{sample}.counts"],
                "shell_verb": "featureCounts",
                "shell_tokens": ["threads", "input", "sample"],
            },
        },
    },
    "nextflow/nfcore_module.ok.nf": {
        "status": "supported",
        "cited": "process FASTQC L3-36; workflow L38-40; outputs L18-20",
        "workflow_name_advisory": "fastqc_pipeline",
        "rules": ["fastqc"],
        "edges": [],
        "rule_specs": {
            "fastqc": {
                "threads": 2, "memory": "4G", "time_limit": "4h",
                # container wins over the conda fallback (Nextflow runs the container)
                "environment": {"docker": "biocontainers/fastqc:0.12.1--hdfd78af_0"},
                "input": ["data/{sample}.fastq.gz"],
                # source declares 3 outputs (html, zip, versions.yml); the
                # versions.yml output is a declared artifact -- see report.
                "output": ["{sample}_fastqc.html", "{sample}_fastqc.zip"],
                "shell_verb": "fastqc",
                "shell_tokens": ["config.ext_args", "threads", "input"],
            },
        },
    },
    "snakemake/expand.ok.smk": {
        "status": "supported",
        "cited": "rule quantify L3-18 (wildcard_constraints L4, localrules L5)",
        "workflow_name_advisory": "quantify_pipeline",
        "rules": ["quantify"],
        "edges": [],
        "wildcard_constraints": {"sample": "[A-Za-z0-9_]+"},
        "rule_specs": {
            "quantify": {
                "threads": 4, "memory": None, "time_limit": None,
                "environment": {"modules": ["salmon/1.10", "samtools/1.19"]},
                # source: input expand("raw/{sample}.fastq", sample=["A","B"])
                "input": ["raw/{sample}.fastq"],
                # source: output temp("quant/{sample}.sf")
                "output": ["quant/{sample}.sf"],
                "localrule": True,
                "temporary": True,
                "temp_output": ["quant/{sample}.sf"],
                "shell_verb": "salmon",
                "shell_tokens": ["input", "sample"],
            },
        },
    },
    "snakemake/rnaseq.ok.smk": {
        "status": "supported",
        "cited": "rule trim L6-21, align L23-34, count L36-48; rule all L50-52",
        "workflow_name_advisory": "trim_pipeline",
        "rules": ["trim", "align", "count"],
        "edges": [["trim", "align"], ["align", "count"]],
        "rule_specs": {
            "trim": {
                # Snakemake runtime is integer SECONDS: source says 7200.
                "threads": 4, "memory": "8000M", "time_limit": "7200s",
                "environment": {"conda": "envs/trimmomatic.yaml"},
                "input": ["data/{sample}_1.fastq.gz", "data/{sample}_2.fastq.gz"],
                "output": ["trimmed/{sample}_1.fastq.gz", "trimmed/{sample}_2.fastq.gz"],
                "shell_verb": "trimmomatic",
                "shell_tokens": ["threads", "input", "output", "log"],
            },
            "align": {
                "threads": 8, "memory": "32000M", "time_limit": None,
                "environment": {"conda": "envs/star.yaml"},
                "input": ["trimmed/{sample}_1.fastq.gz", "trimmed/{sample}_2.fastq.gz"],
                "output": ["aligned/{sample}.bam"],
                "shell_verb": "STAR",
                "shell_tokens": ["threads", "input"],
            },
            "count": {
                "threads": None, "memory": "4000M", "time_limit": None,
                "environment": {"docker": "biocontainers/subread:2.0.6"},
                "input": ["aligned/{sample}.bam"],
                "output": ["counts/{sample}.txt"],
                "shell_verb": "featureCounts",
                "shell_tokens": ["output", "input"],
            },
        },
    },
    # Real-world addendum (issue #1273): derived from nf-core/modules master,
    # not from any repo fixture. See the audit doc 2026-11-20 addendum.
    "nextflow/samtools_sort.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules modules/nf-core/samtools/sort/main.nf (master, retrieved 2026-11-20): "
                 "process SAMTOOLS_SORT; input tuple L34; output L37; prelude+script L40-51; workflow wiring",
        "workflow_name_advisory": "samtools_sort_pipeline",
        "rules": ["samtools_sort"],
        "edges": [],
        "rule_specs": {
            "samtools_sort": {
                "threads": 2, "memory": "8G", "time_limit": "4h",
                # upstream declares both container and conda; Nextflow runs the
                # container, so only the container is emitted.
                "environment": {"docker": "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4"},
                "input": ["data/{sample}.bam"],
                "output": ["{sample}.bam"],
                # HONEST FINDING (not tuned away): upstream's BARE (non-`def`)
                # `prefix = task.ext.prefix ?: "${meta.id}"` prelude is NOT
                # stripped by the importer (nextflow.rs only strips `def `
                # preludes), so the emitted shell BEGINS with that leaked line.
                "shell_verb": "prefix",
                "shell_tokens": ["config.ext_args", "threads", "input"],
            },
        },
    },
    "snakemake/rseqc_stat.ok.smk": {
        "status": "supported",
        "cited": "snakemake-workflows/rna-seq-star-deseq2 workflow/rules/qc.smk rule rseqc_stat "
                 "(upstream L56-67, retrieved 2026-11-20); copied verbatim",
        "workflow_name_advisory": "rseqc_stat_pipeline",
        "rules": ["rseqc_stat"],
        "edges": [],
        "rule_specs": {
            "rseqc_stat": {
                "threads": None, "memory": None, "time_limit": None,
                "environment": {"conda": "../envs/rseqc.yaml"},
                "input": ["results/star/{sample}-{unit}/Aligned.sortedByCoord.out.bam"],
                "output": ["results/qc/rseqc/{sample}-{unit}.stats.txt"],
                "shell_verb": "bam_stat.py",
                "shell_tokens": ["input", "output", "log"],
            },
        },
    },
    # Real-world EXECUTION corpus (issue #1398): the same nf-core module and
    # community tutorial rule the execution harness runs SOURCE vs IMPORTED on
    # tx-ubuntu. `execution` carries the SOURCE-arm command/backend and the
    # pinned container so the runner does not hardcode one engine's flags.
    "nextflow/nfcore_faidx.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules modules/nf-core/samtools/faidx/main.nf "
                 "(commit 49d0ca7a887eeb1b85cfb68ab18c8039753bd1de, retrieved 2026-11-27): "
                 "process SAMTOOLS_FAIDX; wrapper changes documented in the fixture header",
        "workflow_name_advisory": "samtools_faidx_pipeline",
        "rules": ["samtools_faidx"],
        "edges": [],
        "rule_specs": {
            "samtools_faidx": {
                "threads": 2, "memory": "2G", "time_limit": "4h",
                # upstream declares both container and conda; Nextflow runs the
                # container, so only the container is emitted.
                "environment": {"docker": "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4"},
                "input": ["GENOME_PATH/genome.fna"],
                "output": ["GENOME_PATH/genome.fna.fai"],
                "shell_verb": "samtools",
                "shell_tokens": ["config.ext_args", "input"],
            },
        },
        "execution": {
            "source": ["nextflow", "run", "{src}", "-with-docker",
                       "-ansi-log", "false", "-work-dir", "work"],
            "source_backend": "docker",
            "container": "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4",
            "timeout": 1200,
        },
    },
    "snakemake/training_faidx.ok.smk": {
        "status": "supported",
        "cited": "troycomi/snakemake-training 2_containers/Snakefile rule index_reference "
                 "(commit 1b2861ccc52bda56c0838cdd5b6f55c23fc16e2e, upstream L49-59, "
                 "retrieved 2026-11-27); wrapper changes documented in the fixture header",
        "workflow_name_advisory": "index_reference_pipeline",
        "rules": ["index_reference"],
        "edges": [],
        "rule_specs": {
            "index_reference": {
                "threads": None, "memory": None, "time_limit": None,
                "environment": {"docker": "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4"},
                "input": ["GENOME_PATH/GCF_000001215.4_Release_6_plus_ISO1_MT_genomic.fna"],
                "output": ["GENOME_PATH/GCF_000001215.4_Release_6_plus_ISO1_MT_genomic.fna.fai"],
                "shell_verb": "samtools",
                "shell_tokens": ["input"],
            },
        },
        "execution": {
            "source": ["snakemake", "-s", "{src}", "--cores", "2", "--use-singularity"],
            "source_backend": "singularity",
            "container": "docker://community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4",
            "timeout": 1200,
        },
    },
    # OPT-19 corpus expansion (2026-12-06): nf-core module families and the
    # common Snakemake structures the earlier corpus did not cover. Derived
    # from published upstream shapes (cited per fixture; retrieved 2026-12-06).
    "nextflow/nfcore_samtools_flagstat.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules modules/nf-core/samtools/flagstat/main.nf (master, retrieved 2026-12-06): "
                 "process SAMTOOLS_FLAGSTAT; wrapper changes documented in the fixture header",
        "workflow_name_advisory": "samtools_flagstat_pipeline",
        "rules": ["samtools_flagstat"],
        "edges": [],
        "rule_specs": {
            "samtools_flagstat": {
                "threads": 2, "memory": "4G", "time_limit": "2h",
                # upstream declares both conda and container; the container
                # wins (Nextflow runs the container) with a warning.
                "environment": {"docker": "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4"},
                "input": ["data/{sample}.bam"],
                "output": ["{sample}.flagstat.txt"],
                "shell_verb": "samtools",
                "shell_tokens": ["config.ext_args", "threads", "input"],
            },
        },
    },
    "nextflow/nfcore_bcftools_chain.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules modules/nf-core/bcftools/{filter,stats}/main.nf (master, retrieved 2026-12-06): "
                 "processes BCFTOOLS_FILTER, BCFTOOLS_STATS; emit wiring in the workflow block",
        "workflow_name_advisory": "bcftools_filter_pipeline",
        "rules": ["bcftools_filter", "bcftools_stats"],
        "edges": [["bcftools_filter", "bcftools_stats"]],
        "rule_specs": {
            "bcftools_filter": {
                "threads": 2, "memory": "2G", "time_limit": "4h",
                "environment": {"docker": "community.wave.seqera.io/library/bcftools:1.21--h32e694e_1"},
                "input": ["data/{sample}.vcf.gz"],
                "output": ["{sample}.filtered.vcf.gz"],
                "shell_verb": "bcftools",
                "shell_tokens": ["config.ext_args", "input"],
            },
            "bcftools_stats": {
                "threads": 2, "memory": "2G", "time_limit": "4h",
                "environment": {"docker": "community.wave.seqera.io/library/bcftools:1.21--h32e694e_1"},
                "input": ["{sample}.filtered.vcf.gz"],
                "output": ["{sample}.bcftools_stats.txt"],
                "shell_verb": "bcftools",
                "shell_tokens": ["config.ext_args", "input"],
            },
        },
    },
    "nextflow/nfcore_stub_env.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules stub-block + env + retry pattern (modules/nf-core/* main.nf carry stub "
                 "bodies; retrieved 2026-12-06): process FASTQ_STATS with stub:/env/errorStrategy "
                 "'retry'/maxRetries",
        "workflow_name_advisory": "fastq_stats_pipeline",
        "rules": ["fastq_stats"],
        "edges": [],
        "rule_specs": {
            "fastq_stats": {
                "threads": 2, "memory": "2G", "time_limit": "1h",
                # no container/conda/module: the env only carries envvars.
                "environment": None,
                "input": ["data/{sample}.fastq.gz"],
                # the versions.yml output is dropped by design (audit O1); only
                # the stats file is declared.
                "output": ["{sample}.fastq_stats.txt"],
                "shell_verb": "grep",
                "shell_tokens": ["input"],
            },
        },
    },
    "nextflow/nfcore_hpc_modules.ok.nf": {
        "status": "supported",
        "cited": "nf-core HPC execution pattern (module/queue/disk/scratch directives; retrieved 2026-12-06): "
                 "process BEDTOOLS_GENOMECOV",
        "workflow_name_advisory": "bedtools_genomecov_pipeline",
        "rules": ["bedtools_genomecov"],
        "edges": [],
        "rule_specs": {
            "bedtools_genomecov": {
                "threads": 2, "memory": "6G", "time_limit": "12h",
                # Both declared modules, in declaration order (the natural HPC
                # shape). The 2026-12-06 campaign reduced this to one because
                # the importer kept only the LAST directive (defect D1, #1543);
                # the fixture restores both after the fix.
                "environment": {"modules": ["samtools/1.19", "bedtools/2.31.1"]},
                "input": ["data/{sample}.bam"],
                "output": ["{sample}.coverage.bg"],
                "shell_verb": "bedtools",
                "shell_tokens": ["config.ext_args", "input"],
            },
        },
    },
    "nextflow/nfcore_multiqc.ok.nf": {
        "status": "supported",
        "cited": "nf-core/modules modules/nf-core/multiqc/main.nf (master, retrieved 2026-12-06): "
                 "process MULTIQC; wrapper changes (list-collect call site outside the subset) documented "
                 "in the fixture header",
        "workflow_name_advisory": "multiqc_pipeline",
        "rules": ["multiqc"],
        "edges": [],
        "rule_specs": {
            "multiqc": {
                "threads": 2, "memory": "6G", "time_limit": "6h",
                "environment": {"docker": "community.wave.seqera.io/library/multiqc:1.25.1--hdfd78af_0"},
                "input": ["qc/{sample}.txt"],
                # upstream also emits the _data zip and a versions.yml topic
                # (versions dropped by design, audit O1).
                "output": ["{sample}_multiqc_report.html"],
                "shell_verb": "multiqc",
                "shell_tokens": ["config.ext_args", "input"],
            },
        },
    },
    "nextflow/posix_stats.ok.nf": {
        "status": "supported",
        "cited": "OPT-19 execution-expansion fixture (2026-12-06): POSIX-tool one-stage QC intent, "
                 "runnable as committed without a container; header documents publishDir/wrapper",
        "workflow_name_advisory": "posix_stats_pipeline",
        "rules": ["posix_stats"],
        "edges": [],
        "rule_specs": {
            "posix_stats": {
                "threads": 2, "memory": "1G", "time_limit": "30m",
                "environment": None,
                "input": ["data/sample1.fastq.gz"],
                "output": ["stats/sample1.stats.txt"],
                "shell_verb": "mkdir",
                "shell_tokens": ["input"],
            },
        },
        "execution": {
            # NATIVE source arm: no -with-docker; both arms run the host's own
            # POSIX tools over identical planted inputs.
            "source": ["nextflow", "run", "{src}", "-ansi-log", "false", "-work-dir", "work"],
            "timeout": 900,
        },
    },
    "nextflow/samtools_view_header.ok.nf": {
        "status": "supported",
        "cited": "OPT-19 execution-expansion fixture (2026-12-06): nf-core samtools/view family shape "
                 "(retrieved 2026-12-06), runnable as committed against the host samtools; header "
                 "documents the tuple collapse and publishDir wrapper",
        "workflow_name_advisory": "samtools_view_header_pipeline",
        "rules": ["samtools_view_header"],
        "edges": [],
        "rule_specs": {
            "samtools_view_header": {
                "threads": 2, "memory": "1G", "time_limit": "30m",
                "environment": None,
                "input": ["data/sample1.sam"],
                "output": ["out/sample1.header.sam"],
                "shell_verb": "mkdir",
                "shell_tokens": ["input"],
            },
        },
        "execution": {
            "source": ["nextflow", "run", "{src}", "-ansi-log", "false", "-work-dir", "work"],
            "timeout": 900,
        },
    },
    "snakemake/samtools_index.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): snakemake-wrappers samtools/index shape "
                 "(retrieved 2026-12-06): rule samtools_index with threads + resources mem_mb",
        "workflow_name_advisory": "samtools_index_pipeline",
        "rules": ["samtools_index"],
        "edges": [],
        "rule_specs": {
            "samtools_index": {
                "threads": 4, "memory": "8000M", "time_limit": None,
                "environment": None,
                "input": ["data/{sample}.bam"],
                "output": ["{sample}.bam.bai"],
                "shell_verb": "samtools",
                "shell_tokens": ["threads", "input", "output"],
            },
        },
    },
    "snakemake/protected_ancient.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): the ancient-reference/protected-output pattern "
                 "(snakemake-workflows/rna-seq-star-deseq2 and community pipelines; retrieved 2026-12-06): "
                 "rule finalize with ancient() input + protected() output + log",
        "workflow_name_advisory": "finalize_pipeline",
        "rules": ["finalize"],
        "edges": [],
        "rule_specs": {
            "finalize": {
                "threads": None, "memory": None, "time_limit": None,
                "environment": None,
                "input": ["refs/genome.fa", "work/{sample}.counts.txt"],
                "output": ["results/{sample}.final.txt"],
                "shell_verb": "cp",
                "shell_tokens": ["input", "output", "log"],
            },
        },
    },
    "snakemake/temp_chain.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): temp-intermediate + chained conda rules "
                 "(snakemake-workflows/rna-seq-star-deseq2 chain shape; retrieved 2026-12-06): rules "
                 "trim -> count with temp() intermediates",
        "workflow_name_advisory": "trim_pipeline",
        "rules": ["trim", "count"],
        "edges": [["trim", "count"]],
        "rule_specs": {
            "trim": {
                "threads": 4, "memory": None, "time_limit": None,
                "environment": {"conda": "envs/trimmomatic.yaml"},
                "input": ["data/{sample}_1.fastq.gz", "data/{sample}_2.fastq.gz"],
                "output": ["trimmed/{sample}_1.fastq.gz", "trimmed/{sample}_2.fastq.gz"],
                "temporary": True,
                "temp_output": ["trimmed/{sample}_1.fastq.gz", "trimmed/{sample}_2.fastq.gz"],
                "shell_verb": "trimmomatic",
                "shell_tokens": ["input", "output"],
            },
            "count": {
                "threads": None, "memory": None, "time_limit": None,
                "environment": {"conda": "envs/subread.yaml"},
                "input": ["trimmed/{sample}_1.fastq.gz"],
                "output": ["counts/{sample}.txt"],
                "shell_verb": "featureCounts",
                "shell_tokens": ["input", "output"],
            },
        },
    },
    "snakemake/hpc_envmodules.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): NBIS workshop / community HPC envmodules pattern "
                 "(retrieved 2026-12-06): rule quantify with envmodules + threads; the natural "
                 "`resources: runtime=120` was restored 2026-12-07 (#1544) — Snakemake runtime is "
                 "integer seconds, so the expected engine declaration is `120s`",
        "workflow_name_advisory": "quantify_pipeline",
        "rules": ["quantify"],
        "edges": [],
        "rule_specs": {
            "quantify": {
                "threads": 2, "memory": None, "time_limit": "120s",
                "environment": {"modules": ["salmon/1.10.0"]},
                "input": ["raw/{sample}.fastq"],
                "output": ["quant/{sample}.sf"],
                "shell_verb": "salmon",
                "shell_tokens": ["input", "output"],
            },
        },
    },
    "snakemake/singularity_container.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): NBIS workshop-reproducible-research per-rule "
                 "singularity pattern (retrieved 2026-12-06): rule qc_stats with singularity: + "
                 "resources mem_mb",
        "workflow_name_advisory": "qc_stats_pipeline",
        "rules": ["qc_stats"],
        "edges": [],
        "rule_specs": {
            "qc_stats": {
                "threads": 2, "memory": "4000M", "time_limit": None,
                "environment": {"docker": "biocontainers/samtools:v1.19.2_cv1"},
                "input": ["data/{sample}.bam"],
                "output": ["qc/{sample}.stats.txt"],
                "shell_verb": "samtools",
                "shell_tokens": ["threads", "input", "output"],
            },
        },
    },
    "snakemake/conda_chain_resources.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 corpus expansion (2026-12-06): conda-per-rule chain with retries/priority/"
                 "disk_mb resilience directives (snakemake-workflows shape; retrieved 2026-12-06): "
                 "rules align -> index",
        "workflow_name_advisory": "align_pipeline",
        "rules": ["align", "index"],
        "edges": [["align", "index"]],
        "rule_specs": {
            "align": {
                "threads": 8, "memory": None, "time_limit": None,
                "environment": {"conda": "envs/star.yaml"},
                "input": ["trimmed/{sample}.fastq.gz"],
                "output": ["aligned/{sample}.bam"],
                "shell_verb": "STAR",
                "shell_tokens": ["input"],
            },
            "index": {
                "threads": None, "memory": None, "time_limit": None,
                "environment": {"conda": "envs/samtools.yaml"},
                "input": ["aligned/{sample}.bam"],
                "output": ["aligned/{sample}.bam.bai"],
                "shell_verb": "samtools",
                "shell_tokens": ["input", "output"],
            },
        },
    },
    "snakemake/posix_stats.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 execution-expansion fixture (2026-12-06): Snakemake twin of "
                 "nextflow/posix_stats.ok.nf, runnable as committed without a backend",
        "workflow_name_advisory": "posix_stats_pipeline",
        "rules": ["posix_stats"],
        "edges": [],
        "rule_specs": {
            "posix_stats": {
                "threads": 1, "memory": None, "time_limit": None,
                "environment": None,
                "input": ["data/sample1.fastq.gz"],
                "output": ["stats/sample1.stats.txt"],
                "shell_verb": "mkdir",
                "shell_tokens": ["input", "output"],
            },
        },
        "execution": {
            # NATIVE source arm: no --use-conda; both arms run the host's own
            # POSIX tools over identical planted inputs.
            "source": ["snakemake", "-s", "{src}", "--cores", "2"],
            "timeout": 600,
        },
    },
    "snakemake/samtools_view_header.ok.smk": {
        "status": "supported",
        "cited": "OPT-19 execution-expansion fixture (2026-12-06): Snakemake twin of "
                 "nextflow/samtools_view_header.ok.nf, runnable as committed against the host samtools",
        "workflow_name_advisory": "samtools_view_header_pipeline",
        "rules": ["samtools_view_header"],
        "edges": [],
        "rule_specs": {
            "samtools_view_header": {
                "threads": 1, "memory": None, "time_limit": None,
                "environment": None,
                "input": ["data/sample1.sam"],
                "output": ["out/sample1.header.sam"],
                "shell_verb": "mkdir",
                "shell_tokens": ["input", "output"],
            },
        },
        "execution": {
            "source": ["snakemake", "-s", "{src}", "--cores", "2"],
            "timeout": 600,
        },
    },
}

# Every rejected fixture and the out-of-subset construct it trips on, as
# reported verbatim by the real CLI (captured 2026-11-19; OPT-19 additions
# captured 2026-12-06).
REJECTED = {
    "nextflow/bare_glob_output.err.nf": "bare glob output `*.bam` not anchored to an input variable",
    "nextflow/channel_operator.err.nf": "unsupported channel expression `.map { it }`",
    "nextflow/dynamic_container.err.nf": "dynamic `container \"${params.container}\"`",
    "nextflow/include.err.nf": "cross-file `include { FASTQC } from './modules/fastqc'`",
    "nextflow/mixed_outputs.err.nf": "mixed wildcard/constant outputs (fan-in collision)",
    "nextflow/standalone_module.err.nf": "module `path reads` never invoked in a `workflow { }`",
    "snakemake/directory.err.smk": "`directory(...)` artifact",
    "snakemake/dynamic_input.err.smk": "`lambda wildcards:` dynamic input/output",
    "snakemake/expand_fan_in.err.smk": "mixed wildcard/constant outputs (fan-in collision)",
    "snakemake/include.err.smk": "global `include:` directive",
    "snakemake/mixed_outputs.err.smk": "mixed wildcard/constant outputs (fan-in collision)",
    "snakemake/params.err.smk": "`params:` block",
    "snakemake/rules_output_fan_in.err.smk": "mixed wildcard/constant outputs (fan-in collision)",
    "snakemake/run_body.err.smk": "`run:` body",
    # Real-world addendum (issue #1273): out-of-subset constructs found in
    # published community workflows (nf-core/modules, nextflow-io/rnaseq-nf,
    # snakemake-workflows/rna-seq-star-deseq2), retrieved 2026-11-20.
    "nextflow/nfcore_dynamic_conda.err.nf": "dynamic conda spec referencing the nf-core per-module environment.yml",
    "nextflow/rnaseq_nf_interpolation.err.nf": "unresolved Nextflow interpolation for a bare-valued metadata field",
    "snakemake/unpack_input.err.smk": "dynamic input/output `unpack(get_fq)`",
    "snakemake/script_directive.err.smk": "Snakemake `script:` is not supported by the importer",
    "snakemake/multiext_output.err.smk": "cannot parse input/output declaration `multiext(...)`",
    # OPT-19 corpus expansion (issue #1520 OPT-19, 2026-12-06): out-of-subset
    # constructs from real nf-core module families and common Snakemake
    # structures, each reported verbatim by the real CLI (captured 2026-12-06).
    "nextflow/nfcore_star_indexed_input.err.nf": "indexed input reference `${reads[0]}` is not supported",
    "nextflow/nfcore_error_strategy_ignore.err.nf": "`errorStrategy 'ignore'` changes failure propagation in a way oxo-flow cannot express per rule",
    "nextflow/nfcore_store_dir.err.nf": "`storeDir` changes execution semantics",
    "nextflow/nfcore_params_interpolation.err.nf": "dynamic CPU expression `cpus \"${params.thread_set}\"` is not an integer literal",
    "snakemake/checkpoint.err.smk": "Snakemake checkpoints are dynamic and cannot be translated",
    "snakemake/configfile.err.smk": "`configfile:` is a global Snakemake directive that changes which rules run",
    "snakemake/per_rule_wildcard_constraints.err.smk": "per-rule Snakemake `wildcard_constraints:` is not supported by the importer",
    "snakemake/shadow.err.smk": "Snakemake `shadow:` is not supported by the importer",
    "snakemake/use_rule.err.smk": "`use rule ... from ...` is a global Snakemake directive that changes which rules run",
    "snakemake/shell_params_placeholder.err.smk": "shell references `{params.leading}`, which depends on Snakemake's runtime object model",
    "snakemake/envvars_names_only.err.smk": "names-only envvars entry — Snakemake's bare-name `envvars:` form asserts ambient existence with no value and oxo-flow has no per-rule ambient passthrough; refused by name with both remediations (#1545)",
}
