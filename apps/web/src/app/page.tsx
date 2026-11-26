'use client';

import dynamic from 'next/dynamic';

// The OSDK client and OAuth flow need the browser.
const TodoApp = dynamic(
  () => import('../components/TodoApp').then((mod) => mod.TodoApp),
  { ssr: false, loading: () => <p>Loading…</p> },
);

export default function Index() {
  return <TodoApp />;
}
