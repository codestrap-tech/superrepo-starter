const fs = require('node:fs');
const path = require('node:path');
const { getCACertificates, setDefaultCACertificates } = require('node:tls');

// The CLI chooses the server port and publishes its URL, PID, and CA path here.
function configureLocalOntology() {
  const file = path.resolve(
    __dirname,
    '../../../.palantir/.ontology-discovery.json',
  );
  try {
    const discovery = JSON.parse(fs.readFileSync(file, 'utf8'));
    const url = new URL(discovery.url);
    if (
      !['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname) ||
      !['http:', 'https:'].includes(url.protocol) ||
      url.username ||
      url.password ||
      !Number.isInteger(discovery.pid) ||
      discovery.pid <= 0
    ) {
      throw new Error('Invalid local ontology discovery.');
    }
    process.kill(discovery.pid, 0);
    if (url.protocol === 'https:') {
      if (typeof discovery.caCertPath !== 'string')
        throw new Error('Missing local ontology CA certificate.');
      setDefaultCACertificates([
        ...getCACertificates('default'),
        fs.readFileSync(discovery.caCertPath, 'utf8'),
      ]);
    }
    return discovery.url;
  } catch (error) {
    throw new Error(
      'Local ontology discovery failed. Check the Foundry preview logs.',
      { cause: error },
    );
  }
}

module.exports = { configureLocalOntology };
