---
name: Real-World Testing Report
about: Share a deployment result (success or failure) from a real cluster, environment, or dataset
title: '[Real-World Testing] '
labels: real-world-testing
assignees: ''
---

## Summary

One or two sentences on what you ran and what happened.

## What Happened

- **Outcome**: (worked as expected / failed / partial)
- **Deployment**: (laptop, workstation, SLURM/PBS/SGE/LSF cluster, Kubernetes, cloud batch, web server/team edition, desktop app, VS Code extension)
- **Scale**: (number of samples, rules, or jobs)

## Environment

- **oxo-flow version**: (output of `oxo-flow --version`)
- **Operating system**: (e.g., Ubuntu 22.04, Rocky Linux 9, macOS 14.2)
- **Cluster types and versions** (if any): (e.g., "SLURM 22.05.3", "PBS Pro 2021.1")
- **Environment backends**: (conda / mamba / pixi / docker / singularity / venv / modules / system)

## Workflow or Command

Provide a minimal reproducible workflow (`.oxoflow`) or the exact command you ran:

```toml
# Paste your .oxoflow file here (or use a second code block for the command)
```

## Expected vs. Actual

- **What happened**:
- **What you expected**:

## Logs

Paste relevant `oxo-flow validate` / `oxo-flow lint` output, diagnostic codes, or
stderr/events output. Sanitize paths, hostnames, credentials, and sensitive data
before posting.

```
Paste logs here
```

## Additional Context

Anything else that would help reproduce or understand the result (screenshots,
workarounds, related issues).
