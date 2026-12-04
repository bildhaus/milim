import React from 'react';
import {createHmac} from 'crypto';
import {act, create, type ReactTestRenderer} from 'react-test-renderer';
import {AppState} from 'react-native';
import {useMilimController} from '../src/controller/useMilimController';
import {
  HostVerificationError,
  expireVerifiedEndpoints,
  forgetVerifiedEndpoints,
} from '../src/control/hostVerification';
import * as cache from '../src/storage/cache';
import * as discovery from '../src/discovery';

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
  readDeviceCredential: jest.fn(async () => mockKey),
  removeDeviceCredential: jest.fn(),
}));
jest.mock('../src/storage/cache', () => ({
  listHosts: jest.fn(),
  randomHex: jest.fn(),
  readDraft: jest.fn(async () => ''),
  removeHost: jest.fn(),
  saveDraft: jest.fn(),
  saveHost: jest.fn(),
  readTimelineTail: jest.fn(async () => null),
  saveTimelineTail: jest.fn(),
}));

const mockKey = 'mobile-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
const HOST = 'host-a';
const HOME = 'http://192.168.1.20:7378';
const NEARBY = 'http://192.168.1.66:7378';

type FetchInit = {method?: string; body?: string; headers?: Record<string, string>};
type Handler = (path: string, init: FetchInit) => Response | Promise<Response>;

function response(status: number, body?: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => (body === undefined ? '' : JSON.stringify(body)),
  } as unknown as Response;
}

const bootstrap = {
  host_id: HOST,
  host_name: 'Desk',
  protocol: {min: 1, max: 1},
  capabilities: {},
  threads: [{id: 'thread-a', archived_at_ms: null}],
  active_runs: [],
};
const emptyPage = {
  thread_id: 'thread-a',
  epoch: 'epoch',
  items: [],
  has_older: false,
  has_newer: false,
  first_seq: null,
  last_seq: null,
};

function control(path: string): Response {
  if (path === '/control/v1/bootstrap') return response(200, bootstrap);
  if (path === '/control/v1/socket-ticket') {
    return response(200, {ticket: 'ticket-1', expires_in_seconds: 30});
  }
  if (path.startsWith('/control/v1/threads/')) return response(200, emptyPage);
  if (path === '/control/v1/commands') {
    return response(200, {command_id: 'c', status: 'accepted', data: null});
  }
  if (path === '/mobile/device') return response(200, {revoked: true});
  return response(404);
}

/** The paired desktop: proves the key with Node's HMAC, then requires the bearer. */
const pairedDesktop: Handler = (path, init) => {
  if (path === '/mobile/hello') {
    const request = JSON.parse(init.body ?? '{}') as {key_id: string; client_nonce: string};
    const serverNonce = 'c3'.repeat(32);
    return response(200, {
      host_id: HOST,
      server_nonce: serverNonce,
      proof: createHmac('sha256', mockKey)
        .update(
          ['milim-hello-v1', HOST, request.key_id, request.client_nonce, serverNonce].join('\n'),
        )
        .digest('hex'),
    });
  }
  if (init.headers?.Authorization !== `Bearer ${mockKey}`) return response(401);
  return control(path);
};

/** Claims to be the paired desktop and accepts anything, but does not hold the key. */
const impostor: Handler = path =>
  path === '/mobile/hello'
    ? response(200, {host_id: HOST, server_nonce: 'c3'.repeat(32), proof: 'ab'.repeat(32)})
    : control(path);

/** A desktop from before the handshake existed: it still accepts a bearer key. */
const olderDesktop: Handler = path => (path === '/mobile/hello' ? response(404) : control(path));

const unreachable: Handler = () => {
  throw new TypeError('Network request failed');
};

const network = new Map<string, Handler>();
const mockFetch = jest.fn(async (url: string, init: FetchInit = {}) => {
  const origin = /^https?:\/\/[^/]+/.exec(url)![0];
  const handler = network.get(origin) ?? unreachable;
  return handler(url.slice(origin.length).split('?')[0], init);
});
const requestsTo = (origin: string) =>
  mockFetch.mock.calls
    .filter(([url]) => url.startsWith(origin))
    .map(([url]) => url.slice(origin.length).split('?')[0]);
const keyWasSentTo = (origin: string) =>
  mockFetch.mock.calls.some(
    ([url, init]) => url.startsWith(origin) && JSON.stringify([url, init]).includes(mockKey),
  );

class FakeWebSocket {
  static opened: FakeWebSocket[] = [];
  onmessage: unknown = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  close = jest.fn();
  constructor(readonly url: string) {
    FakeWebSocket.opened.push(this);
  }
}

