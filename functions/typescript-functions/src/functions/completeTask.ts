import { task } from '@ontology/sdk';
import type { Client, Osdk } from '@osdk/client';
import { createEditBatch, UserFacingError } from '@osdk/functions';
import type { Edits } from '@osdk/functions';

export const COMPLETE = 'Complete';

type OntologyEdit = Edits.Object<task>;

/**
 * Marks a task complete. The rule lives here, not in the app, so every caller
 * gets it: a task can only be completed once.
 */
function completeTask(
  client: Client,
  taskToComplete: Osdk.Instance<task>,
): OntologyEdit[] {
  if (taskToComplete.status === COMPLETE) {
    throw new UserFacingError(
      `${taskToComplete.title ?? taskToComplete.$primaryKey} is already complete`,
    );
  }

  const batch = createEditBatch<OntologyEdit>(client);
  batch.update(taskToComplete, { status: COMPLETE });
  return batch.getEdits();
}

export const config = {
  apiName: 'completeTask',
};

export default completeTask;
