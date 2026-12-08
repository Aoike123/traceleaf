import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(SCRIPT_DIR, '..');
const DEFAULT_MANIFEST_PATH = path.join(WEB_ROOT, 'test-results', 'playwright-manifest.json');

export const REQUIRED_PLAYWRIGHT_PROJECTS = [
  'desktop-1440',
  'desktop-1280',
  'mobile-390',
  'narrow-320',
];

function collectTestsFromSuite(suite, acc) {
  if (!suite || typeof suite !== 'object') return;
  if (Array.isArray(suite.specs)) {
    for (const spec of suite.specs) {
      if (!spec || !Array.isArray(spec.tests)) continue;
      for (const testEntry of spec.tests) {
        acc.push({
          title: spec.title || '',
          projectName: testEntry.projectName || 'default',
          expectedStatus: testEntry.expectedStatus || 'passed',
          status: testEntry.status || 'unknown',
          results: Array.isArray(testEntry.results) ? testEntry.results : [],
        });
      }
    }
  }
  if (Array.isArray(suite.suites)) {
    for (const child of suite.suites) {
      collectTestsFromSuite(child, acc);
    }
  }
}

export function verifyPlaywrightManifest(
  report,
  options = {},
) {
  const requiredProjects = options.requiredProjects ?? REQUIRED_PLAYWRIGHT_PROJECTS;
  const errors = [];
  if (!report || typeof report !== 'object') {
    return { ok: false, projects: {}, errors: ['Playwright manifest report is missing or invalid'] };
  }
  if (Array.isArray(report.errors) && report.errors.length > 0) {
    errors.push(`Playwright top-level errors (${report.errors.length}): ${JSON.stringify(report.errors[0])}`);
  }

  const tests = [];
  if (Array.isArray(report.suites)) {
    for (const suite of report.suites) {
      collectTestsFromSuite(suite, tests);
    }
  }

  const projects = {};
  for (const t of tests) {
    if (!projects[t.projectName]) {
      projects[t.projectName] = {
        planned: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
        timedOut: 0,
        interrupted: 0,
      };
    }
    const stat = projects[t.projectName];
    stat.planned += 1;
    const latest = t.results.length > 0 ? t.results[t.results.length - 1] : null;
    if (
      !latest ||
      t.status === 'skipped' ||
      t.expectedStatus === 'skipped' ||
      latest.status === 'skipped'
    ) {
      stat.skipped += 1;
    } else if (latest.status === 'passed' && (t.status === 'expected' || t.status === 'flaky')) {
      stat.passed += 1;
    } else if (latest.status === 'timedOut') {
      stat.timedOut += 1;
    } else if (latest.status === 'interrupted') {
      stat.interrupted += 1;
    } else {
      stat.failed += 1;
    }
  }

  for (const reqProj of requiredProjects) {
    if (!projects[reqProj]) {
      errors.push(`Missing required Playwright project '${reqProj}' in manifest`);
    }
  }

  const plannedCounts = new Set();
  for (const [projName, stat] of Object.entries(projects)) {
    plannedCounts.add(stat.planned);
    if (stat.planned === 0) {
      errors.push(`Project '${projName}' has 0 planned tests`);
    }
    if (stat.skipped > 0) {
      errors.push(`Project '${projName}' had ${stat.skipped} skipped test(s) (zero-skip required)`);
    }
    if (stat.failed > 0 || stat.timedOut > 0 || stat.interrupted > 0) {
      errors.push(
        `Project '${projName}' had failures (failed=${stat.failed}, timedOut=${stat.timedOut}, interrupted=${stat.interrupted})`,
      );
    }
    if (stat.passed !== stat.planned) {
      errors.push(
        `Project '${projName}' passed count (${stat.passed}) does not match planned count (${stat.planned})`,
      );
    }
  }

  if (plannedCounts.size > 1) {
    errors.push(
      `Planned test count mismatch across projects: ${Object.entries(projects)
        .map(([k, v]) => `${k}=${v.planned}`)
        .join(', ')}`,
    );
  }

  return {
    ok: errors.length === 0,
    projects,
    errors,
  };
}

function parseProjectFilterArgs(args) {
  const selected = [];
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === '--project' && args[i + 1]) {
      selected.push(args[i + 1]);
      i += 1;
    } else if (arg.startsWith('--project=')) {
      selected.push(arg.slice('--project='.length));
    }
  }
  return selected;
}

function main() {
  const extraArgs = process.argv.slice(2);
  const filteredProjects = parseProjectFilterArgs(extraArgs);
  const requireAllProjects = filteredProjects.length === 0;
  const requiredProjects = requireAllProjects ? REQUIRED_PLAYWRIGHT_PROJECTS : filteredProjects;

  fs.mkdirSync(path.dirname(DEFAULT_MANIFEST_PATH), { recursive: true });
  if (fs.existsSync(DEFAULT_MANIFEST_PATH)) {
    fs.unlinkSync(DEFAULT_MANIFEST_PATH);
  }

  const require = createRequire(import.meta.url);
  const pwPkgDir = path.dirname(require.resolve('@playwright/test/package.json'));
  const pwCliPath = path.join(pwPkgDir, 'cli.js');

  const result = spawnSync(process.execPath, [pwCliPath, 'test', ...extraArgs], {
    cwd: WEB_ROOT,
    stdio: 'inherit',
    env: {
      ...process.env,
      PLAYWRIGHT_JSON_OUTPUT_NAME: DEFAULT_MANIFEST_PATH,
    },
  });

  if (!fs.existsSync(DEFAULT_MANIFEST_PATH)) {
    console.error(`[playwright-zero-skip] Missing JSON manifest at ${DEFAULT_MANIFEST_PATH}`);
    process.exit(result.status || 1);
  }

  const raw = fs.readFileSync(DEFAULT_MANIFEST_PATH, 'utf8');
  const report = JSON.parse(raw);
  const verification = verifyPlaywrightManifest(report, { requiredProjects });

  console.log('[playwright-zero-skip] Project summary:');
  for (const [proj, stat] of Object.entries(verification.projects)) {
    console.log(
      `  - ${proj}: ${stat.passed}/${stat.planned} passed, skipped=${stat.skipped}, failed=${stat.failed}, timedOut=${stat.timedOut}, interrupted=${stat.interrupted}`,
    );
  }

  if (result.status !== 0 || !verification.ok) {
    for (const err of verification.errors) {
      console.error(`[playwright-zero-skip] FAIL: ${err}`);
    }
    process.exit(result.status && result.status !== 0 ? result.status : 1);
  }
  console.log('[playwright-zero-skip] Passed zero-skip manifest gate across all required projects.');
}

const isMain =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  main();
}
