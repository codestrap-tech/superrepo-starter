const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const REGISTRY =
  'https://acme.palantirfoundry.com/artifacts/api/repositories/ri.superrepo-templates-bundle.main.artifacts.repository/contents/release/npm/';
const KEY = `//${REGISTRY.slice('https://'.length)}`;

const roots = [];
test.after(() => {
  for (const root of roots) fs.rmSync(root, { recursive: true, force: true });
});

// A throwaway repo, $HOME and a fake `foundry` CLI per test.
function setup({ registry = REGISTRY, npmrc } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'superrepo-npmrc-'));
  roots.push(root);
  const repo = path.join(root, 'repo');
  const home = path.join(root, 'home');
  const bin = path.join(root, 'bin');
  for (const dir of [path.join(repo, 'scripts'), home, bin])
    fs.mkdirSync(dir, { recursive: true });
  fs.copyFileSync(
    path.join(__dirname, 'ensure-foundry-npmrc.js'),
    path.join(repo, 'scripts/ensure-foundry-npmrc.js'),
  );
  fs.writeFileSync(path.join(repo, 'foundry.yml'), 'components: []\n');
  fs.writeFileSync(
    path.join(repo, '.npmrc'),
    `@foundry:registry=${registry}\n@palantir:registry=${registry}\n`,
  );
  if (npmrc !== undefined) fs.writeFileSync(path.join(home, '.npmrc'), npmrc);
  // `foundry run-with-auth --quiet <cmd>` runs <cmd> with FOUNDRY_TOKEN set.
  fs.writeFileSync(
    path.join(bin, 'foundry'),
    '#!/bin/sh\n[ "$1" = run-with-auth ] && FOUNDRY_TOKEN=test-token exec sh -c "$3"\n',
    { mode: 0o755 },
  );
  const env = { HOME: home, PATH: `${bin}:/usr/bin:/bin` };
  const run = (extraEnv = {}) =>
    spawnSync(
      process.execPath,
      [path.join(repo, 'scripts/ensure-foundry-npmrc.js')],
      {
        env: { ...env, ...extraEnv },
        encoding: 'utf8',
      },
    );
  const userNpmrc = () => fs.readFileSync(path.join(home, '.npmrc'), 'utf8');
  const helper = path.join(
    home,
    '.foundry-superrepo/bin/npm-token-foundry-superrepo',
  );
  return { root, repo, run, userNpmrc, helper, env };
}

test('first install sets up the helper and stops; second install passes', () => {
  const { root, repo, run, userNpmrc, helper, env } = setup();

  const first = run();
  assert.equal(first.status, 1, first.stderr);
  assert.match(first.stderr, /pnpm install/);
  assert.match(userNpmrc(), new RegExp(`^${KEY}:tokenHelper=${helper}$`, 'm'));
  assert.equal(fs.statSync(helper).mode & 0o777, 0o700);

  // pnpm runs the helper from wherever the install started.
  const token = spawnSync(helper, {
    cwd: path.join(repo, 'scripts'),
    env,
    encoding: 'utf8',
  });
  assert.equal(token.status, 0, token.stderr);
  assert.equal(token.stdout, 'test-token');

  // pnpm runs every tokenHelper on every install, so other projects must pass.
  const outside = spawnSync(helper, { cwd: root, env, encoding: 'utf8' });
  assert.equal(outside.status, 0, outside.stderr);
  assert.equal(outside.stdout, 'Bearer outside-superrepo');

  const second = run();
  assert.equal(second.status, 0, second.stderr);
});

test('a second checkout reuses the helper without stopping', () => {
  const { root, repo, run, env } = setup();
  assert.equal(run().status, 1);

  const other = path.join(root, 'other-repo');
  fs.cpSync(repo, other, { recursive: true });
  const result = spawnSync(
    process.execPath,
    [path.join(other, 'scripts/ensure-foundry-npmrc.js')],
    { env, encoding: 'utf8' },
  );
  assert.equal(result.status, 0, result.stderr);
  assert.equal(run().status, 0);
});

test('replaces a static token for the same registry', () => {
  const { run, userNpmrc } = setup({
    npmrc: `${KEY}:_authToken=old\n//npm.pkg.github.com/:_authToken=keep\n`,
  });
  assert.equal(run().status, 1);
  assert.doesNotMatch(userNpmrc(), /_authToken=old/);
  assert.match(userNpmrc(), /npm\.pkg\.github\.com\/:_authToken=keep/);
});

test('drops a static token left next to its own helper', () => {
  const { run, userNpmrc, helper } = setup();
  assert.equal(run().status, 1);
  fs.appendFileSync(
    path.join(path.dirname(helper), '../../.npmrc'),
    `${KEY}:_authToken=old\n`,
  );
  assert.equal(run().status, 1);
  assert.doesNotMatch(userNpmrc(), /_authToken=old/);
  assert.equal(run().status, 0);
});

test('respects a working helper registered by other tooling', () => {
  const { root, run, userNpmrc } = setup();
  const other = path.join(root, 'other-helper');
  fs.writeFileSync(other, '#!/bin/sh\n', { mode: 0o755 });
  const npmrc = `${KEY}:tokenHelper=${other}\n`;
  fs.writeFileSync(path.join(root, 'home/.npmrc'), npmrc);

  assert.equal(run().status, 0);
  assert.equal(userNpmrc(), npmrc);
});

test('asks for the stack while .npmrc has the placeholder', () => {
  const { run } = setup({
    registry: REGISTRY.replace('acme', 'your-stack'),
  });
  const result = run();
  assert.equal(result.status, 2);
  assert.match(result.stderr, /set-foundry-stack/);
});

test('does nothing in CI', () => {
  const { root, run } = setup();
  assert.equal(run({ CI: 'true' }).status, 0);
  assert.equal(fs.existsSync(path.join(root, 'home/.npmrc')), false);
});
