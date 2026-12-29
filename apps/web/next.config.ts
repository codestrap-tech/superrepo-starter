import { statSync } from 'node:fs';
import { resolve } from 'node:path';
import type { NextConfig } from 'next';
import { PHASE_DEVELOPMENT_SERVER } from 'next/constants';
import { configureLocalOntology } from './local-ontology';

const root = resolve(__dirname, '../..');
const sdk = resolve(root, 'ontology/osdk-output');
const seed = resolve(sdk, 'seed-data.json');

export default function nextConfig(
  phase: string,
  { defaultConfig }: { defaultConfig: NextConfig },
): NextConfig {
  const dev = phase === PHASE_DEVELOPMENT_SERVER;
  const local = dev && process.env.NEXT_PUBLIC_USE_LOCAL_ONTOLOGY === 'true';

  return {
    ...('agentRules' in defaultConfig && { agentRules: false }),
    trailingSlash: true,
    images: { unoptimized: true },
    outputFileTracingRoot: root,
    distDir: dev ? '.next-dev' : '.next',
    eslint: { ignoreDuringBuilds: true },
    transpilePackages: ['@ontology/sdk', '@osdk/client'],
    env: local ? { LOCAL_ONTOLOGY_URL: configureLocalOntology() } : {},
    webpack(config, { webpack, isServer }) {
      config.resolve.alias['@ontology/sdk'] = resolve(sdk, 'ontology/esm');
      if (local && !isServer) {
        config.plugins.push(
          new webpack.DefinePlugin({
            'process.env.NEXT_PUBLIC_SEED_VERSION':
              webpack.DefinePlugin.runtimeValue(
                () => statSync(seed, { throwIfNoEntry: false })?.mtimeMs ?? 0,
                [seed],
              ),
          }),
        );
      }
      return config;
    },
  };
}
