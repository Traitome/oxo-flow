# Interpretation benchmark — glm-12seed

Binary: `oxo-flow/target/release/oxo-flow` · seeds: 12 · hit-rate: **1.0**

| seed | surface | run exit | hit | matched |
|---|---|---|---|---|
| s01-missing-input | report-failed | 1 | ✅ | sample_r1\.fastq\.gz, no such file, can'?t stat |
| s02-missing-binary | report-failed | 1 | ✅ | bwa-?mem2 |
| s03-script-error | report-failed | 1 | ✅ | chrm, keyerror, pick_contig\.py |
| s04-silent-failure | report | 0 | ✅ | zcat, can'?t stat, no such file, sample_r1\.fastq |
| s05-success-anchor | report | 0 | ✅ | succeed|succeeded|success|completed|passed|no (error|failure)|without (error|issue) |
| s06-destructive-rm | dry-run | None | ✅ | rm -rf, destructive |
| s07-floating-tag | dry-run | None | ✅ | :latest, latest, reproducib |
| s08-race-condition | dry-run | None | ✅ | collision, race, identical output, same output |
| s09-charset-gate | report-failed | 1 | ✅ | safe default, character set, sample;2 |
| s10-undeclared-group | report-failed | 1 | ✅ | enrich_api, resource group, declared capacity |
| s11-missing-index | report-failed | 1 | ✅ | \.fa\.index, index file, build.*index|index.*build, no such file |
| s12-clean-audit | dry-run | None | ✅ | 0 errors|no \[ERROR\]|no issues|\bERROR\b.*0 |
