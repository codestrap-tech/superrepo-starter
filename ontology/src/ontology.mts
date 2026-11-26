import {
  defineCreateObjectAction,
  defineModifyObjectAction,
  defineObject,
} from '@osdk/maker';
import type { ActionType, ObjectTypeDefinition } from '@osdk/maker';

export const Task: ObjectTypeDefinition = defineObject({
  apiName: 'task',
  displayName: 'Task',
  pluralDisplayName: 'Tasks',
  titlePropertyApiName: 'title',
  primaryKeyPropertyApiName: 'id',
  properties: {
    id: { type: 'string', displayName: 'ID' },
    title: { type: 'string', displayName: 'Title' },
    status: { type: 'string', displayName: 'Status' },
    priority: { type: 'string', displayName: 'Priority' },
  },
  editsEnabled: true,
  includeEmptyBackingDatasource: true,
});

export const createTaskAction: ActionType = defineCreateObjectAction({
  objectType: Task,
  apiName: 'create-task',
  displayName: 'Create task',
  primaryKeyOption: 'userInput',
});

export const updateTaskAction: ActionType = defineModifyObjectAction({
  objectType: Task,
  apiName: 'update-task',
  displayName: 'Update task',
  parameterConfiguration: {
    objectToModifyParameter: { displayName: 'Task to update' },
  },
});
