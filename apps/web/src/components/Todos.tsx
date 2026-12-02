'use client';

import { useState } from 'react';
import { wpCreateTask, wpTask, wpUpdateTask } from '@ontology/sdk';
import type { Osdk } from '@osdk/client';
import { useOsdkAction, useOsdkObjects } from '@osdk/react';
import css from './Todos.module.css';

const COMPLETE = 'Complete';

export function Todos() {
  const tasks = useOsdkObjects(wpTask, { pageSize: 50, streamUpdates: true });
  const create = useOsdkAction(wpCreateTask);
  const update = useOsdkAction(wpUpdateTask);
  const [title, setTitle] = useState('');
  const [error, setError] = useState<string>();

  async function run(action: () => Promise<unknown>) {
    setError(undefined);
    try {
      await action();
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    }
  }

  const addTask = () =>
    run(async () => {
      await create.applyAction({
        wpId: `TASK-${crypto.randomUUID().slice(0, 8)}`,
        wpTitle: title.trim(),
        wpStatus: 'To do',
        wpPriority: 'Medium',
      });
      setTitle('');
    });

  const completeTask = (item: Osdk.Instance<wpTask>) =>
    run(() =>
      update.applyAction({ objectToModifyParameter: item, wpStatus: COMPLETE }),
    );

  return (
    <section className={css.stack}>
      <form
        className={css.row}
        onSubmit={(event) => {
          event.preventDefault();
          if (title.trim()) void addTask();
        }}
      >
        <input
          aria-label="New task title"
          placeholder="What needs doing?"
          maxLength={500}
          value={title}
          onChange={(event) => setTitle(event.currentTarget.value)}
        />
        <button type="submit" disabled={!title.trim() || create.isPending}>
          Add task
        </button>
      </form>

      {error && (
        <p role="alert" className={css.error}>
          {error}
        </p>
      )}

      {tasks.isLoading ? (
        <p role="status">Loading tasks…</p>
      ) : tasks.error ? (
        <p role="alert" className={css.error}>
          Unable to load tasks: {String(tasks.error)}
        </p>
      ) : (
        <table className={css.table}>
          <thead>
            <tr>
              <th>ID</th>
              <th>Title</th>
              <th>Status</th>
              <th>Priority</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {tasks.data?.length ? (
              tasks.data.map((item) => (
                <tr key={item.$primaryKey}>
                  <td>{item.wpId}</td>
                  <td>{item.wpTitle}</td>
                  <td>{item.wpStatus ?? '-'}</td>
                  <td>{item.wpPriority ?? '-'}</td>
                  <td>
                    <button
                      disabled={update.isPending || item.wpStatus === COMPLETE}
                      onClick={() => void completeTask(item)}
                    >
                      Mark complete
                    </button>
                  </td>
                </tr>
              ))
            ) : (
              <tr>
                <td colSpan={5}>No tasks yet. Add the first one above.</td>
              </tr>
            )}
          </tbody>
        </table>
      )}
    </section>
  );
}
