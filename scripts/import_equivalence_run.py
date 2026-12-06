#!/usr/bin/env python3
# Corpus runner for scripts/import-equivalence.sh.
#
# Optional `--json PATH` writes the machine-readable declared-equivalence
# summary the claims gate reads (counts + command/commit/binary SHA-256).
import hashlib, importlib.util, json, os, platform, subprocess, sys, tomllib
from datetime import datetime, timezone

ROOT, BIN, TMP = sys.argv[1], sys.argv[2], sys.argv[3]
JSON_OUT = None
STRICT = False
rest = sys.argv[4:]
while rest:
    arg = rest.pop(0)
    if arg == '--json' and rest:
        JSON_OUT = rest.pop(0)
    elif arg == '--strict':
        STRICT = True
    else:
        print('unknown argument: %s' % arg, file=sys.stderr)
        sys.exit(2)
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location(
    'expect', os.path.join(HERE, 'import_equivalence_expectations.py'))
expect = importlib.util.module_from_spec(spec)
spec.loader.exec_module(expect)

FIX = os.path.join(ROOT, 'tests', 'fixtures', 'import')
cases = []
for sub in ('nextflow', 'snakemake'):
    d = os.path.join(FIX, sub)
    for name in sorted(os.listdir(d)):
        cases.append(sub + '/' + name)


def neutral_path(path, root):
    """Relative-to-repo spelling where possible, never a host-absolute path.

    Both sides are realpath-resolved first: on macOS /tmp is a symlink to
    /private/tmp, so a logical repo root and Python's physical cwd would
    otherwise disagree and turn every relative path into a `..` escape.
    """
    try:
        rel = os.path.relpath(os.path.realpath(path), os.path.realpath(root))
    except ValueError:
        return os.path.basename(path)
    return rel if not rel.startswith('..') else os.path.basename(path)


def git_worktree_state(root, json_out):
    """(tracked_dirty, untracked_count) excluding the summary being written.

    Returns (None, None) outside a git worktree. Untracked files are counted
    individually so a fixture added but not committed is visible in the
    recorded provenance rather than silently absent.
    """
    tracked = subprocess.run(
        ['git', '-C', root, 'status', '--porcelain', '--untracked-files=no'],
        capture_output=True, text=True)
    everything = subprocess.run(
        ['git', '-C', root, 'status', '--porcelain', '--untracked-files=all'],
        capture_output=True, text=True)
    if tracked.returncode != 0 or everything.returncode != 0:
        return None, None
    summary_rel = neutral_path(os.path.abspath(json_out), root)
    untracked = 0
    for line in everything.stdout.splitlines():
        if not line.startswith('?? '):
            continue
        path = line[3:].strip()
        if path == summary_rel:
            continue
        untracked += 1
    return bool(tracked.stdout.strip()), untracked


def profile_summary(rows):
    counts = {'matched': 0, 'DRIFTED': 0, 'importer-rejected': 0,
              'REJECTED?': 0, 'ACCEPTED?': 0}
    for _, _, verdict, _, _ in rows:
        counts[verdict] = counts.get(verdict, 0) + 1
    version = subprocess.run([BIN, '--version'], capture_output=True, text=True)
    commit = subprocess.run(['git', '-C', ROOT, 'rev-parse', 'HEAD'],
                            capture_output=True, text=True)
    with open(BIN, 'rb') as handle:
        binary_sha256 = hashlib.sha256(handle.read()).hexdigest()
    binary_rel = neutral_path(os.path.abspath(BIN), ROOT)
    json_rel = neutral_path(os.path.abspath(JSON_OUT), ROOT)
    dirty, untracked = git_worktree_state(ROOT, JSON_OUT)
    command = 'scripts/import-equivalence.sh --bin %s --json %s' % (
        binary_rel, json_rel)
    if STRICT:
        command += ' --strict'
    return {
        'format': 'oxo-flow.import-declared-equivalence/v1',
        'issue': 1165,
        'generated_at': datetime.now(timezone.utc).replace(
            microsecond=0).isoformat().replace('+00:00', 'Z'),
        'command': command,
        'strict': STRICT,
        'commit': commit.stdout.strip() if commit.returncode == 0 else 'unknown',
        'git_dirty': dirty,
        'git_untracked': untracked,
        'git_clean': (dirty is False and untracked == 0) if dirty is not None else None,
        'binary': binary_rel,
        'binary_sha256': binary_sha256,
        'binary_version': (version.stdout.strip().splitlines() or ['unknown'])[0],
        'host': {'platform': platform.platform(), 'machine': platform.machine(),
                 'python': platform.python_version()},
        'fixture_root': 'tests/fixtures/import',
        'fixture_count': len(rows),
        'accepted': sum(1 for rel in cases if rel in expect.EXPECTED),
        'matched': counts.get('matched', 0),
        'drifted': counts.get('DRIFTED', 0),
        'rejected': counts.get('importer-rejected', 0),
        'not_attempted': 0,
        'unexpected': counts.get('REJECTED?', 0) + counts.get('ACCEPTED?', 0),
        'cases': [
            {'case': rel, 'arm': arm, 'verdict': verdict, 'detail': detail}
            for rel, arm, verdict, _, detail in rows
        ],
    }


def run_import(rel):
    src = os.path.join(FIX, rel)
    out = os.path.join(TMP, rel.replace('/', '_') + '.oxoflow')
    p = subprocess.run([BIN, 'import', src, '-o', out],
                       capture_output=True, text=True)
    return p.returncode, out, p.stderr


def tok_present(shell, tok):
    return ('{' + tok + '}') in shell or ('{' + tok + '[') in shell


