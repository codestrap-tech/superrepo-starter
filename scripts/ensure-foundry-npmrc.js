// Lets a plain `pnpm install` resolve @foundry/* and @palantir/* from the
// Foundry registry, without routing every install through the Foundry CLI and
// while other private registries (e.g. GitHub Packages) keep working.
//
// Runs as `pnpm:devPreinstall`. It installs a small token helper that prints a
// fresh Foundry token via `foundry run-with-auth`, and registers it in
// ~/.npmrc as the `tokenHelper` for the registry in this repo's .npmrc.
//
// When it changes anything, it stops the install on purpose: pnpm does not
// reload .npmrc mid-install (https://github.com/orgs/pnpm/discussions/16292).
// Run `pnpm install` again and everything resolves.
const { execSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');

const YELLOW = '\x1b[33m';
const GREEN = '\x1b[32m';
const CYAN = '\x1b[36m';
const BOLD = '\x1b[1m';
const DIM = '\x1b[2m';
const RESET = '\x1b[0m';

const HOME = os.homedir();
const NPMRC_PATH = path.join(HOME, '.npmrc');
const BIN_DIR = path.join(HOME, '.foundry-superrepo', 'bin');
const HELPER_PATH = path.join(BIN_DIR, 'npm-token-foundry-superrepo');
const PROJECT_NPMRC = path.join(__dirname, '..', '.npmrc');
const PLACEHOLDER_HOST = 'YOUR-STACK.palantirfoundry.com';

const HELPER_COMMENT = '# foundry superrepo auth';
// Keep stable across content revisions (bump the version in HELPER_CONTENT
// instead) or older installs will look unmanaged and refuse to update.
const HELPER_MARKER =
  '# managed-by: superrepo-starter npm-token-foundry-superrepo';
// The helper is the same for every repo on the machine: `foundry run-with-auth`
// needs a foundry.yml, so it finds the one of the repo pnpm runs it from.
// Anchoring it to one checkout would break it once that checkout is deleted,
// and two checkouts would keep rewriting it.
const HELPER_CONTENT = `#!/bin/sh
${HELPER_MARKER} v3
# Written by scripts/ensure-foundry-npmrc.js. Re-run \`pnpm install\` to regenerate.
#
# Prints the current Foundry token for the SuperRepo npm registry. pnpm runs
# this as a tokenHelper from the installing repo, so stdout must contain only
# the token.
#
# pnpm runs every tokenHelper in ~/.npmrc on every install, in any project.
# Outside a SuperRepo it prints a dummy header, which only the Foundry registry
# ever receives, so other projects keep working.
set -eu

dir=$PWD
until [ -f "$dir/foundry.yml" ]; do
  [ "$dir" = / ] && { printf 'Bearer outside-superrepo'; exit 0; }
  dir=$(dirname "$dir")
done

command -v foundry >/dev/null 2>&1 || { echo "npm-token-foundry-superrepo: foundry CLI not found on PATH." >&2; exit 1; }

cd "$dir"
exec foundry run-with-auth --quiet 'printf "%s" "$FOUNDRY_TOKEN"'
`;

function isCI() {
  const env = process.env;
  return env.CI !== 'false' && !!(env.CI || env.CONTINUOUS_INTEGRATION);
}

function visibleLength(text) {
  return text.replace(/\x1b\[[0-9;]*m/g, '').length;
}

function writeBox(lines) {
  const innerWidth = Math.max(...lines.map(visibleLength), 48);
  const rule = `${YELLOW}${'═'.repeat(innerWidth + 2)}${RESET}\n`;
  const body = lines
    .map((line) => {
      const pad = innerWidth - visibleLength(line);
      return `${YELLOW}║${RESET} ${line}${' '.repeat(pad)} ${YELLOW}║${RESET}\n`;
    })
    .join('');
  process.stderr.write(`\n${rule}${body}${rule}\n`);
}

function fail(lines) {
  writeBox([
    `${YELLOW}${BOLD}Foundry npm auth setup failed${RESET}`,
    '',
    ...lines,
  ]);
  process.exit(2);
}

function readFile(file) {
  try {
    return fs.readFileSync(file, 'utf8');
  } catch (error) {
    if (error.code === 'ENOENT') return '';
    throw error;
  }
}

function lineKey(line) {
  const trimmed = line.trim();
  if (!trimmed || trimmed.startsWith('#')) return null;
  const eq = trimmed.indexOf('=');
  return eq === -1 ? null : trimmed.slice(0, eq).trim();
}

function lineValue(line) {
  return line.slice(line.indexOf('=') + 1).trim();
}

function trimBlankEdges(lines) {
  const next = [...lines];
  while (next.length > 0 && next[0].trim() === '') next.shift();
  while (next.length > 0 && next[next.length - 1].trim() === '') next.pop();
  return next;
}

function atomicWrite(targetPath, content, mode) {
  const tmpPath = path.join(
    path.dirname(targetPath),
    `.${path.basename(targetPath)}.tmp-${process.pid}-${crypto.randomBytes(4).toString('hex')}`,
  );
  fs.writeFileSync(tmpPath, content, { mode });
  fs.chmodSync(tmpPath, mode);
  fs.renameSync(tmpPath, targetPath);
}

// The @foundry registry URL from this repo's .npmrc. pnpm matches auth by the
// most specific registry URL prefix, so the tokenHelper key must mirror it.
function foundryRegistryUrl() {
  const line = readFile(PROJECT_NPMRC)
    .split(/\r?\n/)
    .find((candidate) => lineKey(candidate) === '@foundry:registry');
  if (!line) return null;
  const url = lineValue(line);
  if (url.toLowerCase().includes(PLACEHOLDER_HOST.toLowerCase())) {
    fail([
      `${BOLD}Set your Foundry stack first:${RESET}`,
      '',
      `  ${CYAN}${BOLD}node scripts/set-foundry-stack.mjs https://<your-stack>.palantirfoundry.com${RESET}`,
      '',
      'Then run pnpm install again.',
    ]);
  }
  return url.endsWith('/') ? url : `${url}/`;
}

function checkFoundryCli() {
  try {
    execSync('command -v foundry', { stdio: 'ignore' });
  } catch {
    fail([
      `${BOLD}The Foundry CLI was not found on PATH.${RESET}`,
      '',
      'Install it: https://www.palantir.com/docs/foundry/superrepo/foundry-cli',
      `Then run ${CYAN}${BOLD}foundry login${RESET} and install again.`,
    ]);
  }
}

function ensureDir(dir) {
  let stat;
  try {
    stat = fs.lstatSync(dir);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    return;
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    fail([`${BOLD}Expected a plain directory at:${RESET}`, `  ${dir}`]);
  }
}

// Only overwrites a plain file this script wrote itself (per HELPER_MARKER).
function ensureHelperInstalled() {
  ensureDir(path.dirname(BIN_DIR));
  ensureDir(BIN_DIR);

  let stat;
  try {
    stat = fs.lstatSync(HELPER_PATH);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
  }
  if (stat) {
    if (stat.isSymbolicLink()) {
      fail([
        `${BOLD}Refusing to overwrite a symlink:${RESET}`,
        `  ${HELPER_PATH}`,
      ]);
    }
    const existing = fs.readFileSync(HELPER_PATH, 'utf8');
    if (existing === HELPER_CONTENT) return false;
    if (!existing.includes(HELPER_MARKER)) {
      fail([
        `${BOLD}Refusing to overwrite an unmanaged file:${RESET}`,
        `  ${HELPER_PATH}`,
        '',
        'Move it aside, then install again.',
      ]);
    }
  }
  atomicWrite(HELPER_PATH, HELPER_CONTENT, 0o700);
  return true;
}

// Leaves ~/.npmrc with one tokenHelper line for the registry. Another working
// helper for the same registry (from other tooling) is respected, not replaced.
function ensureNpmrcTokenHelper(registryUrl) {
  const keyBase = `//${registryUrl.replace(/^https?:\/\//, '')}`;
  const helperKey = `${keyBase}:tokenHelper`;
  // A static token for the same URL competes with the helper; replace it.
  const staticTokenKey = `${keyBase}:_authToken`;

  let lines = readFile(NPMRC_PATH)
    .split(/\r?\n/)
    .map((line) => line.trimEnd());
  const withoutStaticToken = lines.filter(
    (line) => lineKey(line) !== staticTokenKey,
  );
  const hadStaticToken = withoutStaticToken.length !== lines.length;
  const index = lines.findIndex((line) => lineKey(line) === helperKey);
  if (index !== -1) {
    const current = lineValue(lines[index]);
    if (current !== HELPER_PATH && fs.existsSync(current)) {
      process.stderr.write(
        `${DIM}Using the existing Foundry token helper from ~/.npmrc: ${current}${RESET}\n`,
      );
      return { changed: false, managed: false };
    }
    if (current === HELPER_PATH && !hadStaticToken) {
      return { changed: false, managed: true };
    }
  }

  if (hadStaticToken) {
    process.stderr.write(
      `${DIM}Replacing the static token for the Foundry registry in ~/.npmrc with the token helper.${RESET}\n`,
    );
  }
  lines = trimBlankEdges(
    withoutStaticToken.filter((line) => lineKey(line) !== helperKey),
  ).filter(
    (line, i, all) =>
      !(
        line.trim() === HELPER_COMMENT &&
        lineKey(all[i + 1] ?? '') !== helperKey
      ),
  );
  lines.push(HELPER_COMMENT, `${helperKey}=${HELPER_PATH}`);

  try {
    atomicWrite(NPMRC_PATH, `${trimBlankEdges(lines).join('\n')}\n`, 0o600);
  } catch (error) {
    if (error.code === 'EPERM' || error.code === 'EACCES') {
      fail([`${BOLD}Could not write ${NPMRC_PATH} (${error.code}).${RESET}`]);
    }
    throw error;
  }
  return { changed: true, managed: true };
}

function main() {
  // CI authenticates with explicit tokens (see .github/actions/setup-npm-registry)
  // and must never depend on a helper under $HOME.
  if (isCI()) return;

  const registryUrl = foundryRegistryUrl();
  if (!registryUrl) return;

  if (process.platform === 'win32') {
    fail([
      'The Foundry token helper is a POSIX shell script.',
      'Use WSL, or add a Foundry token to ~/.npmrc yourself.',
    ]);
  }

  checkFoundryCli();

  const npmrc = ensureNpmrcTokenHelper(registryUrl);
  const helperChanged = npmrc.managed && ensureHelperInstalled();
  if (!npmrc.changed && !helperChanged) return;

  writeBox([
    `${YELLOW}${BOLD}NEXT STEP (expected, not a real failure)${RESET}`,
    '',
    ...(helperChanged
      ? [
          `${GREEN}✓ Installed Foundry token helper${RESET}`,
          `${GREEN}  ${HELPER_PATH}${RESET}`,
        ]
      : []),
    ...(npmrc.changed
      ? [`${GREEN}✓ Registered it as tokenHelper in ~/.npmrc${RESET}`]
      : []),
    '',
    `${BOLD}Run the same command again:${RESET}`,
    '',
    `  ${CYAN}${BOLD}pnpm install${RESET}`,
    '',
    `${DIM}pnpm does not reload .npmrc mid-install, so this one stopped on purpose.${RESET}`,
    `${DIM}Ignore the ELIFECYCLE error below.${RESET}`,
  ]);
  process.exit(1);
}

main();
