import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { restoreFoundryHost } from './restore-lockfile-foundry-host.mjs';

const registry =
  '@foundry:registry=https://stack.example.com/artifacts/api/repositories/ri.repo/contents/release/npm/\n';
const placeholder =
  'tarball: https://__FOUNDRY_HOSTNAME__/artifacts/api/repositories/ri.repo/a.tgz\n';

const roots = [];
test.after(() => {
  for (const root of roots) fs.rmSync(root, { recursive: true, force: true });
});

function workspace(npmrc, lock) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'lockfile-host-'));
  roots.push(root);
  fs.writeFileSync(path.join(root, '.npmrc'), npmrc);
  fs.writeFileSync(path.join(root, 'pnpm-lock.yaml'), lock);
  return root;
}

test('replaces the placeholder with the @foundry registry host', () => {
  const root = workspace(registry, placeholder + placeholder);
  assert.equal(restoreFoundryHost(root), true);
  assert.equal(
    fs.readFileSync(path.join(root, 'pnpm-lock.yaml'), 'utf8'),
    'tarball: https://stack.example.com/artifacts/api/repositories/ri.repo/a.tgz\n'.repeat(
      2,
    ),
  );
});

test('leaves a lockfile without the placeholder untouched', () => {
  const root = workspace('', 'tarball: https://registry.npmjs.org/a.tgz\n');
  assert.equal(restoreFoundryHost(root), false);
});

test('fails when .npmrc has no @foundry registry', () => {
  const root = workspace('', placeholder);
  assert.throws(() => restoreFoundryHost(root), /No @foundry:registry/);
});
