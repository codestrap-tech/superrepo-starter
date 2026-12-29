import { readFileSync } from 'node:fs';
import { getCACertificates, setDefaultCACertificates } from 'node:tls';
import { z } from 'zod';

const discovery = z.object({
  url: z.url().transform((value) => new URL(value)),
  pid: z.int().positive(),
  caCertPath: z.string().optional(),
});

export function configureLocalOntology() {
  const file = readFileSync('../../.palantir/.ontology-discovery.json', 'utf8');
  const { url, pid, caCertPath } = discovery.parse(JSON.parse(file));
  if (
    !['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname) ||
    !['http:', 'https:'].includes(url.protocol) ||
    url.username ||
    url.password
  ) {
    throw new Error('Expected a local Foundry preview URL.');
  }

  process.kill(pid, 0);
  if (url.protocol === 'https:') {
    if (!caCertPath) throw new Error('Missing local ontology CA certificate.');
    setDefaultCACertificates([
      ...getCACertificates('default'),
      readFileSync(caCertPath, 'utf8'),
    ]);
  }
  return url.origin;
}
