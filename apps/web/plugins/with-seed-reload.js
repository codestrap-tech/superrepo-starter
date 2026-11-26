const path = require('path');

const clientFile = path.resolve(__dirname, 'seed-reload-client.js');
const loaderFile = path.resolve(__dirname, 'seed-reload-loader.js');

function prependClient(entry) {
  if (Array.isArray(entry)) {
    if (!entry.includes(clientFile)) entry.unshift(clientFile);
    return entry;
  }
  if (entry && typeof entry === 'object' && Array.isArray(entry.import)) {
    if (!entry.import.includes(clientFile)) entry.import.unshift(clientFile);
  }
  return entry;
}

function withSeedReload(nextConfig = {}) {
  return {
    ...nextConfig,
    webpack(config, options) {
      const resolved =
        typeof nextConfig.webpack === 'function'
          ? nextConfig.webpack(config, options)
          : config;

      if (!options.dev || options.isServer) return resolved;

      resolved.module.rules.push({
        test: /[\\/]seed-reload-client\.js$/,
        enforce: 'pre',
        loader: loaderFile,
      });

      const originalEntry = resolved.entry;
      resolved.entry = async () => {
        const entries = await originalEntry();
        for (const key of Object.keys(entries)) {
          prependClient(entries[key]);
        }
        return entries;
      };

      return resolved;
    },
  };
}

module.exports = { withSeedReload };
