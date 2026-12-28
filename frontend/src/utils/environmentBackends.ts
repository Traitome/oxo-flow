/**
 * The eight execution-environment backends the engine supports (AGENTS.md
 * "Environment Agnostic"). Shared by every SPA surface that lists backends
 * (issue #1826: Settings previously hard-coded 4 of 8) — reuse, never retype.
 */
export const ENV_BACKENDS = [
  'system',
  'conda',
  'mamba',
  'pixi',
  'docker',
  'singularity',
  'venv',
  'modules',
] as const;

export type EnvBackend = (typeof ENV_BACKENDS)[number];

/** Narrow an arbitrary backend token to one of the eight supported names. */
export function isEnvBackend(value: string): value is EnvBackend {
  return (ENV_BACKENDS as readonly string[]).includes(value);
}
