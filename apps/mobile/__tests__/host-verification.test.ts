import {createHmac} from 'crypto';
import {
  ensureEndpointVerified,
  fetchBootstrap,
  normalizeEndpoint,
  revokeOwnDevice,
  sendCommand,
  verifyHostEndpoint,
} from '../src/control/client';
import {
  HOST_VERIFICATION_TTL_MS,
  HostVerificationError,
  createClientNonce,
  deriveClientNonce,
  expireVerifiedEndpoints,
  forgetVerifiedEndpoints,
  helloKeyId,
  helloProof,
  setHostVerificationEntropy,
} from '../src/control/hostVerification';

const KEY = 'mobile-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
const HOST = 'host-fixture';
const ENDPOINT = 'http://192.168.1.20:7378';

const originalFetch = globalThis.fetch;
const mockFetch = jest.fn();

type FetchInit = {method?: string; body?: string; headers?: Record<string, string>};

function response(status: number, body?: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => (body === undefined ? '' : JSON.stringify(body)),
  } as unknown as Response;
}

/** A desktop that holds `deviceKey`, implemented with Node's own HMAC. */
function desktop(deviceKey: string, hostId = HOST) {
  return async (url: string, init: FetchInit = {}) => {
    if (url.endsWith('/mobile/hello')) {
      const request = JSON.parse(init.body ?? '{}') as {key_id: string; client_nonce: string};
      const serverNonce = 'c3'.repeat(32);
      const proof = createHmac('sha256', deviceKey)
        .update(
          ['milim-hello-v1', hostId, request.key_id, request.client_nonce, serverNonce].join('\n'),
        )
        .digest('hex');
      return response(200, {host_id: hostId, server_nonce: serverNonce, proof});
    }
    if (init.headers?.Authorization !== `Bearer ${deviceKey}`) return response(401);
    return response(200, {host_id: hostId, status: 'accepted'});
  };
}

const callsTo = (suffix: string) =>
  mockFetch.mock.calls.filter(([url]) => String(url).endsWith(suffix));
const callsWithKey = () =>
  mockFetch.mock.calls.filter(([, init]) => JSON.stringify(init ?? {}).includes(KEY));

beforeEach(() => {
  mockFetch.mockReset();
  Object.assign(globalThis, {fetch: mockFetch});
  forgetVerifiedEndpoints();
});

afterAll(() => {
  Object.assign(globalThis, {fetch: originalFetch});
});

describe('handshake wire values', () => {
  test('match the fixture asserted by the desktop implementation', () => {
    // crates/milim-server/src/companion.rs asserts the same two values.
    const keyId = helloKeyId(KEY);
    expect(keyId).toBe('5dca0a11e97733af6f0993d068832e62dda7330cc810f53a840c3a99d2b0352a');
    expect(helloProof(KEY, HOST, keyId, '11'.repeat(32), '22'.repeat(32))).toBe(
      '924a6589d89f1b2958f90ad67cb3ef5fe8820b615c847ea48b8a142e1c6f003b',
    );
  });

  test('send a public key ID and a fresh nonce, never the key', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);

    const [first, second] = callsTo('/mobile/hello').map(([url, init]) => ({
      url,
      init: init as FetchInit,
      body: JSON.parse((init as FetchInit).body!) as Record<string, string>,
    }));
    expect(first.url).toBe(`${ENDPOINT}/mobile/hello`);
    expect(first.init.method).toBe('POST');
    expect(first.init.headers?.Authorization).toBeUndefined();
    expect(Object.keys(first.body).sort()).toEqual(['client_nonce', 'key_id']);
    expect(first.body.key_id).toBe(helloKeyId(KEY));
    expect(first.body.client_nonce).toMatch(/^[0-9a-f]{64}$/);
    expect(second.body.client_nonce).not.toBe(first.body.client_nonce);
    expect(callsWithKey()).toHaveLength(0);
  });

  test('derive the nonce from OS randomness mixed through the device key', async () => {
    expect(deriveClientNonce(KEY, '33'.repeat(32), 1_700_000_000_000, 7)).toBe(
      'ba25635eeec157c685f053739a4ec3cd8b4ba2b74a75f2b0623d9a254d378cae',
    );
    expect(deriveClientNonce('mobile-other', '33'.repeat(32), 1_700_000_000_000, 7)).not.toBe(
      deriveClientNonce(KEY, '33'.repeat(32), 1_700_000_000_000, 7),
    );
  });

  test('use the wired random source when the runtime has no crypto, and fail closed without one', async () => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
    Object.defineProperty(globalThis, 'crypto', {value: undefined, configurable: true});
    try {
      const source = jest.fn(async () => 'ab'.repeat(32));
      setHostVerificationEntropy(source);
      expect(await createClientNonce(KEY)).toMatch(/^[0-9a-f]{64}$/);
      expect(source).toHaveBeenCalledTimes(1);

      setHostVerificationEntropy(() => 'not random');
      await expect(createClientNonce(KEY)).rejects.toThrow('no secure random source');
      setHostVerificationEntropy(null);
      await expect(createClientNonce(KEY)).rejects.toBeInstanceOf(HostVerificationError);
    } finally {
      if (descriptor) Object.defineProperty(globalThis, 'crypto', descriptor);
      else delete (globalThis as {crypto?: unknown}).crypto;
      setHostVerificationEntropy(null);
    }
  });
});

