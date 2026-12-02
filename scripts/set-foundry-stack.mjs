// Points the @foundry and @palantir registries at your Foundry stack, in .npmrc
// and in the tarball URLs pnpm-lock.yaml records for those packages.
// Usage: node scripts/set-foundry-stack.mjs https://<your-stack>.palantirfoundry.com
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

let url;
try {
  url = new URL(process.argv[2]);
} catch {
  console.error(
    'Usage: node scripts/set-foundry-stack.mjs https://<your-stack>.palantirfoundry.com',
  );
  process.exit(1);
}
if (url.protocol !== 'https:' || url.username || url.password) {
  console.error('The Foundry stack URL must be https:// without credentials.');
  process.exit(1);
}

const REPOSITORY =
  '/artifacts/api/repositories/ri.superrepo-templates-bundle.main.artifacts.repository/';
const hostBeforeRepository = new RegExp(
  `https://[^/\\s]+(?=${REPOSITORY.replaceAll('.', '\\.')})`,
  'g',
);

function rewrite(relativePath, { required }) {
  const file = new URL(`../${relativePath}`, import.meta.url);
  if (!existsSync(file) && !required) return;
  const before = readFileSync(file, 'utf8');
  if (required && !hostBeforeRepository.test(before)) {
    console.error(`No SuperRepo registry URLs found in ${relativePath}.`);
    process.exit(1);
  }
  writeFileSync(file, before.replace(hostBeforeRepository, url.origin));
}

rewrite('.npmrc', { required: true });
rewrite('pnpm-lock.yaml', { required: false });

console.log(`@foundry/* and @palantir/* now resolve from ${url.host}.

Next:
  git commit -m "chore: use ${url.host}" .npmrc pnpm-lock.yaml
  foundry login        # for ${url.origin}, if you haven't yet
  pnpm install         # stops once to set up the token helper
  pnpm install

For CI, set the GitHub repository variable FOUNDRY_URL=${url.origin}`);
