import type { SeedBuilder } from '@osdk/seed-helpers';
import _metadata from '../osdk-output/ontology-metadata.json';

export const metadata = _metadata as unknown as ConstructorParameters<
  typeof SeedBuilder
>[0];