describe('the device key is sent only to a verified endpoint', () => {
  test('a verified desktop receives authenticated requests', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);
    await expect(fetchBootstrap(ENDPOINT, KEY)).resolves.toMatchObject({host_id: HOST});

    const [, init] = callsTo('/control/v1/bootstrap')[0];
    expect((init as FetchInit).headers?.Authorization).toBe(`Bearer ${KEY}`);
  });

  test('an endpoint nobody verified is refused before any request is made', async () => {
    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toMatchObject({failure: 'unverified'});
    await expect(
      sendCommand(ENDPOINT, KEY, {command_id: 'c1', kind: 'turn.stop'}),
    ).rejects.toBeInstanceOf(HostVerificationError);
    await expect(revokeOwnDevice(ENDPOINT, KEY)).rejects.toBeInstanceOf(HostVerificationError);
    expect(mockFetch).not.toHaveBeenCalled();
  });

  test('an endpoint that holds a different key never receives this one', async () => {
    mockFetch.mockImplementation(desktop('mobile-some-other-key'));
    await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
      failure: 'mismatch',
    });
    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toBeInstanceOf(HostVerificationError);
    expect(callsWithKey()).toHaveLength(0);
    expect(callsTo('/control/v1/bootstrap')).toHaveLength(0);
  });

  test('a proof bound to another nonce, host, or key ID is rejected', async () => {
    const forge = (fields: (request: {key_id: string; client_nonce: string}) => string[]) =>
      async (_url: string, init: FetchInit = {}) => {
        const request = JSON.parse(init.body!) as {key_id: string; client_nonce: string};
        return response(200, {
          host_id: HOST,
          server_nonce: 'c3'.repeat(32),
          proof: createHmac('sha256', KEY).update(fields(request).join('\n')).digest('hex'),
        });
      };
    const stale = 'ee'.repeat(32);
    for (const fields of [
      // A proof recorded earlier for some other client nonce.
      (r: {key_id: string}) => ['milim-hello-v1', HOST, r.key_id, stale, 'c3'.repeat(32)],
      // A proof for a different server nonce than the one returned.
      (r: {key_id: string; client_nonce: string}) =>
        ['milim-hello-v1', HOST, r.key_id, r.client_nonce, 'd4'.repeat(32)],
      // A proof issued by another desktop that happens to hold the key.
      (r: {key_id: string; client_nonce: string}) =>
        ['milim-hello-v1', 'host-other', r.key_id, r.client_nonce, 'c3'.repeat(32)],
      // The right fields under the wrong label.
      (r: {key_id: string; client_nonce: string}) =>
        ['milim-hello-v2', HOST, r.key_id, r.client_nonce, 'c3'.repeat(32)],
    ]) {
      mockFetch.mockImplementation(forge(fields));
      await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
        failure: 'mismatch',
      });
    }
    expect(callsWithKey()).toHaveLength(0);
  });

  test('a different desktop is rejected even when it holds the key', async () => {
    mockFetch.mockImplementation(desktop(KEY, 'host-other'));
    await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
      failure: 'identity',
    });
    expect(callsWithKey()).toHaveLength(0);
  });

  test('an older desktop without the handshake is refused, not sent the key', async () => {
    mockFetch.mockImplementation(async (url: string, init: FetchInit = {}) =>
      url.endsWith('/mobile/hello')
        ? response(404)
        : response(200, {host_id: HOST, leaked: init.headers?.Authorization}));
    const failure = await verifyHostEndpoint(ENDPOINT, HOST, KEY).catch(error => error);
    expect(failure).toBeInstanceOf(HostVerificationError);
    expect(failure.failure).toBe('unsupported');
    expect(failure.message).toContain('Update milim on your desktop');
    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toBeInstanceOf(HostVerificationError);
    expect(callsWithKey()).toHaveLength(0);
  });

  test('malformed and failed handshakes are refused', async () => {
    for (const reply of [
      async () => response(200, {host_id: HOST}),
      async () => response(200, null),
      async () => response(200, {host_id: HOST, server_nonce: 5, proof: []}),
      async () => response(500, {error: {message: 'boom'}}),
      async () => ({ok: true, status: 200, text: async () => '<html>'} as unknown as Response),
    ]) {
      mockFetch.mockImplementation(reply);
      await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
        failure: 'mismatch',
      });
    }
    mockFetch.mockRejectedValue(new TypeError('Network request failed'));
    await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
      failure: 'unreachable',
      message: 'Network request failed',
    });
    expect(callsWithKey()).toHaveLength(0);
  });

  test('verification is per endpoint and per key', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);

    await expect(fetchBootstrap('http://192.168.1.21:7378', KEY)).rejects.toMatchObject({
      failure: 'unverified',
    });
    await expect(fetchBootstrap(ENDPOINT, 'mobile-another-key')).rejects.toMatchObject({
      failure: 'unverified',
    });
    expect(callsTo('/control/v1/bootstrap')).toHaveLength(0);
  });
});

