import { wpTask } from '@ontology/sdk';
import { createSeed } from './$createSeed.mjs';

export default createSeed((seed) => {
  seed.create(wpTask, {
    wpId: 'TASK-101',
    wpTitle: 'Add keyboard shortcuts',
    wpStatus: 'To do',
    wpPriority: 'High',
  });
  seed.create(wpTask, {
    wpId: 'TASK-102',
    wpTitle: 'Improve empty states',
    wpStatus: 'In progress',
    wpPriority: 'Medium',
  });
  seed.create(wpTask, {
    wpId: 'TASK-103',
    wpTitle: 'Document the release workflow',
    wpStatus: 'Complete',
    wpPriority: 'Low',
  });
});
