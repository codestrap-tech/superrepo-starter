// `foundry install ontology` writes Foundry tarball hosts in pnpm-lock.yaml back
// as the __FOUNDRY_HOSTNAME__ placeholder, which plain `pnpm install` (CI, fresh
// clones) cannot resolve. Restore the stack host from the @foundry registry in
// .npmrc so local ontology runs leave the lockfile unchanged.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const PLACEHOLDER = 'https://__FOUNDRY_HOSTNAME__/';

export function restoreFoundryHost(root) {
  const lockfile = path.join(root, 'pnpm-lock.yaml');
  const lock = fs.readFileSync(lockfile, 'utf8');
  if (!lock.includes(PLACEHOLDER)) return false;
  const registry = /^@foundry:registry=(\S+)$/m.exec(
    fs.readFileSync(path.join(root, '.npmrc'), 'utf8'),
  )?.[1];
  if (!registry)
    throw new Error(
      'No @foundry:registry in .npmrc; cannot restore Foundry hosts in pnpm-lock.yaml.',
    );
  fs.writeFileSync(
    lockfile,
    lock.replaceAll(PLACEHOLDER, `${new URL(registry).origin}/`),
  );
  return true;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  restoreFoundryHost(
    path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'),
  );
}
