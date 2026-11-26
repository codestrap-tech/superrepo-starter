import { task } from '@ontology/sdk';
import { createSeed } from './$createSeed.mjs';

export default createSeed((seed) => {
  seed.create(task, {
    id: 'TASK-101',
    title: 'Add keyboard shortcuts',
    status: 'To do',
    priority: 'High',
  });
  seed.create(task, {
    id: 'TASK-102',
    title: 'Improve empty states',
    status: 'In progress',
    priority: 'Medium',
  });
  seed.create(task, {
    id: 'TASK-103',
    title: 'Document the release workflow',
    status: 'Complete',
    priority: 'Low',
  });
});
