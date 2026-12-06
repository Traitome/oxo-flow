# Intent set v3 — held-out fixtures and deterministic method contract

Authoring task: L4 task 1 of issue #1445. Companion fixture:
[`intents-v3.json`](intents-v3.json) (SHA-256
`5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954`).

## Status

**This set has been independently audited, delta re-audited, and frozen at
the SHA-256 above; those bytes were the held-out fixture of the completed
v3 multi-model campaign.** Both audits are archived together
in `docs/superpowers/audits/data/intents-v3-audit-2026-11-30.md` (Part 1
first audit, Part 2 delta re-audit, Part 3 the 2026-12-06 freeze
reconciliation addendum recording the exact-hash lineage). The first audit
graded revision
`b46218fd…` (commit `b5b05915`): 29 SOUND, 1 AMBIGUOUS, 6 GATE-UNFAIR,
0 FLAWED, 0 DUPLICATE. The blocking A1–A7 fixes, contract-quality B1–B13
splits, and C corrections were applied at `0f12e0f9…` (commit
`96161ed6`); the delta re-audit then graded that revision 34 SOUND, 0
AMBIGUOUS, 2 GATE-UNFAIR (both fixed by the pre-approved one-token
additions `b38` and `IMPACT=HIGH` / `IMPACT eq HIGH`), 0 FLAWED, 0
DUPLICATE, and approved freeze after those additions. No provider calls
and no generated workflows were used.

