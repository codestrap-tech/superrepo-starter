'use client';

import { createClient, type Client } from '@osdk/client';
import {
  getAccessToken,
  getFoundryConfig,
  getOntologyRid,
} from './foundry-auth';

// The same component code runs against both ontologies; only the client differs.
export const isLocalOntology =
  process.env.NODE_ENV === 'development' &&
  process.env.NEXT_PUBLIC_USE_LOCAL_ONTOLOGY === 'true';

let client: Client | undefined;

export function getClient(): Client {
  if (client) return client;
  client = isLocalOntology
    ? // next.config.js proxies /api to the local ontology, which accepts any token.
      createClient(
        window.location.origin,
        'ri.ontology.main.ontology.0',
        async () => 'local-dev-token',
      )
    : createClient(
        getFoundryConfig().foundryUrl,
        getOntologyRid(),
        getAccessToken,
      );
  return client;
}