describe('verification lifetime', () => {
  afterEach(() => {
    jest.useRealTimers();
  });

  test('an expired verification is renewed before the key is sent again', async () => {
    jest.useFakeTimers();
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);
    await fetchBootstrap(ENDPOINT, KEY);
    expect(callsTo('/mobile/hello')).toHaveLength(1);

    jest.advanceTimersByTime(HOST_VERIFICATION_TTL_MS - 1);
    await fetchBootstrap(ENDPOINT, KEY);
    expect(callsTo('/mobile/hello')).toHaveLength(1);

    jest.advanceTimersByTime(1);
    await fetchBootstrap(ENDPOINT, KEY);
    expect(callsTo('/mobile/hello')).toHaveLength(2);
    const order = mockFetch.mock.calls.map(([url]) => String(url).replace(ENDPOINT, ''));
    expect(order.slice(-2)).toEqual(['/mobile/hello', '/control/v1/bootstrap']);
  });

  test('after a network change a different machine at the same address gets nothing', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);

    // The phone moved: the same private address now answers for someone else.
    expireVerifiedEndpoints();
    mockFetch.mockReset();
    mockFetch.mockImplementation(desktop('mobile-attacker-key'));

    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toMatchObject({failure: 'mismatch'});
    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toBeInstanceOf(HostVerificationError);
    expect(callsWithKey()).toHaveLength(0);
    expect(callsTo('/control/v1/bootstrap')).toHaveLength(0);
  });

  test('concurrent requests share one renewal', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);
    expireVerifiedEndpoints(ENDPOINT);

    await Promise.all([
      fetchBootstrap(ENDPOINT, KEY),
      fetchBootstrap(ENDPOINT, KEY),
      ensureEndpointVerified(ENDPOINT, KEY),
    ]);
    expect(callsTo('/mobile/hello')).toHaveLength(2);
    expect(callsTo('/control/v1/bootstrap')).toHaveLength(2);
  });

  test('a failed renewal leaves the endpoint unusable until it verifies again', async () => {
    mockFetch.mockImplementation(desktop(KEY));
    await verifyHostEndpoint(ENDPOINT, HOST, KEY);

    mockFetch.mockRejectedValue(new TypeError('Network request failed'));
    await expect(verifyHostEndpoint(ENDPOINT, HOST, KEY)).rejects.toMatchObject({
      failure: 'unreachable',
    });
    await expect(fetchBootstrap(ENDPOINT, KEY)).rejects.toMatchObject({failure: 'unreachable'});
    expect(callsWithKey()).toHaveLength(0);

    mockFetch.mockImplementation(desktop(KEY));
    await expect(fetchBootstrap(ENDPOINT, KEY)).resolves.toMatchObject({host_id: HOST});
  });
});

