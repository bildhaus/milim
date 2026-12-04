import React from 'react';
import {act, create, type ReactTestRenderer} from 'react-test-renderer';
import {AppState} from 'react-native';
import {useMilimController} from '../src/controller/useMilimController';
import * as client from '../src/control/client';
import * as cache from '../src/storage/cache';
import type {ControlEventV1, TimelineItemV1, TimelinePageV1} from '../src/control/types';

jest.mock('react-native', () => ({
  AppState: {
    currentState: 'active',
    addEventListener: jest.fn(() => ({remove: jest.fn()})),
  },
  Platform: {OS: 'ios'},
}));
jest.mock('../src/appearance', () => ({
  cleanupAppearanceBackgrounds: jest.fn(),
  fetchAppearanceBackground: jest.fn(),
}));
jest.mock('../src/attachments', () => ({prepareWireAttachments: jest.fn()}));
jest.mock('../src/discovery', () => ({discoverMilimHosts: jest.fn(async () => [])}));
jest.mock('../src/storage/secure', () => ({
  readDeviceCredential: jest.fn(async () => 'key-a'),
}));
jest.mock('../src/storage/cache', () => ({
  listHosts: jest.fn(),
  randomHex: jest.fn(),
  readDraft: jest.fn(async () => ''),
  saveDraft: jest.fn(),
  saveHost: jest.fn(),
  readTimelineTail: jest.fn(async () => null),
  saveTimelineTail: jest.fn(),
}));
jest.mock('../src/control/client', () => ({
  ...jest.requireActual('../src/control/client'),
  fetchBootstrap: jest.fn(),
  fetchTimeline: jest.fn(),
  sendCommand: jest.fn(),
  connectControlSocket: jest.fn(),
  verifyHostEndpoint: jest.fn(),
}));

type Query = {tail?: number; afterSeq?: number; beforeSeq?: number};
interface PendingFetch {
  threadId: string;
  query: Query;
  resolve(page: TimelinePageV1): void;
  reject(error: Error): void;
}

const pendingFetches: PendingFetch[] = [];
let deliverEvent: (event: ControlEventV1) => void = () => {};
let controller: ReturnType<typeof useMilimController>;
let renderer: ReactTestRenderer;
let consoleError: jest.SpyInstance;

function Harness() {
  controller = useMilimController();
  return null;
}

function item(threadId: string, seq: number, type = 'message'): TimelineItemV1 {
  return {
    id: `${threadId}-${seq}`,
    thread_id: threadId,
    epoch: 'epoch',
    seq,
    run_id: 'run-1',
    type,
    data: {text: `item ${seq}`},
    created_at_ms: seq,
  };
}

function page(threadId: string, seqs: number[], overrides: Partial<TimelinePageV1> = {}): TimelinePageV1 {
  return {
    thread_id: threadId,
    epoch: 'epoch',
    first_seq: seqs[0] ?? null,
    last_seq: seqs[seqs.length - 1] ?? null,
    has_older: false,
    has_newer: false,
    before_seq: null,
    after_seq: null,
    items: seqs.map(seq => item(threadId, seq)),
    ...overrides,
  };
}

function appended(threadId: string, seq: number, type = 'message'): ControlEventV1 {
  return {
    event_id: `event-${threadId}-${seq}`,
    host_id: 'a',
    thread_id: threadId,
    epoch: 'epoch',
    seq,
    type: 'timeline.appended',
    data: {item: item(threadId, seq, type)} as never,
  };
}

async function flush() {
  await act(async () => {
    for (let i = 0; i < 50; i++) await Promise.resolve();
  });
}

/** Resolves the oldest in-flight timeline request matching `match`. */
async function answer(match: (request: PendingFetch) => boolean, response: TimelinePageV1) {
  const index = pendingFetches.findIndex(match);
  if (index < 0) throw new Error('No matching timeline request is in flight.');
  const [request] = pendingFetches.splice(index, 1);
  await act(async () => request.resolve(response));
  await flush();
}

const seqs = () => controller.hot.get().timeline?.items.map(entry => entry.seq) ?? [];

beforeEach(async () => {
  const originalError = console.error;
  consoleError = jest.spyOn(console, 'error').mockImplementation((message, ...args) => {
    if (String(message).startsWith('react-test-renderer is deprecated.')) return;
    originalError(message, ...args);
  });
  jest.useFakeTimers();
  jest.clearAllMocks();
  pendingFetches.length = 0;
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    requestAnimationFrame: (cb: () => void) => setTimeout(cb, 16),
    cancelAnimationFrame: clearTimeout,
  });
  AppState.currentState = 'active';
  jest.mocked(cache.listHosts).mockResolvedValue([
    {
      hostId: 'a',
      displayName: 'a',
      protocol: {min: 1, max: 1},
      candidates: ['http://a'],
      lastSuccessfulUrl: 'http://a',
      lastConnectedAt: 0,
    },
  ]);
  jest.mocked(client.verifyHostEndpoint).mockResolvedValue(undefined);
  jest.mocked(client.fetchBootstrap).mockResolvedValue({
    host_id: 'a',
    host_name: 'a',
    protocol: {min: 1, max: 1},
    capabilities: {},
    threads: [
      {id: 'thread-a', archived_at_ms: null},
      {id: 'thread-b', archived_at_ms: null},
    ],
    active_runs: [],
  } as never);
  jest.mocked(client.fetchTimeline).mockImplementation(
    (_url, _key, threadId, query = {}) =>
      new Promise<TimelinePageV1>((resolve, reject) => {
        pendingFetches.push({threadId, query, resolve, reject});
      }),
  );
  jest.mocked(client.connectControlSocket).mockImplementation(async (_url, _key, onEvent) => {
    deliverEvent = onEvent;
    return {close: jest.fn()} as never;
  });
  await act(async () => {
    renderer = create(React.createElement(Harness));
  });
  await flush();
  // Connecting selects thread-a and loads its tail: items 1 and 2.
  await answer(request => request.threadId === 'thread-a', page('thread-a', [1, 2]));
  expect(seqs()).toEqual([1, 2]);
  expect(pendingFetches).toHaveLength(0);
});

