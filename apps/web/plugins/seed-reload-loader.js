const fs = require('fs');
const path = require('path');

const seedData = path.resolve(
  __dirname,
  '../../../ontology/osdk-output/seed-data.json',
);

module.exports = function seedReloadLoader() {
  this.addDependency(seedData);
  this.addContextDependency(path.dirname(seedData));

  let version = '0';
  try {
    version = fs.statSync(seedData).mtimeMs.toString();
  } catch {
    version = 'missing';
  }

  return `
var version = ${JSON.stringify(version)};
if (typeof window !== 'undefined') {
  var previous = window.__seedReloadVersion;
  window.__seedReloadVersion = version;
  if (previous !== undefined && previous !== version) {
    window.location.reload();
  }
}
if (module.hot) module.hot.accept();
`;
};