const originalFetch = globalThis.fetch;
const originalWebSocket = globalThis.WebSocket;
let controller: ReturnType<typeof useMilimController>;
let renderer: ReactTestRenderer | null = null;
let consoleError: jest.SpyInstance;

function Harness() {
  controller = useMilimController();
  return null;
}

async function flush() {
  await act(async () => {
    for (let i = 0; i < 200; i++) await Promise.resolve();
  });
}

async function mount() {
  await act(async () => {
    renderer = create(React.createElement(Harness));
  });
  await flush();
}

beforeEach(() => {
  const originalError = console.error;
  consoleError = jest.spyOn(console, 'error').mockImplementation((message, ...args) => {
    if (String(message).startsWith('react-test-renderer is deprecated.')) return;
    originalError(message, ...args);
  });
  jest.useFakeTimers();
  jest.clearAllMocks();
  network.clear();
  FakeWebSocket.opened.length = 0;
  forgetVerifiedEndpoints();
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    fetch: mockFetch,
    WebSocket: FakeWebSocket,
    requestAnimationFrame: (cb: () => void) => setTimeout(cb, 16),
    cancelAnimationFrame: clearTimeout,
  });
  AppState.currentState = 'active';
  jest.mocked(cache.listHosts).mockResolvedValue([
    {
      hostId: HOST,
      displayName: 'Desk',
      protocol: {min: 1, max: 1},
      candidates: [HOME],
      lastSuccessfulUrl: HOME,
      lastConnectedAt: 0,
    },
  ]);
  jest.mocked(discovery.discoverMilimHosts).mockResolvedValue([]);
});

afterEach(async () => {
  if (renderer) await act(async () => renderer!.unmount());
  renderer = null;
  consoleError.mockRestore();
  jest.useRealTimers();
});

afterAll(() => {
  Object.assign(globalThis, {fetch: originalFetch, WebSocket: originalWebSocket});
});

test('the saved desktop proves the key before bootstrap and the socket ticket carry it', async () => {
  network.set(HOME, pairedDesktop);
  await mount();

  expect(controller.status).toBe('online');
  expect(requestsTo(HOME).slice(0, 3)).toEqual([
    '/mobile/hello',
    '/control/v1/bootstrap',
    '/control/v1/socket-ticket',
  ]);
  const [helloUrl, helloInit] = mockFetch.mock.calls[0];
  expect(JSON.stringify([helloUrl, helloInit])).not.toContain(mockKey);
  expect(FakeWebSocket.opened[0].url).toBe('ws://192.168.1.20:7378/control/v1/ws?ticket=ticket-1');
});

test('a nearby advertisement that copies the host ID never receives the key', async () => {
  network.set(NEARBY, impostor);
  jest
    .mocked(discovery.discoverMilimHosts)
    .mockResolvedValue([{name: 'Desk', hostId: HOST, endpoint: NEARBY}]);
  await mount();

  expect(requestsTo(NEARBY)).toEqual(['/mobile/hello']);
  expect(keyWasSentTo(NEARBY)).toBe(false);
  expect(controller.status).toBe('offline');
  expect(controller.lastError).toContain('pairing key was not sent');
  expect(FakeWebSocket.opened).toHaveLength(0);
});

test('an advertisement without a host ID, or for another desktop, is not contacted', async () => {
  network.set(NEARBY, impostor);
  network.set('http://192.168.1.67:7378', impostor);
  jest.mocked(discovery.discoverMilimHosts).mockResolvedValue([
    {name: 'Desk', hostId: null, endpoint: NEARBY},
    {name: 'Desk', hostId: 'host-b', endpoint: 'http://192.168.1.67:7378'},
  ]);
  await mount();

  expect(requestsTo(NEARBY)).toEqual([]);
  expect(requestsTo('http://192.168.1.67:7378')).toEqual([]);
  expect(controller.status).toBe('offline');
});

test('a matching advertisement is used once it proves the key', async () => {
  network.set(NEARBY, pairedDesktop);
  jest
    .mocked(discovery.discoverMilimHosts)
    .mockResolvedValue([{name: 'Desk', hostId: HOST, endpoint: NEARBY}]);
  await mount();

  expect(controller.status).toBe('online');
  expect(requestsTo(NEARBY).slice(0, 2)).toEqual(['/mobile/hello', '/control/v1/bootstrap']);
  expect(controller.activeHost?.lastSuccessfulUrl).toBe(NEARBY);
});

test('another machine at the saved address on a different network never receives the key', async () => {
  network.set(HOME, impostor);
  await mount();

  expect(requestsTo(HOME)).toEqual(['/mobile/hello']);
  expect(keyWasSentTo(HOME)).toBe(false);
  expect(controller.status).toBe('offline');
});

