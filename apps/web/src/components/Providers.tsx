'use client';

import { OsdkProvider } from '@osdk/react';
import type { Client } from '@osdk/client';
import { useEffect, useState, type ReactNode } from 'react';
import { getAccessToken } from '../lib/foundry-auth';
import { getClient, isLocalOntology } from '../lib/client';

type State = { client: Client } | { error: string } | undefined;

function message(error: unknown, fallback: string) {
  return error instanceof Error ? error.message : fallback;
}

export function Providers({ children }: { children: ReactNode }) {
  const [state, setState] = useState<State>();

  useEffect(() => {
    let cancelled = false;
    // The deployed ontology needs a Foundry sign-in first; the local one does not.
    const signIn = isLocalOntology ? Promise.resolve() : getAccessToken();
    signIn
      .then(() => !cancelled && setState({ client: getClient() }))
      .catch(
        (error: unknown) =>
          !cancelled &&
          setState({ error: message(error, 'Unable to sign in to Foundry.') }),
      );
    return () => {
      cancelled = true;
    };
  }, []);

  if (!state) return <p role="status">Connecting to the ontology…</p>;
  if ('error' in state) return <p role="alert">{state.error}</p>;
  return <OsdkProvider client={state.client}>{children}</OsdkProvider>;
}
