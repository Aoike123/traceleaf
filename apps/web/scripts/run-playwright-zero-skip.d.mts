export interface PlaywrightProjectSummary {
  planned: number;
  passed: number;
  failed: number;
  skipped: number;
  timedOut: number;
  interrupted: number;
}

export interface PlaywrightManifestVerification {
  ok: boolean;
  projects: Record<string, PlaywrightProjectSummary>;
  errors: string[];
}

export const REQUIRED_PLAYWRIGHT_PROJECTS: readonly string[];

export function verifyPlaywrightManifest(
  report: unknown,
  options?: { requiredProjects?: readonly string[] },
): PlaywrightManifestVerification;