test('an older desktop is refused with an update message instead of being sent the key', async () => {
  network.set(HOME, olderDesktop);
  network.set(NEARBY, olderDesktop);
  jest
    .mocked(discovery.discoverMilimHosts)
    .mockResolvedValue([{name: 'Desk', hostId: HOST, endpoint: NEARBY}]);
  await mount();

  expect(requestsTo(HOME)).toEqual(['/mobile/hello']);
  expect(requestsTo(NEARBY)).toEqual(['/mobile/hello']);
  expect(keyWasSentTo(HOME)).toBe(false);
  expect(keyWasSentTo(NEARBY)).toBe(false);
  expect(controller.status).toBe('offline');
  expect(controller.lastError).toContain('Update milim on your desktop');
});

test('a verification failure is reported in preference to an address that did not answer', async () => {
  jest.mocked(cache.listHosts).mockResolvedValue([
    {
      hostId: HOST,
      displayName: 'Desk',
      protocol: {min: 1, max: 1},
      candidates: [HOME, 'https://desk.tailnet-1234.ts.net'],
      lastSuccessfulUrl: HOME,
      lastConnectedAt: 0,
    },
  ]);
  network.set(HOME, olderDesktop);
  await mount();

  expect(requestsTo('https://desk.tailnet-1234.ts.net')).toEqual(['/mobile/hello']);
  expect(controller.lastError).toContain('Update milim on your desktop');
});

test('returning to the foreground verifies again before the key is sent', async () => {
  network.set(HOME, pairedDesktop);
  await mount();
  const listener = jest.mocked(AppState.addEventListener).mock.calls[0][1];
  await act(async () => {
    AppState.currentState = 'background';
    listener('background');
  });
  await flush();

  // The phone comes back on another network, where the address is someone else's.
  mockFetch.mockClear();
  network.set(HOME, impostor);
  await act(async () => {
    AppState.currentState = 'active';
    listener('active');
  });
  await flush();

  expect(requestsTo(HOME)).toEqual(['/mobile/hello']);
  expect(keyWasSentTo(HOME)).toBe(false);
  expect(controller.status).toBe('offline');
});

test('a command is not sent, and not left uncertain, when the desktop stops verifying', async () => {
  network.set(HOME, pairedDesktop);
  await mount();
  expireVerifiedEndpoints();
  mockFetch.mockClear();
  network.set(HOME, impostor);

  let failure: unknown;
  await act(async () => {
    failure = await controller.command('turn.stop', null, 'thread-a').catch(error => error);
  });

  expect(failure).toBeInstanceOf(HostVerificationError);
  expect(requestsTo(HOME)).toEqual(['/mobile/hello']);
  expect(keyWasSentTo(HOME)).toBe(false);
  expect(controller.pendingRetry).toBeNull();
});

test('a desktop that silently stops answering is noticed without a socket close', async () => {
  network.set(HOME, pairedDesktop);
  await mount();
  expect(controller.status).toBe('online');
  await act(async () => {
    jest.advanceTimersByTime(20_000);
  });
  await flush();
  expect(controller.status).toBe('online');

  network.delete(HOME);
  await act(async () => {
    jest.advanceTimersByTime(20_000);
  });
  await flush();
  // One lost probe is tolerated.
  expect(controller.status).toBe('online');
  await act(async () => {
    jest.advanceTimersByTime(20_000);
  });
  await flush();

  expect(controller.status).toBe('offline');
  expect(controller.lastError).toContain('unreachable');
  expect(FakeWebSocket.opened[0].close).toHaveBeenCalled();

  // The existing reconnect path takes over.
  network.set(HOME, pairedDesktop);
  await act(async () => {
    jest.advanceTimersByTime(1_000);
  });
  await flush();
  expect(controller.status).toBe('online');
});

test('a connected address that starts answering as another machine is dropped at once', async () => {
  network.set(HOME, pairedDesktop);
  await mount();
  mockFetch.mockClear();
  network.set(HOME, impostor);
  await act(async () => {
    jest.advanceTimersByTime(20_000);
  });
  await flush();

  expect(controller.status).toBe('offline');
  expect(keyWasSentTo(HOME)).toBe(false);
});

test('removing a host revokes it only on a desktop that still verifies', async () => {
  network.set(HOME, pairedDesktop);
  await mount();
  expireVerifiedEndpoints();
  mockFetch.mockClear();
  network.set(HOME, impostor);

  await act(async () => {
    await controller.removeHost();
  });

  expect(requestsTo(HOME)).not.toContain('/mobile/device');
  expect(keyWasSentTo(HOME)).toBe(false);
  expect(cache.removeHost).toHaveBeenCalledWith(HOST);
});
