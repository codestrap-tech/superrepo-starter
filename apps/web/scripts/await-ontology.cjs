const net = require('node:net');
const { setTimeout: delay } = require('node:timers/promises');
const { readLocalOntology } = require('./dev.cjs');

function acceptsConnections(url) {
  return new Promise((resolve) => {
    const address = new URL(url);
    const socket = net.connect({
      host: address.hostname.replace(/^\[|\]$/g, ''),
      port: Number(address.port || (address.protocol === 'https:' ? 443 : 80)),
    });
    const finish = (ready) => {
      socket.destroy();
      resolve(ready);
    };
    socket.setTimeout(1000);
    socket.once('connect', () => finish(true));
    socket.once('error', () => finish(false));
    socket.once('timeout', () => finish(false));
  });
}

async function ontologyReady() {
  try {
    const discovery = readLocalOntology();
    if (!(await acceptsConnections(discovery.url))) return false;
    // Discovery can be replaced while the previous server is shutting down.
    const current = readLocalOntology();
    return current.pid === discovery.pid && current.url === discovery.url;
  } catch {
    return false;
  }
}

async function awaitOntology(timeout = 900000) {
  const deadline = Date.now() + timeout;
  console.log(
    'Waiting for a live local ontology process and listening endpoint...',
  );
  while (Date.now() < deadline) {
    if (await ontologyReady()) return;
    await delay(500);
  }
  throw new Error(
    'Local ontology did not become ready. Check ontology:dev and the Foundry status-server logs.',
  );
}

if (require.main === module)
  awaitOntology().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });

module.exports = { ontologyReady, awaitOntology };