The freeze was executed: the two pre-approved one-token additions were
applied at commit `524c8f7e` (merged as PR #1465, `73761f7e`), producing
exactly the SHA-256 above, and those bytes were the held-out fixture of
the v3 governed multi-model campaign (2026-12-01/02; instrument pin in
`docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md`
§2.1). The pre-registration
(`GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md`) pinned the
same full hash before campaign start. An earlier revision of this Status
said the freeze was "proposed but not yet executed" — accurate when
written at `524c8f7e`, stale after the campaign. The same frozen sentence
remains inside the fixture's own `description` field and must stay there:
editing the fixture would change its hash and void the campaign identity.
This paragraph and Part 3 of the archive supersede it. The file is now
frozen by campaign identity; any further edit voids the completed
campaign's held-out claim.

## 1. Purpose and held-out statement

v2 (`intents-v2.json`) was designed to correct the 2026-11-28 audit and is
the set the v2 campaign ran on (2026-11-29/30). v3 is the held-out set for
the L4 multi-model campaign: it is written from assay and method knowledge,
not by paraphrasing the v2 prompts, and it is published before any model
sees it.

Held-out properties, checked mechanically against v2:

- 36 intents, 12 domains, 5 easy / 14 medium / 17 hard, 3 deliberately
  vague intents — the same population shape as v2.
- No v2 intent id is reused, and no specified v3 intent has the same
  normalized `requires` recipe as any v2 intent. (Some individual
  utilities such as samtools, fastp, MultiQC and STAR necessarily recur;
  a shared utility is not a reused tool chain.)
- Every specified v3 intent uses a different principal method/tool from
  the v2 intent that occupied its domain. Examples: v2 germline used
  bcftools/GATK, v3 uses DeepVariant and FreeBayes; v2 WGBS used Bismark,
  v3 uses bwa-meth + MethylDackel + methylKit; v2 single-cell used
  STARsolo/Cell Ranger ARC, v3 uses Cell Ranger count + Scanpy and a
  Bioconductor scran/fastMNN trajectory; v2 Hi-C used pairtools/cooler,
  v3 uses Juicer; v2 long-read SV used sniffles2/Clair3, v3 uses PacBio
  HiFi + pbsv.

The three vague intents are new text and carry no tools or method steps.
They are generic by design and are excluded from tier aggregates and all
primary paired tests by the v2 reporting contract.

## 2. Composition and balance

| Domain | Intents | Easy | Medium | Hard |
| :--- | ---: | ---: | ---: | ---: |
| qc | 6 | 5 (4 specified + 1 vague) | 1 | 0 |
| rna-seq | 6 | 0 | 3 (incl. 1 vague) | 3 |
| single-cell | 2 | 0 | 0 | 2 |
| variant-calling | 8 | 0 | 4 (incl. 1 vague) | 4 |
| chip-seq | 2 | 0 | 2 | 0 |
| atac-seq | 1 | 0 | 0 | 1 |
| methylation | 1 | 0 | 0 | 1 |
| metagenomics | 4 | 0 | 2 | 2 |
| assembly | 2 | 0 | 1 | 1 |
| epigenomics | 2 | 0 | 1 | 1 |
| spatial-transcriptomics | 1 | 0 | 0 | 1 |
| long-read | 1 | 0 | 0 | 1 |
| **total** | **36** | **5** | **14** | **17** |

The per-domain counts mirror v2 exactly (qc 6, rna-seq 6, single-cell 2,
variant-calling 8, chip-seq 2, atac-seq 1, methylation 1, metagenomics 4,
assembly 2, epigenomics 2, spatial-transcriptomics 1, long-read 1), so
domain-stratified comparisons against v2 remain possible. The
within-domain tier split differs where the methods demand it, in three
domains: variant-calling has four hard / four medium (including the vague
cell) versus v2's five hard / three medium; rna-seq has three hard / three
medium (including the vague cell) versus v2's one hard / five medium; and
metagenomics has two hard / two medium versus v2's three hard / one
medium. Domain-stratified tier analyses should account for these shifts.

## 3. The method contract

`method_steps` is a per-intent list of the method requirements that the
three static gates and the named-tool fidelity check cannot see. Each step
has:

- `id` — stable, intent-scoped identifier;
- `description` — the method requirement in one sentence;
- `any_of` — literal strings a correct workflow would contain, including
  the documented alternative spellings where they exist;
- `reason` — why the method is correct for the assay as written.

Design rules applied here:

- One step per distinct method requirement: a flag, a required
  intermediate step, or a required parameter intent. Steps are not a
  restatement of the `requires` list; no step is exactly a required tool
  name (mechanical check).
- `any_of` entries are documented CLI tokens or API/subcommand names. The
  audit corrected one invented long option (Chopper is `--minlength`, not
  `--min_length`) and restored documented long forms (SICER2
  `--window_size`, `--gap_size`, `--false_discovery_rate`; Trim Galore
  `--error_rate`; FreeBayes `-C`/`-F`; samtools `-B`) and the standard
  SortMeRNA v4 SILVA database stems. Both short and documented long forms
  are listed wherever the tool documents both.
- Distinct, method-bearing flags are preferred over generic words
  (`--chimSegmentMin 12`, `--run-mode COHORT`, `--strandedness reverse`,
  `--make-unique`, `--tandem-repeats`). Some short or generic flags are
  unavoidable because that is what the tool documents; they carry a
  higher false-positive risk (full list in section 8).
- Every intent names the values of its declared method parameters in the
  prompt text (chemistry, strandedness, window/gap/FDR, model type, marker
  set, lineage, reference panel, the miRDeep2 18-nt minimum, etc.) so a
  correct pipeline is determinate from the prompt. The first authored
  revision left the miRDeep2 `-l 18` default unnamed; the audit's A1 fix
  added it. Several declared values are still tool defaults, and the
  contract requires explicit declaration of the prompt's values rather
  than a merely equivalent default invocation (section 8, explicit-default
  risk).
- Vague intents carry `"vague": true`, an empty `requires`, and an empty
  `method_steps` list (zero steps). The key stays present so a shape
  validator that runs before the vague branch does not fail on a missing
  field; a non-empty, shape-valid step list on a vague cell is a fixture
  error and the judge must reject it.

The contract is a text-presence check, not a scientific judge. It says the
artifact contains the declared method strings somewhere, under
boundary-aware case/separator-flexible matching; it does not prove the
flags are attached to the right rule, that the command executes, or that
the output is biologically correct.

## 4. Per-intent method rationale

### QC (6)

**qc-trimmomatic-pe (easy).** `ILLUMINACLIP:TruSeq3-PE.fa:2:30:10` uses
the kit-specific TruSeq3 paired-end adapter file with the documented
seed/mismatch/palindrome settings; `SLIDINGWINDOW:4:20` removes the
low-quality read tail once a 4-base window falls below Q20; `MINLEN:36`
drops reads too short to map reliably. Citations: Trimmomatic manual;
Bolger et al. 2014.

**qc-bbduk-phix (easy).** `ktrim=r` trims adapter k-mers from the 3' side
where read-through occurs; `qtrim=rl` selects both ends for quality
trimming and `trimq=10` sets the Q10 cutoff (separate steps after the
audit, so neither the end selection nor the threshold can satisfy the
other); `minlen=36` drops short trimmed reads; the PhiX174 reference
removes the spike-in that adapter trimming cannot. Citations: BBDuk/BBMap
guide (Bushnell).

**qc-trim-galore-pe (easy).** `--paired` keeps mates synchronized and
enables overlap-based adapter detection; `--quality 20` and `--length 20`
implement the declared quality and length floors; `-e 0.1` /
`--error_rate 0.1` are the documented short and long spellings of the
maximum adapter-match error rate. Citations: Trim Galore documentation
(Babraham Bioinformatics).

**qc-chopper-nanostat (easy).** `-q 10` and `-l 1000` /
`--minlength 1000` are Chopper's mean-quality and minimum-length filters
for ONT reads (the documented long form is `--minlength`, not the
`--min_length` spelling of the first revision); NanoStat computes the
read-length/quality statistics. Citations: Chopper documentation
(De Coster and Rademakers 2023); NanoStat/NanoPack (De Coster et al.
2018).

**qc-sortmerna-rrna (medium).** The SILVA 138 database defines which reads
are rRNA; the step accepts a `silva-138`/`silva_138` path token or the
standard SortMeRNA v4 database stems (`silva-bac-16s-id90`,
`silva-arc-16s-id95`, `silva-euk-18s-id95`, `silva-euk-28s-id98`,
`silva-bac-23s-id98`, `silva-arc-23s-id98`), which is how a correct
workflow normally names the reference; `--other` writes the non-rRNA reads
that continue downstream; `--fastx` writes usable sequence output rather
than a read-ID list. Citations: SortMeRNA (Kopylova et al. 2012) and v4
docs; SILVA (Quast et al. 2013); MultiQC (Ewels et al. 2016).

**vague-qc-basic (easy, vague).** Deliberately under-specified; no
method contract by design.

### RNA-seq (6)

**rnaseq-kallisto (medium).** `--make-unique` collapses transcript
sequences that are identical so reads are not double-counted across
duplicate entries; `-b 100` (bootstrap samples) is required for variance
estimation downstream; `--rf-stranded` matches dUTP libraries, whose
first read is antisense to the transcript. Citations: Kallisto (Bray et
al. 2016) and command documentation.

**rnaseq-rsem-star (medium).** STAR's `--quantMode TranscriptomeSAM` is
the transcriptome-coordinate BAM RSEM consumes; `--estimate-rspd` models
the empirical fragment-start distribution; `--strandedness reverse`
matches dUTP libraries. Citations: RSEM (Li and Dewey 2011) and docs;
STAR (Dobin et al. 2013).

**rnaseq-rmats-splicing (hard).** `-t paired` selects the paired-end
fragment model; `--libType fr-unstranded` makes the strand assumption
explicit for the declared unstranded library; `--variable-read-length`
prevents fixed-length truncation across libraries; STAR's
`--outSAMtype BAM SortedByCoordinate` produces the coordinate-sorted BAM
rMATS requires. Citations: rMATS (Shen et al. 2014) and rMATS-turbo docs;
STAR (Dobin et al. 2013); samtools (Li et al. 2009).

**rnaseq-star-fusion (hard).** `--chimSegmentMin 12` enables chimeric
output with the CTAT-recommended minimum segment length;
`--chimJunctionOverhangMin 8` sets junction specificity; STAR-Fusion
requires the matching CTAT genome resource library (`--genome_lib_dir` /
`ctat_genome_lib`), not just a STAR index. Citations: STAR-Fusion (Haas
et al. 2019) and CTAT documentation; STAR (Dobin et al. 2013).

**rnaseq-smallrna-mirdeep2 (hard).** `-k TGGAATTCTCGGGTGCCAAGG` clips the
declared 3' small-RNA adapter before mapping; `-l 18` discards adapter
dimers and degradation products below miRNA length, and the A1 audit fix
now names this 18-nt minimum in the prompt (mapper.pl defaults to it, so
the prompt must state it for the step to be fair); `mapper.pl` performs
the collapse and Bowtie genome mapping that produces the ARF file
miRDeep2 scores. Citations: miRDeep2 (Friedländer et al. 2012); Bowtie
(Langmead et al. 2009).

**vague-rnaseq-de (medium, vague).** Deliberately under-specified; no
method contract by design.

### Single-cell (2)

**scrna-cellranger-scanpy (hard).** `--expect-cells 5000` calibrates Cell
Ranger's cell calling; `--chemistry=SC3Pv3` pins the 3' v3 barcode/UMI
geometry; Scanpy's `qc_vars` parameter (on `calculate_qc_metrics`)
produces per-cell mitochondrial fractions (read-level FastQC cannot, and
after the audit the bare function name is not an accepted alternative);
`target_sum=1e4` normalizes library size; `n_top_genes=2000` implements
the declared 2,000-gene highly-variable-gene cutoff (the bare function
name is not accepted); Leiden partitions the neighbor graph. Citations:
10x Cell Ranger documentation; Scanpy (Wolf et al. 2018); Leiden (Traag
et al. 2019).

**scrna-fastmnn-integration (hard).** scater's `addPerCellQC` /
`perCellQCMetrics` produce per-cell library-size metrics, and the
mitochondrial gene set must be declared (an `MT-` prefix or a named mito
set) for per-cell mitochondrial fractions; scran's `quickCluster` and
`computeSumFactors` are separate steps (cluster, then pooled size
factors), avoiding naive library-size bias in heterogeneous populations;
scDblFinder removes doublets per sample (tool-level requirement, covered
by fidelity); batchelor's `fastMNN` corrects batch effects in a shared
gene space (the earlier "shared highly-variable-gene space" wording was an
overclaim: HVG selection is not in the prompt and is not required);
`buildSNNGraph` + `cluster_louvain` implement the declared graph
partition. Citations: scater (McCarthy et al. 2017); scran (Lun et al.
2016); scDblFinder (Germain et al. 2021); fastMNN (Haghverdi et al.
2018); igraph Louvain (Blondel et al. 2008; Csárdi and Nepusz 2006).

### Variant-calling (8)

**vc-deepvariant-wgs (hard).** `fixmate` writes the mate-score tags
`markdup` needs; `markdup` must run before calling because PCR duplicates
inflate alternate support; `--model_type=WGS` selects the assay-specific
DeepVariant model; `bcftools view -f PASS` (or `--apply-filters PASS`)
keeps only PASS records. Citations: DeepVariant (Poplin et al. 2018) and
docs; samtools markdup docs; bcftools (Danecek et al. 2021).

**vc-freebayes-germline (medium).** `--min-alternate-count 2` / `-C 2`
requires two independent alternate observations; `--min-alternate-fraction
0.2` / `-F 0.2` imposes the declared 20% VAF floor (the audit restored the
documented short forms); `bcftools norm` with `-m -any` splits
multiallelic records so downstream tools can consume them. (`-p 2` is
FreeBayes' documented default diploid model and is named in the prompt
but is not a separate step.) Citations: FreeBayes (Garrison and Marth
2012) and manual; bcftools (Danecek et al. 2021).

**vc-varscan2-somatic (medium).** mpileup `--no-BAQ` / `-B` preserves the
raw base qualities VarScan2's model expects; the normal pileup is passed
before the tumor pileup as VarScan's documented argument order;
`--min-var-freq 0.10` and `--strand-filter 1` set the declared VAF floor
and strand-bias filter; `processSomatic` separates Somatic/Germline/LOH
and marks high-confidence calls. Citations: VarScan2 (Koboldt et al.
2012) and manual; samtools mpileup docs.

**vc-vep-annotation (medium).** `--assembly GRCh38` pins the cache to the
input assembly; `--sift b` and `--polyphen b` emit the declared
deleteriousness predictions; the `IMPACT is HIGH` filter expression (used
with `filter_vep`; the documented equality-operator forms `IMPACT=HIGH`,
`IMPACT = HIGH`, and `IMPACT eq HIGH` are accepted) retains only the
declared impact class. After the audit, the bare `filter_vep` token alone
is not accepted, because it can filter on anything. Citations: Ensembl VEP
(McLaren et al. 2016) and filter_vep documentation.

**vc-gatk-gcnv (hard).** `PreprocessIntervals` defines the read-count
bins; `--run-mode COHORT` shares a copy-number model across the cohort
(the CASE mode fits each sample independently);
`PostprocessGermlineCNVCalls` converts ploidy-space segments into
genotyped VCF records. Citations: GATK germline CNV Best Practices
documentation; GATK (McKenna et al. 2010).

**vc-shapeit-whatshap-phasing (hard).** `phase_common` is SHAPEIT5's
common-variant mode; `--map` supplies a recombination map and
`GRCh38`/`hg38`/`b38` names the matching assembly build (SHAPEIT5's
canonical maps are distributed as `*.b38.gmap.gz`; the split makes the
declared build token present in the artifact — this is text presence, not
a tie to the `--map` argument); WhatsHap's `--tag HP` writes the phase
tag and `--reference` supplies the FASTA needed for read-backed phasing.
Citations: SHAPEIT5 (Hofmeister et al. 2023); WhatsHap (Patterson et al.
2015).

**vc-glimpse2-imputation (hard).** `GLIMPSE2_chunk` bounds memory and
parallelizes the genome; `--reference` supplies the reference panel and
`1000 genomes` / `1000g` / `1kg` names the declared 1000 Genomes panel
(split after the audit so a generic `--reference` cannot stand for the
declared panel); `GLIMPSE2_ligate` joins chunk BCFs into a genome-wide
callset. Citations: GLIMPSE2 (Rubinacci et al. 2023) and documentation.

**vague-variant-exome (medium, vague).** Deliberately under-specified; no
method contract by design.

### ChIP-seq (2)

**chipseq-sicer2-broad (medium).** `bamtobed` converts the
duplicate-marked BAM into the BED intervals SICER2 consumes; `-w 200` /
`--window_size 200` sets the broad-domain smoothing window; `-g 600` /
`--gap_size 600` lets a domain span weak-signal gaps; `-fdr 0.01` /
`--false_discovery_rate 0.01` applies the declared per-window FDR (the
audit restored the long forms); samtools `markdup` removes PCR duplicates
before peak calling. The audit notes that `fixmate`/name-sort precede
`markdup` as plumbing the prompt does not name and layer (d) does not
test. Citations: SICER2 (Zang et al. 2009) and SICER2 documentation;
bedtools (Quinlan and Hall 2010); samtools (Li et al. 2009).

**chipseq-diffbind (medium).** `dba.count` builds the consensus peakset
and counts the same intervals in every sample; `DBA_DESEQ2` /
`method=DBA_DESEQ2` selects DiffBind's DESeq2 analysis, which applies
DESeq2 normalization by default (the normalization constant itself is
`DBA_NORM_DESEQ2`; the earlier wording conflated the two); `dba.contrast`
declares the condition comparison before testing. Citations: DiffBind
(Ross-Innes et al. 2012) and DiffBind documentation (Stark lab); DESeq2
(Love et al. 2014).

### ATAC-seq (1)

**atac-genrich (hard).** `--very-sensitive` and `-X 2000` implement the
sensitive, nucleosome-spanning alignment the assay needs; Genrich `-j`
activates its ATAC-signal model; `-e chrM` removes the mitochondrial
reads that dominate ATAC libraries; deepTools `bamCoverage` plus
`computeMatrix reference-point` produce the standard TSS enrichment
profile (the step accepts the `reference-point` subcommand token because
`--referencePoint` defaults to TSS, and the explicit
`--referencePoint TSS` spelling when the default is made explicit).
Citations: Genrich documentation (Gaspar); bowtie2 (Langmead and Salzberg
2012); deepTools (Ramírez et al. 2016); fastp (Chen et al. 2018).

### Methylation (1)

**meth-bwameth-methylkit (hard).** bwa-meth performs
bisulfite-conversion-aware alignment (plain bwa-mem is not
conversion-aware, hence the narrow `bwa` guard with the documented
`bwa-meth` compound exception); `--minDepth 10` excludes unstable
low-coverage CpGs; `--maxVariantFrac 0.5` excludes SNP/mismapping sites;
`filterByCoverage` enforces per-sample coverage before testing;
`calculateDiffMeth` runs methylKit's overdispersed logistic model; and
`difference=25` plus `qvalue=0.01` are separate steps implementing the
declared getMethylDiff thresholds (after the audit, the bare
`getMethylDiff` token alone is not accepted because it passes with any
thresholds). The intent is explicit that the differential unit is a
differentially methylated cytosine (DMC), not an unaggregated "region".
Citations: bwa-meth (Pedersen et al. 2014); MethylDackel documentation
(Ryan); methylKit (Akalin et al. 2012); Trim Galore docs; samtools (Li et
al. 2009).

### Metagenomics (4)

**mgn-mothur-16s (medium).** `make.contigs` assembles the overlapping
MiSeq pair before length screening; `align.seqs` performs the alignment
and `silva` names the reference (split after the audit, so a Greengenes
alignment cannot satisfy the declared SILVA choice); `chimera.vsearch`
removes PCR chimeras with vsearch; `classify.seqs` performs the
classification and `rdp`/`trainset` names the RDP training set (split
after the audit, so a SILVA taxonomy cannot satisfy the declared RDP
choice). Citations: mothur MiSeq SOP (Kozich et al. 2013) and mothur
documentation; vsearch (Rognes et al. 2016).

**mgn-centrifuge-profiling (hard).** `--report-file` writes the compact
aggregated taxonomic report (the raw assignment file alone is not an
abundance profile); `centrifuge-kreport` converts assignments into a
Kraken-style hierarchical report used for abundance presentation
(parsing by MultiQC is a presentation detail, not a checked method).
Citations: Centrifuge (Kim et al. 2016) and documentation; MultiQC (Ewels
et al. 2016).

**mgn-maxbin2-mags (hard).** `-min_contig_length 1000` avoids
marker-poor short contigs; `-markerset 107` selects the bacterial marker
set (the archaeal set is 40); CheckM `lineage_wf` places each bin on the
reference tree before reporting completeness and contamination. MaxBin2's
required per-sample coverage-depth summary
(`jgi_summarize_bam_contig_depths`) is implicit plumbing not named in the
prompt and not tested by layer (d). Citations: MaxBin2 (Wu et al. 2016)
and README; CheckM (Parks et al. 2015); MEGAHIT (Li et al. 2015);
bowtie2 (Langmead and Salzberg 2012).

**mgn-amrfinderplus (medium).** `--plus` includes the additional
stress/virulence genes beyond the core AMR families; `-O Escherichia`
enables point-mutation detection against the organism-specific reference.
Citations: AMRFinderPlus (Feldgarden et al. 2021) and NCBI documentation;
Unicycler (Wick et al. 2017).

### Assembly (2)

**assembly-unicycler (medium).** `--mode normal` is Unicycler's balanced
short-read mode (bold is more aggressive, conservative more fragmented);
BUSCO `-m genome` uses the genome HMM search; `bacteria_odb10` matches a
bacterial isolate. Citations: Unicycler (Wick et al. 2017); BUSCO (Manni
et al. 2021); QUAST (Gurevich et al. 2013).

**assembly-hifiasm-hic (hard).** `--h1` and `--h2` are separate steps
after the audit, so both Hi-C mates are checked (one file alone is not
valid hifiasm phasing input); `calcuts` derives purge_dups coverage
cutoffs from the read-depth histogram; `eukaryota_odb10` is the matching
BUSCO lineage for a eukaryotic genome. Citations: hifiasm (Cheng et al.
2021); purge_dups (Guan et al. 2020); BUSCO (Manni et al. 2021); QUAST
(Gurevich et al. 2013).

### Epigenomics (2)

**epi-juicer-hic (hard).** `-s HindIII` declares the restriction enzyme
that defines valid ligation junctions; a chromosome-sizes file
(`chrom.sizes`) defines the matrix dimensions required for .hic output.
Juicer's `-y` restriction-site file and `-z` reference are implicit
plumbing the prompt does not name and layer (d) does not test. Citations:
Juicer (Durand et al. 2016) and Juicer documentation.

**epi-tobias-footprinting (medium).** `ATACorrect` removes the Tn5
insertion bias that distorts footprint depth; `FootprintScores` computes
per-position scores from the corrected signal; `BINDetect` implements the
differential motif-binding test; JASPAR PWMs define the motif instances.
Citations: TOBIAS (Bentsen et al. 2020) and documentation; JASPAR
(Castro-Mondragon et al. 2022).

### Spatial transcriptomics (1)

**spatial-baysor-squidpy (hard).** Baysor's `-s 3` scale matches the
declared 3 um imaging/cell scale and `-m 10` removes molecule-poor
spurious cells; Squidpy `spatial_neighbors` builds the graph every
neighborhood statistic needs, and `spatial_autocorr` with Moran's I is
the declared spatial-autocorrelation test. Citations: Baysor (Petukhov
et al. 2022); Squidpy (Palla et al. 2022).

### Long-read (1)

**longread-pbsv-hifi (hard).** minimap2's `-ax map-hifi` preset tunes
alignment for HiFi accuracy (map-ont/map-pb are different read types);
pbsv `discover --tandem-repeats` separates repeat-mediated SV signatures
from paralogous mismapping; `pbsv call` is the second stage that emits
the VCF. Citations: minimap2 (Li 2018); pbsv documentation (PacBio);
samtools (Li et al. 2009).

## 5. Vague intents carry no method_steps

The three deliberately vague intents carry an empty `method_steps` list
(zero steps):

- `vague-qc-basic` (easy, qc)
- `vague-rnaseq-de` (medium, rna-seq)
- `vague-variant-exome` (medium, variant-calling)

The key remains present because the judge validates `method_steps` before
its vague branch: an empty list is the shape-correct representation of
"no method steps", while a non-empty, shape-valid list on a vague cell is
a fixture error the judge must reject, consistent with vague intents being
unable to carry `requires` or `forbids`. Every specified intent has at
least two steps (range 2-7; 125 steps total after the audit's B splits),
and no specified intent was left empty: where a required tool has no
invisible method requirement beyond its own name, it is covered by the
fidelity layer instead of being duplicated as a step. The notable case is
`scDblFinder` in
`scrna-fastmnn-integration`: the tool requirement itself is the method,
and no separate flag is defensible, so it is required but not re-encoded
as a step. The same applies to assemblies/stats tools such as QUAST and
MultiQC, and to alignment utilities in intents where the alignment is not
the method under test.

## 6. How v3 avoids the v2 audit findings

- **FLAWED.** No bisulfite intent uses plain bwa-mem. The WGBS intent is
  explicitly bwa-meth + MethylDackel, and declares the narrow `forbids:
  ["bwa"]` guard that protects the legitimate `bwa-meth`/`bwameth.py`
  spellings; no other intent declares speculative prohibitions.
- **AMBIGUOUS.** Every specified intent names the chemistry, library
  type, strandedness, cutoffs, model type, marker set, lineage, window/
  gap/FDR, panel or other parameter that determines the method. Where a
  tool has no method-bearing parameter (a single command such as
  `scDblFinder`), the tool itself is the determinate choice. The audit's
  one AMBIGUOUS finding (miRDeep2's undocumented `-l 18` default) is
  fixed by naming the 18-nt minimum in the prompt.
- **GATE-UNFAIR.** Every `requires` entry is named in its intent text
  under the same boundary-aware, case/separator-flexible matcher used for
  fidelity (mechanically checked). Package-vs-executable spellings are
  declared deliberately: `trim-galore` (package) for the `trim_galore`
  executable, `bwameth` for `bwa-meth`/`bwameth.py`, `amrfinder` for the
  AMRFinderPlus executable (the product name alone would not match the
  executable token), and `juicer` for `juicer.sh`. The audit's six
  method-step spelling-completeness defects (Trim Galore `--error_rate`,
  Chopper's documented `--minlength`, the SortMeRNA SILVA database stems,
  FreeBayes `-C`/`-F`, samtools `-B`, SICER2's documented long forms) are
  fixed in this revision.
- **DUPLICATE.** No two specified intents share a normalized `requires`
  recipe, and no v3 recipe equals a v2 recipe. The closest-looking cases
  are distinguished in the prompt and in method steps: the three QC
  trimming intents use different trimmers and mechanisms
  (Trimmomatic/BBDuk/Trim Galore); the two germline callers use different
  statistical models and filter contracts (DeepVariant/FreeBayes); the
  two RNA-seq quantifiers are pseudoalignment (Kallisto) versus
  alignment-based EM (RSEM); and the two ChIP-seq intents test peak
  calling (SICER2) versus differential binding (DiffBind).
- **CONTRACT (post-audit).** The audit's B1-B13 findings were coupled or
  trivially satisfiable alternatives (for example `qtrim=rl` without
  `trimq=10`, bare `filter_vep` without the HIGH-impact expression, and
  `--h1` OR `--h2` for a step declaring both Hi-C mates). Each affected
  step is now split into separate parameter steps or tightened to the
  declared parameter; section 8 records the remaining presence-only
  limits. The delta re-audit passed these fixes after two pre-approved
  one-token additions (`b38` for the SHAPEIT5 build token and the VEP
  `=`/`eq` operator forms).

## 7. Requires spellings used by v3

The parallel schema task needs these v3 `requires` spellings (sorted union
of 61; many are already canonical in v2):
`amrfinder`, `batchelor`, `baysor`, `bbduk`, `bcftools`, `bedtools`,
`bowtie`, `bowtie2`, `busco`, `bwa`, `bwameth`, `cellranger`,
`centrifuge`, `checkm`, `chopper`, `deeptools`, `deepvariant`, `diffbind`,
`fastp`, `fastqc`, `freebayes`, `gatk`, `genrich`, `glimpse2`, `hifiasm`,
`juicer`, `kallisto`, `macs3`, `maxbin2`, `megahit`, `methyldackel`,
`methylkit`, `minimap2`, `mirdeep2`, `mothur`, `multiqc`, `nanostat`,
`pbsv`, `purge_dups`, `quast`, `rmats`, `rsem`, `samtools`, `scanpy`,
`scater`, `scdblfinder`, `scran`, `shapeit5`, `sicer2`, `sortmerna`,
`squidpy`, `star`, `star-fusion`, `tobias`, `trim-galore`,
`trimmomatic`, `unicycler`, `varscan`, `vep`, `vsearch`, `whatshap`.

Spelling intent: the requirement is the executable/product token a
correct workflow will contain. `trim-galore`, `juicer`, `rmats`, and
`star-fusion` already match via the harness's separator flexibility
(`trim_galore`, `juicer.sh`, `rMATS-turbo`, `STAR-Fusion`). The audit's D2
finding was valid at audit time: the four alias families `bwameth` →
`bwa-meth`, `cellranger` → `cell ranger`, `sicer2` → `sicer`, and
`maxbin2` → `run_maxbin` / `run_maxbin.pl` (the separator-flexible matcher
then handles the `run_MaxBin.pl` spelling) were then unimplemented, so the
fidelity layer would have false-negatived correct artifacts that use the
alternative spelling.

**The D2 finding is now closed.** The aliases are implemented in
`eval/frontier/run_eval.py` `TOOL_ALIASES` (the registry documented in
[`README.md`](README.md)), together with the one-directional
`cellranger-arc` exclusion (`REQUIRE_COMPOUND_SUFFIXES`; the ARC product is
a distinct multiome assay) and the documented `bwa`/`bwa-meth` compound
exception (`FORBID_COMPOUND_SUFFIXES`; the bisulfite aligner is not the BWA
aligner the guard forbids). The existing `deeptools`/`bamCoverage` alias is
retained so a workflow that names only `bamCoverage` still satisfies
`deeptools`. The `amrfinder` requirement intentionally names the executable
token because the product name `AMRFinderPlus` alone does not match it.
Covered by
`test_run_eval_method_steps.py::test_correct_spellings_satisfy_each_alias`,
`::test_wrong_or_compound_tokens_do_not_satisfy_an_alias`,
`::test_cellranger_arc_requirement_still_accepts_the_arc_product`,
`::test_bwa_guard_keeps_the_bwameth_compound_exception`, and
`::test_aliases_canonicalize_to_the_v3_tool`, plus the provider-free
`wgbs_bwameth_methyldackel` negative control.

## 8. Known residuals and limits

- **Text presence is not execution.** A comment, an `echo`, or a dead
  branch can satisfy any `any_of`; a flag can be present in the wrong
  rule. The contract is deliberately cheap and deterministic and inherits
  the fidelity layer's known blind spots.
- **Short/generic flags and bare API/command names.** The documented but
  incidental-risk tokens include `-j` (Genrich), `-X 2000` (bowtie2),
  `-f PASS` (bcftools), `--map` (SHAPEIT5), `--reference` (WhatsHap,
  GLIMPSE2), `-q 10`, `-l 1000`, `-l 18`, `-w 200`, `-g 600`,
  `-fdr 0.01`, `-s 3`, `-m 10`, `-m genome`, `-b 100`, `-t paired`,
  `-e 0.1`, `-O Escherichia`, `-B`, `-C 2`, `-F 0.2`, `--plus`,
  `--mode normal`, `--h1`, `--h2`, `--min_contig_length`, `-markerset`,
  `chrom.sizes`, `--report-file`, `--tag HP`, `-e chrM`, and
  `-k TGGAATTCTCGGGTGCCAAGG`. Bare command/function names still used as
  step evidence include `align.seqs`, `classify.seqs`, `quickCluster`,
  `make.contigs`, `chimera.vsearch`, `mapper.pl`, `spatial_neighbors`,
  `dba.count`, `ATACorrect`, `GLIMPSE2_chunk`, `GLIMPSE2_ligate`,
  `PreprocessIntervals`, `PostprocessGermlineCNVCalls`, `phase_common`,
  `calcuts`, `lineage_wf`, `bamtobed`, `markdup`, and `fixmate`. The
  audit's B fixes removed the bare `calculate_qc_metrics`,
  `highly_variable_genes`, `filter_vep`, and `getMethylDiff` alternatives
  because a bare call could not test its declared parameter. A future
  judge could tighten these with invocation-aware matching; this fixture
  does not claim that.
- **`any_of` is an alternative set.** A step passes when any listed
  spelling appears; for steps whose requirement has two coupled
  components, the components are split into separate steps (for example
  the SNN graph and Louvain partition in `scrna-fastmnn-integration`, the
  two Hi-C mates in `assembly-hifiasm-hic`, and the difference/q-value
  thresholds in `meth-bwameth-methylkit`). Where a single parameter has
  two spellings (`--min-var-freq 0.10` / `0.1`), the alternatives are
  equivalent.
- **Explicit-default steps.** Several steps require explicit declaration
  of a value the tool defaults to, so a correct pipeline that relies on
  the default can fail layer (d): rMATS `-t paired` and
  `--libType fr-unstranded`; Unicycler `--mode normal`; BUSCO
  `-m genome`; MaxBin2 `-markerset 107` and `-min_contig_length 1000`;
  MethylDackel `--minDepth 10`; SICER2 `-w 200 -g 600 -fdr 0.01`; Trim
  Galore `--quality 20` / `--length 20`; FreeBayes `--min-alternate-count
  2`; VarScan `--strand-filter 1`; GATK `--run-mode COHORT`; VEP
  `--assembly GRCh38` / `--sift b` / `--polyphen b`; deepTools
  `--referencePoint TSS` (mitigated by accepting the `reference-point`
  subcommand token); Baysor `-m 10`; and miRDeep2 `-l 18` (now named in
  the prompt after A1). The contract requires explicit declaration of the
  prompt's values, not a merely equivalent default invocation; this must
  be stated in the pre-registration.
- **Flag spellings are documentation-bound.** Only documented CLI forms
  are listed. The first revision invented Chopper's `--min_length` and
  omitted documented long forms; the audit corrected these (Chopper
  `--minlength`, SICER2 `--window_size`/`--gap_size`/
  `--false_discovery_rate`, Trim Galore `--error_rate`, FreeBayes
  `-C`/`-F`, samtools `-B`, and the SortMeRNA SILVA stems). MaxBin2's
  double-dash forms are accepted by Perl `Getopt::Long` even though its
  README shows the single-dash forms.
- **`forbids` is fail-closed over the whole artifact.** The WGBS guard
  scans the entire text, so a correct bwa-meth workflow whose comments
  say "plain bwa" or "bwa-mem" fails; only `meth-bwameth-methylkit`
  declares a guard, and the documented compound exception protects the
  `bwa-meth`/`bwa meth`/`bwameth.py` spellings themselves.
- **Plumbing omissions.** The prompts are not fully self-contained:
  MaxBin2's coverage-depth summary (`jgi_summarize_bam_contig_depths`),
  Juicer's `-y` site file and `-z` reference, samtools `fixmate` before
  `markdup` in the SICER2 chain, FastQC/MultiQC placement, the
  Baysor→Squidpy AnnData glue, and GATK/SHAPEIT cohort sizes are implicit
  expert knowledge not named in the prompts and not gate-checked. Layer
  (d) does not test execution.
- **Domain/tier labels are stratification labels.** `mgn-amrfinderplus`
  is a bacterial isolate rather than metagenomics, and
  `mgn-centrifuge-profiling` at hard is generous; the labels are retained
  for v2 domain/tier parity, not as scientific classifications.
- **Audited, delta re-audited, frozen, campaign-used.** Both audits are
  archived at
  `docs/superpowers/audits/data/intents-v3-audit-2026-11-30.md`
  (Part 1 first audit, Part 2 delta re-audit, Part 3 the 2026-12-06
  freeze reconciliation addendum). The first audit graded
  `b46218fd…` (29 SOUND, 1 AMBIGUOUS, 6 GATE-UNFAIR, 0 FLAWED, 0
  DUPLICATE); the delta re-audit graded `0f12e0f9…` (34 SOUND, 0
  AMBIGUOUS, 2 GATE-UNFAIR, 0 FLAWED, 0 DUPLICATE) and approved freeze
  after the two pre-approved one-token additions. The additions were
  applied at commit `524c8f7e` and the result hashes to
  `5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954`;
  those bytes were frozen and used as the held-out fixture of the v3
  campaign (2026-12-01/02; Part 3 records the exact-hash lineage).
- **Process rule (issue #1520 OPT-15).** A fixture's recorded hash must
  match a committed audit record for that exact hash before a campaign
  starts. Indirect lineage — an audit that pre-approves edits whose
  result is only hashed later, with no committed record naming the final
  hash — leaves the campaign bytes audited by inference; close the delta
  with a committed post-fix record naming the final hash first.
- **Held-out status is time-sensitive.** Publishing this fixture exposes
  it; any model or human that reads it before generation makes it no
  longer held out. A real held-out campaign must freeze the file and
  prevent pre-campaign inspection by the model under test.

## 9. References

Tool documentation and method sources cited above (short form):

- Akalin et al. 2012, methylKit, Genome Biology.
- Bentsen et al. 2020, TOBIAS, Nature Communications.
- Blondel et al. 2008, Louvain, Journal of Statistical Mechanics.
- Bolger et al. 2014, Trimmomatic, Bioinformatics.
- Bray et al. 2016, Kallisto, Nature Biotechnology.
- Castro-Mondragon et al. 2022, JASPAR 2022, Nucleic Acids Research.
- Chen et al. 2018, fastp, Bioinformatics.
- Cheng et al. 2021, hifiasm, Nature Methods.
- Csárdi and Nepusz 2006, igraph, InterJournal Complex Systems.
- Danecek et al. 2021, bcftools, GigaScience.
- De Coster et al. 2018, NanoPack/NanoStat, Bioinformatics.
- De Coster and Rademakers 2023, Chopper, Bioinformatics.
- Dobin et al. 2013, STAR, Bioinformatics.
- Durand et al. 2016, Juicer, Cell Systems.
- Ewels et al. 2016, MultiQC, Bioinformatics.
- Feldgarden et al. 2021, AMRFinderPlus, Scientific Reports.
- Friedländer et al. 2012, miRDeep2, Nucleic Acids Research.
- Garrison and Marth 2012, FreeBayes, arXiv:1207.3907.
- Germain et al. 2021, scDblFinder, F1000Research.
- Guan et al. 2020, purge_dups, Bioinformatics.
- Gurevich et al. 2013, QUAST, Bioinformatics.
- Haas et al. 2019, STAR-Fusion, Genome Biology.
- Haghverdi et al. 2018, fastMNN, Nature Biotechnology.
- Hofmeister et al. 2023, SHAPEIT5, Nature Genetics.
- Kim et al. 2016, Centrifuge, Genome Research.
- Koboldt et al. 2012, VarScan2, Genome Research.
- Kopylova et al. 2012, SortMeRNA, Bioinformatics.
- Kozich et al. 2013, mothur MiSeq SOP, Applied and Environmental Microbiology.
- Langmead et al. 2009, Bowtie, Genome Biology.
- Langmead and Salzberg 2012, Bowtie 2, Nature Methods.
- Li 2018, minimap2, Bioinformatics.
- Li and Dewey 2011, RSEM, BMC Bioinformatics.
- Li et al. 2009, samtools, Bioinformatics.
- Li et al. 2015, MEGAHIT, Bioinformatics.
- Love et al. 2014, DESeq2, Genome Biology.
- Lun et al. 2016, scran, Genome Biology.
- Manni et al. 2021, BUSCO, Molecular Biology and Evolution.
- McCarthy et al. 2017, scater, Bioinformatics.
- McKenna et al. 2010, GATK, Genome Research.
- McLaren et al. 2016, Ensembl VEP, Genome Biology.
- Palla et al. 2022, Squidpy, Nature Methods.
- Parks et al. 2015, CheckM, Genome Research.
- Patterson et al. 2015, WhatsHap, Nature Biotechnology.
- Pedersen et al. 2014, bwa-meth, arXiv:1401.1129.
- Petukhov et al. 2022, Baysor, Nature Biotechnology.
- Poplin et al. 2018, DeepVariant, Nature Biotechnology.
- Quinlan and Hall 2010, bedtools, Bioinformatics.
- Quast et al. 2013, SILVA, Nucleic Acids Research.
- Ramírez et al. 2016, deepTools, Nucleic Acids Research.
- Rognes et al. 2016, vsearch, PeerJ.
- Ross-Innes et al. 2012, DiffBind, Nature.
- Rubinacci et al. 2023, GLIMPSE2, Nature Genetics.
- Shen et al. 2014, rMATS, PNAS.
- Traag et al. 2019, Leiden, Scientific Reports.
- Wick et al. 2017, Unicycler, PLoS Computational Biology.
- Wolf et al. 2018, Scanpy, Genome Biology.
- Wu et al. 2016, MaxBin 2.0, Bioinformatics.
- Zang et al. 2009, SICER, Bioinformatics.
- 10x Genomics Cell Ranger documentation; Babraham Trim Galore
  documentation; BBMap/BBDuk guide; CheckM, DiffBind, GATK, GLIMPSE2,
  Genrich, Juicer, MaxBin2, MethylDackel, mothur, pbsv, RSEM, SICER2,
  SortMeRNA, STAR, STAR-Fusion/CTAT and TOBIAS command documentation.
