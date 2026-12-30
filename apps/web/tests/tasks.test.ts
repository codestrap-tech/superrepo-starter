import assert from 'node:assert/strict';
import { test } from 'node:test';
import { configureLocalOntology } from '../local-ontology';
import { GET, POST } from '../src/app/api/tasks/route';
import { PATCH } from '../src/app/api/tasks/[id]/route';
import type { TaskList } from '../src/server/tasks/task-dao';

process.env.NEXT_PUBLIC_FOUNDRY_STACK_URL = configureLocalOntology();
process.env.NEXT_PUBLIC_ONTOLOGY_RID = 'ri.ontology.main.ontology.0';

function request(
  method: string,
  body?: unknown,
  token: string | null = 'test-user',
) {
  return new Request('http://localhost/api/tasks/', {
    method,
    headers: token ? { 'x-foundry-access-token': token } : {},
    body: JSON.stringify(body),
  });
}

function complete(id: string, operation = 'complete') {
  return PATCH(request('PATCH', { operation }), {
    params: Promise.resolve({ id }),
  });
}

async function list(): Promise<TaskList> {
  const response = await GET(request('GET'));
  assert.equal(response.status, 200);
  assert.match(response.headers.get('cache-control') ?? '', /no-store/);
  return (await response.json()).data;
}

async function create(title: string): Promise<string> {
  const response = await POST(
    request('POST', { title, status: 'Complete', priority: 'High' }),
  );
  assert.equal(response.status, 201);
  return (await response.json()).data.id;
}

test('the local preview serves seeded tasks before the first write', async () => {
  assert.ok((await list()).length > 0);
});

test('all task routes require a Foundry token', async () => {
  const responses = await Promise.all([
    GET(request('GET', undefined, null)),
    POST(request('POST', { title: 'Unauthorized' }, null)),
    PATCH(request('PATCH', { operation: 'complete' }, null), {
      params: Promise.resolve({ id: 'TASK-101' }),
    }),
  ]);
  for (const response of responses) assert.equal(response.status, 401);
});

test('rejects invalid titles, unsupported operations and unknown tasks', async () => {
  for (const title of [' ', 42, 'x'.repeat(501)]) {
    assert.equal((await POST(request('POST', { title }))).status, 400);
  }
  assert.equal((await complete('TASK-101', 'delete')).status, 400);
  assert.equal((await complete('missing-task')).status, 404);
});

test('creates and completes a task once through the ontology', async () => {
  const id = await create('  Check the API  ');
  const task = {
    id,
    title: 'Check the API',
    status: 'To do',
    priority: 'Medium',
  };
  assert.deepEqual(
    (await list()).find((row) => row.id === id),
    task,
  );
  assert.equal((await complete(id)).status, 200);
  assert.equal((await complete(id)).status, 409);
  assert.deepEqual(
    (await list()).find((row) => row.id === id),
    { ...task, status: 'Complete' },
  );
});

test('concurrent requests use their own Foundry credentials', async (t) => {
  const fetch = globalThis.fetch;
  t.mock.method(
    globalThis,
    'fetch',
    async (...args: Parameters<typeof fetch>) => {
      const req = new Request(...args);
      if (req.headers.get('authorization') === 'Bearer reader')
        return fetch(req);
      return Response.json(
        { errorCode: 'PERMISSION_DENIED', errorName: 'Forbidden' },
        { status: 403 },
      );
    },
  );
  const [allowed, denied] = await Promise.all([
    GET(request('GET', undefined, 'reader')),
    GET(request('GET', undefined, 'restricted')),
  ]);
  assert.equal(allowed.status, 200);
  assert.equal(denied.status, 403);
  assert.deepEqual(await denied.json(), { error: 'Foundry denied access.' });
});

test('lists new tasks beyond the first ontology page', async () => {
  const ids: string[] = [];
  for (let i = 0; i < 51; i++) ids.push(await create('Page test ' + i));
  const rows = await list();
  assert.equal(rows.filter((row) => ids.includes(row.id)).length, ids.length);
});