describe('plain HTTP endpoints', () => {
  test('are accepted for local network and Tailscale addresses', () => {
    for (const endpoint of [
      'http://127.0.0.1:7378',
      'http://10.0.2.2:7378',
      'http://192.168.1.20:7378',
      'http://172.16.0.4:7378',
      'http://172.31.255.254',
      'http://169.254.10.20:7378',
      'http://100.64.0.1:7378',
      'http://100.101.102.103:7378',
      'http://[::1]:7378',
      'http://[fe80::1c2d:3e4f]:7378',
      'http://[fd7a:115c:a1e0::1]:7378',
      'http://localhost:7378',
      'http://my-desktop:7378',
      'http://My-Desktop.local:7378',
      'http://desk.local.:7378',
      'http://desk.tailnet-1234.ts.net:7378',
    ]) {
      expect(normalizeEndpoint(`${endpoint}/`)).toBe(endpoint);
    }
  });

  test('are refused for anything reachable over the public internet', () => {
    for (const endpoint of [
      'http://8.8.8.8:7378',
      'http://172.32.0.1:7378',
      'http://100.128.0.1:7378',
      'http://192.169.1.1',
      'http://example.com',
      'http://desktop.example.com:7378',
      'http://ts.net.attacker.example',
      'http://attacker-ts.net',
      'http://local.attacker.example',
      'http://192.168.1.20.attacker.example',
      // Userinfo and fragment tricks that put a private address in view.
      'http://192.168.1.20@attacker.example',
      'http://192.168.1.20:7378@attacker.example:80',
      'http://attacker.example#@192.168.1.20',
      'http://192.168.1.20\\@attacker.example',
      // Numeric spellings the platform resolves to public addresses.
      'http://134744072',
      'http://0x8080808',
      'http://010.0.0.1',
      'http://10.1',
      'http://192.168.1.256',
      'http://[2001:4860:4860::8888]',
      'http://[::ffff:8.8.8.8]',
      'http://?x',
    ]) {
      expect(() => normalizeEndpoint(endpoint)).toThrow('Plain http:// works only');
    }
  });

  test('leave HTTPS endpoints and malformed input as before', () => {
    expect(normalizeEndpoint(' https://desktop.example.com:8443// ')).toBe(
      'https://desktop.example.com:8443',
    );
    expect(normalizeEndpoint('HTTPS://8.8.8.8')).toBe('HTTPS://8.8.8.8');
    for (const endpoint of ['desktop.local:7378', 'ws://192.168.1.20', 'http://', '']) {
      expect(() => normalizeEndpoint(endpoint)).toThrow('complete http:// or https://');
    }
  });

  test('a public HTTP endpoint is never contacted, with or without the key', async () => {
    await expect(verifyHostEndpoint('http://203.0.113.9:7378', HOST, KEY)).rejects.toThrow(
      'Plain http:// works only',
    );
    expect(mockFetch).not.toHaveBeenCalled();
  });
});