def cmp_rule(name, spec, got, diffs):
    res = got.get('resources', {})
    if spec.get('threads') is not None and res.get('threads') != spec['threads']:
        diffs.append('%s.threads=%r != %r' % (name, res.get('threads'), spec['threads']))
    if spec.get('threads') is None and 'threads' in res:
        diffs.append('%s.threads added %r' % (name, res['threads']))
    if spec.get('memory') is not None and res.get('memory') != spec['memory']:
        diffs.append('%s.memory=%r != %r' % (name, res.get('memory'), spec['memory']))
    if spec.get('time_limit') is not None and res.get('time_limit') != spec['time_limit']:
        diffs.append('%s.time_limit=%r != %r' % (name, res.get('time_limit'), spec['time_limit']))
    if 'environment' in spec:
        want = spec['environment']
        have = got.get('environment')
        if want is None:
            # Explicit "must be absent": the source declares no environment
            # directive, so the imported rule must carry none. (A truth-table
            # entry that OMITS the key still means "do not check".)
            if have is not None:
                diffs.append('%s.environment=%r but the source declares none'
                             % (name, have))
        elif have != want:
            diffs.append('%s.environment=%r != %r' % (name, have, want))
    if spec.get('input') is not None and got.get('input') != spec['input']:
        diffs.append('%s.input=%r != %r' % (name, got.get('input'), spec['input']))
    if spec.get('output') is not None and got.get('output') != spec['output']:
        diffs.append('%s.output=%r != %r' % (name, got.get('output'), spec['output']))
    for k in ('localrule', 'temporary'):
        if spec.get(k) is not None and bool(got.get(k)) != spec[k]:
            diffs.append('%s.%s=%r != %r' % (name, k, got.get(k), spec[k]))
    if spec.get('temp_output') is not None and got.get('temp_output') != spec['temp_output']:
        diffs.append('%s.temp_output=%r != %r' % (name, got.get('temp_output'), spec['temp_output']))
    shell = got.get('shell', '')
    if not shell.startswith(spec['shell_verb']):
        diffs.append('%s.shell=%r not verb %r' % (name, shell[:40], spec['shell_verb']))
    for tok in spec.get('shell_tokens', []):
        if not tok_present(shell, tok):
            diffs.append('%s.shell missing {%s}' % (name, tok))


rows = []
for rel in cases:
    exp = expect.EXPECTED.get(rel)
    rejected = expect.REJECTED.get(rel)
    rc, out, err = run_import(rel)
    if rc != 0:
        if exp is not None:
            rows.append((rel, 'supported', 'REJECTED?', 1, 'exit=%d (expected import)' % rc))
        else:
            rows.append((rel, 'rejected', 'importer-rejected', 0, rejected or 'unspecified'))
        continue
    if exp is None:
        rows.append((rel, 'rejected', 'ACCEPTED?', 1, 'imported but expected a hard error'))
        continue
    with open(out, 'rb') as fh:
        wf = tomllib.load(fh)
    rules = wf.get('rules', [])
    got_names = [r['name'] for r in rules]
    by_name = {r['name']: r for r in rules}
    diffs = []
    if got_names != exp['rules']:
        diffs.append('rules=%r != %r' % (got_names, exp['rules']))
    # DAG edges: the engine derives them from output->input path matching,
    # plus any explicit depends_on. Union, deduped, in corpus order.
    produced = {}
    for r in rules:
        for p in r.get('output', []):
            produced.setdefault(p, []).append(r['name'])
    got_edges = []
    for r in rules:
        deps = list(r.get('depends_on', []))
        for p in r.get('input', []):
            deps += produced.get(p, [])
        for dep in deps:
            e = [dep, r['name']]
            if dep != r['name'] and e not in got_edges:
                got_edges.append(e)
    if got_edges != exp['edges']:
        diffs.append('edges=%r != %r' % (got_edges, exp['edges']))
    if 'wildcard_constraints' in exp:
        if wf.get('wildcard_constraints') != exp['wildcard_constraints']:
            diffs.append('wildcard_constraints=%r != %r'
                         % (wf.get('wildcard_constraints'), exp['wildcard_constraints']))
    for nm, spec in exp['rule_specs'].items():
        if nm not in by_name:
            diffs.append('rule %s missing' % nm)
            continue
        cmp_rule(nm, spec, by_name[nm], diffs)
    if diffs:
        rows.append((rel, 'supported', 'DRIFTED', 1, '; '.join(diffs)))
    else:
        rows.append((rel, 'supported', 'matched', 0, ''))

# report
print('%-46s %-10s %-16s %s' % ('case', 'arm', 'verdict', 'detail'))
print('-' * 100)
n = {'matched': 0, 'DRIFTED': 0, 'importer-rejected': 0, 'REJECTED?': 0, 'ACCEPTED?': 0}
for rel, arm, verdict, bad, detail in rows:
    n[verdict] = n.get(verdict, 0) + 1
    print('%-46s %-10s %-16s %s' % (rel, arm, verdict, detail[:60]))
print()
print('CONFUSION MATRIX (corpus=%d)' % len(rows))
print('  matched           : %d' % n.get('matched', 0))
print('  drifted           : %d' % n.get('DRIFTED', 0))
print('  importer-rejected : %d' % n.get('importer-rejected', 0))
print('  not-attempted     : 0')
fail = n.get('DRIFTED', 0) + n.get('REJECTED?', 0) + n.get('ACCEPTED?', 0)
if fail:
    print('DRIFT/UNEXPECTED: %d case(s)' % fail)
if JSON_OUT:
    summary = profile_summary(rows)
    with open(JSON_OUT, 'w', encoding='utf-8') as handle:
        json.dump(summary, handle, indent=2, sort_keys=True)
        handle.write('\n')
    print('\nmachine-readable summary: %s' % JSON_OUT)
sys.exit(1 if fail else 0)