afterEach(async () => {
  await act(async () => renderer.unmount());
  consoleError.mockRestore();
  jest.useRealTimers();
});

test('selecting another thread refreshes it even while the previous refresh is in flight', async () => {
  let refreshA!: Promise<void>;
  await act(async () => {
    refreshA = controller.refreshTimeline('after');
  });
  expect(pendingFetches.map(request => request.threadId)).toEqual(['thread-a']);

  await act(async () => controller.setSelectedThreadId('thread-b'));
  await flush();

  // The refresh for thread-a is still pending, and thread-b got its own request.
  expect(pendingFetches.map(request => [request.threadId, request.query])).toEqual([
    ['thread-a', {afterSeq: 2}],
    ['thread-b', {tail: 150}],
  ]);
  await answer(request => request.threadId === 'thread-b', page('thread-b', [1, 2, 3]));
  expect(controller.hot.get().timeline?.threadId).toBe('thread-b');
  expect(seqs()).toEqual([1, 2, 3]);

  // The late answer for the thread that is no longer selected is discarded.
  await answer(request => request.threadId === 'thread-a', page('thread-a', [3]));
  await refreshA;
  expect(controller.hot.get().timeline?.threadId).toBe('thread-b');
  expect(seqs()).toEqual([1, 2, 3]);
});

test('a refresh for a newly selected thread does not reuse the previous thread\'s cursor', async () => {
  // Hold the cache read so the old replica is still in place when the refresh starts.
  let releaseCache!: (value: null) => void;
  jest.mocked(cache.readTimelineTail).mockReturnValueOnce(
    new Promise(resolve => {
      releaseCache = resolve;
    }),
  );
  await act(async () => controller.setSelectedThreadId('thread-b'));
  await act(async () => {
    void controller.refreshTimeline('after');
  });

  expect(pendingFetches.map(request => [request.threadId, request.query])).toEqual([
    ['thread-b', {tail: 150}],
  ]);
  await act(async () => releaseCache(null));
  await answer(request => request.threadId === 'thread-b', page('thread-b', [7, 8]));
  expect(seqs()).toEqual([7, 8]);
});

test('requests for the same thread and mode are still shared', async () => {
  let first!: Promise<void>;
  let second!: Promise<void>;
  await act(async () => {
    first = controller.refreshTimeline('after');
    second = controller.refreshTimeline('after');
  });
  expect(second).toBe(first);
  expect(pendingFetches).toHaveLength(1);
  await answer(() => true, page('thread-a', []));
});

test('a live event applied during a refresh survives the older page', async () => {
  await act(async () => {
    void controller.refreshTimeline('after');
  });
  expect(pendingFetches[0].query).toEqual({afterSeq: 2});

  // The run's final item arrives over the socket while the page is in flight.
  await act(async () => {
    deliverEvent(appended('thread-a', 3, 'run_status'));
    jest.advanceTimersByTime(16);
  });
  expect(seqs()).toEqual([1, 2, 3]);

  // The page was read before that item existed.
  await answer(() => true, page('thread-a', []));
  expect(seqs()).toEqual([1, 2, 3]);
  expect(controller.hot.get().timeline?.lastSeq).toBe(3);
  expect(controller.hot.get().timeline?.items[2].type).toBe('run_status');
});

test('a live event applied during a tail reload is kept after the tail', async () => {
  await act(async () => {
    void controller.refreshTimeline('tail');
  });
  await act(async () => {
    deliverEvent(appended('thread-a', 3));
    deliverEvent(appended('thread-a', 4));
    jest.advanceTimersByTime(16);
  });
  expect(seqs()).toEqual([1, 2, 3, 4]);

  await answer(() => true, page('thread-a', [1, 2]));
  expect(seqs()).toEqual([1, 2, 3, 4]);
  expect(controller.hot.get().timeline?.lastSeq).toBe(4);
});

test('a page that already contains the live event is merged without duplicates', async () => {
  await act(async () => {
    void controller.refreshTimeline('after');
  });
  await act(async () => {
    deliverEvent(appended('thread-a', 3));
    jest.advanceTimersByTime(16);
  });

  await answer(() => true, page('thread-a', [3, 4]));
  expect(seqs()).toEqual([1, 2, 3, 4]);
});

test('a gap reported during a refresh still leads to a tail reload', async () => {
  await act(async () => {
    void controller.refreshTimeline('after');
  });
  // Item 5 skips 3 and 4, so the replica asks for an authoritative tail.
  await act(async () => {
    deliverEvent(appended('thread-a', 5));
    jest.advanceTimersByTime(16);
  });
  expect(controller.hot.get().timeline?.needsTailRefresh).toBe(true);

  // The page in flight was read before the gap and does not cover it.
  await answer(request => request.query.afterSeq === 2, page('thread-a', []));
  expect(controller.hot.get().timeline?.needsTailRefresh).toBe(true);

  while (pendingFetches.length) {
    expect(pendingFetches[0].query).toEqual({tail: 150});
    await answer(() => true, page('thread-a', [1, 2, 3, 4, 5]));
  }
  expect(seqs()).toEqual([1, 2, 3, 4, 5]);
  expect(controller.hot.get().timeline?.needsTailRefresh).toBe(false);
});
