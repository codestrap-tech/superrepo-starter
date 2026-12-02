import {
  defineCreateObjectAction,
  defineModifyObjectAction,
  defineObject,
} from '@osdk/maker';
import type { ActionType, ObjectTypeDefinition } from '@osdk/maker';

export const wpTask: ObjectTypeDefinition = defineObject({
  apiName: 'wpTask',
  displayName: 'wpTask',
  pluralDisplayName: 'wpTasks',
  titlePropertyApiName: 'wpTitle',
  primaryKeyPropertyApiName: 'wpId',
  properties: {
    wpId: { type: 'string', displayName: 'ID' },
    wpTitle: { type: 'string', displayName: 'Title' },
    wpStatus: { type: 'string', displayName: 'Status' },
    wpPriority: { type: 'string', displayName: 'Priority' },
  },
  editsEnabled: true,
  includeEmptyBackingDatasource: true,
});

export const createTaskAction: ActionType = defineCreateObjectAction({
  objectType: wpTask,
  apiName: 'wp-create-task',
  displayName: 'Create task',
  primaryKeyOption: 'userInput',
});

export const updateTaskAction: ActionType = defineModifyObjectAction({
  objectType: wpTask,
  apiName: 'wp-update-task',
  displayName: 'Update task',
  parameterConfiguration: {
    objectToModifyParameter: { displayName: 'Task to update' },
  },
});
