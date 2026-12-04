import type {
  ControlBootstrapV1,
  ControlCommandResultV1,
  ControlCommandV1,
  ControlEventV1,
  MobileHostProbe,
  PairingRequestCreated,
  PairingRequestStatus,
  PairedCredential,
  TimelinePageV1,
} from './types';
import type {RunEventPageV1, RunInspectionV1} from './generated-v1';
import {
  HostVerificationError,
  assertHostHello,
  createClientNonce,
  expireVerifiedEndpoints,
  helloKeyId,
  recordVerifiedEndpoint,
  verifiedEndpoint,
  type HostHelloResponse,
} from './hostVerification';

export class ControlHttpError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
  }
}

const CONTROL_REQUEST_TIMEOUT_MS = 8_000;

function isPrivateIpv4(host: string): boolean {
  const octets = host.split('.');
  // Only the canonical dotted quad: other numeric spellings (octal, hex, a
  // bare integer) are resolved by the platform to addresses this cannot see.
  if (octets.length !== 4 || !octets.every(octet => /^(0|[1-9]\d{0,2})$/.test(octet))) {
    return false;
  }
  const [a, b] = octets.map(Number);
  if (octets.some(octet => Number(octet) > 255)) return false;
  return (
    a === 10 ||
    a === 127 ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 169 && b === 254) ||
    // Carrier-grade NAT space, which Tailscale assigns from.
    (a === 100 && b >= 64 && b <= 127)
  );
}

function isPrivateIpv6(host: string): boolean {
  const address = host.split('%')[0];
  if (!/^[0-9a-f:]+$/.test(address)) return false;
  // Loopback, link-local fe80::/10, and unique-local fc00::/7 (Tailscale's range).
  return address === '::1' || /^fe[89ab][0-9a-f]:/.test(address) || /^f[cd][0-9a-f]{2}:/.test(address);
}

/**
 * Whether plain HTTP may be used for this URL authority: loopback, private,
 * link-local, and Tailscale addresses, single-label and `.local` names, and
 * `.ts.net` names. Everything else is reachable over the public internet,
 * where the device key must not travel in cleartext.
 */
function allowsPlainHttp(authority: string): boolean {
  const hostPort = authority.slice(authority.lastIndexOf('@') + 1).toLowerCase();
  const bracketed = /^\[([^\]]+)\](?::\d+)?$/.exec(hostPort);
  if (bracketed) return isPrivateIpv6(bracketed[1]);
  const host = hostPort.replace(/:\d+$/, '').replace(/\.$/, '');
  if (!/^[a-z0-9-]+(\.[a-z0-9-]+)*$/.test(host)) return false;
  const labels = host.split('.');
  const last = labels[labels.length - 1];
  if (/^(\d+|0x[0-9a-f]*)$/.test(last)) return isPrivateIpv4(host);
  return labels.length === 1 || last === 'local' || host.endsWith('.ts.net');
}

export function normalizeEndpoint(value: string): string {
  const trimmed = value.trim().replace(/\/+$/, '');
  const match = /^(https?):\/\/([^/?#]*)/i.exec(trimmed);
  if (!match) {
    throw new Error('Use a complete http:// or https:// host URL.');
  }
  if (match[1].toLowerCase() === 'http' && !allowsPlainHttp(match[2])) {
    throw new Error(
      'Plain http:// works only for local network and Tailscale addresses. Use https:// for this host.',
    );
  }
  return trimmed;
}

async function requestJson<T>(
  endpoint: string,
  path: string,
  deviceKey?: string,
  init?: RequestInit,
): Promise<T> {
  // The device key leaves the phone only for an endpoint that has proven it
  // already holds it. This is the single gate for every JSON request, and it
  // runs before this request's own deadline starts.
  if (deviceKey) await ensureEndpointVerified(endpoint, deviceKey);
  const timeoutController = new AbortController();
  let timedOut = false;
  const timeout = setTimeout(() => {
    timedOut = true;
    timeoutController.abort();
  }, CONTROL_REQUEST_TIMEOUT_MS);
  const cancel = () => timeoutController.abort();
  if (init?.signal?.aborted) cancel();
  else init?.signal?.addEventListener('abort', cancel, {once: true});
  try {
    const response = await fetch(`${normalizeEndpoint(endpoint)}${path}`, {
      ...init,
      signal: timeoutController.signal,
      headers: {
        Accept: 'application/json',
        ...(init?.body ? {'Content-Type': 'application/json'} : {}),
        ...(deviceKey ? {Authorization: `Bearer ${deviceKey}`} : {}),
        ...init?.headers,
      },
    });
    const text = await response.text();
    const body = text ? JSON.parse(text) : null;
    if (!response.ok) {
      const message = body?.error?.message ?? body?.message ?? `HTTP ${response.status}`;
      throw new ControlHttpError(message, response.status);
    }
    return body as T;
  } catch (error) {
    if (timedOut) {
      throw new Error(`milim did not respond at ${normalizeEndpoint(endpoint)} within 8 seconds.`);
    }
    throw error;
  } finally {
    clearTimeout(timeout);
    init?.signal?.removeEventListener('abort', cancel);
  }
}

export async function claimPairing(
  endpoint: string,
  pairId: string,
  secret: string,
  deviceName: string,
): Promise<PairedCredential> {
  return requestJson(endpoint, '/mobile/pair', undefined, {
    method: 'POST',
    body: JSON.stringify({pair_id: pairId, secret, device_name: deviceName}),
  });
}

export async function fetchMobileHostProbe(
  endpoint: string,
  signal?: AbortSignal,
): Promise<MobileHostProbe> {
  return requestJson(endpoint, '/mobile', undefined, signal ? {signal} : undefined);
}

export async function createPairingRequest(
  endpoint: string,
  deviceName: string,
  platform: 'android' | 'ios',
  signal?: AbortSignal,
): Promise<PairingRequestCreated> {
  return requestJson(endpoint, '/mobile/pair-requests', undefined, {
    method: 'POST',
    body: JSON.stringify({device_name: deviceName, platform}),
    signal,
  });
}

export async function fetchPairingRequestStatus(
  endpoint: string,
  requestId: string,
  requestKey: string,
  signal?: AbortSignal,
): Promise<PairingRequestStatus> {
  return requestJson(
    endpoint,
    `/mobile/pair-requests/${encodeURIComponent(requestId)}`,
    undefined,
    {headers: {'X-Milim-Pairing-Key': requestKey}, signal},
  );
}

export async function claimPairingRequest(
  endpoint: string,
  requestId: string,
  requestKey: string,
  signal?: AbortSignal,
): Promise<PairedCredential> {
  return requestJson(
    endpoint,
    `/mobile/pair-requests/${encodeURIComponent(requestId)}/claim`,
    undefined,
    {
      method: 'POST',
      headers: {'X-Milim-Pairing-Key': requestKey},
      signal,
    },
  );
}

export async function cancelPairingRequest(
  endpoint: string,
  requestId: string,
  requestKey: string,
): Promise<void> {
  await requestJson(
    endpoint,
    `/mobile/pair-requests/${encodeURIComponent(requestId)}`,
    undefined,
    {
      method: 'DELETE',
      headers: {'X-Milim-Pairing-Key': requestKey},
    },
  );
}

const HELLO_UNSUPPORTED_STATUSES = new Set([404, 405, 501]);

/**
 * Runs the `POST /mobile/hello` handshake and records the endpoint as verified
 * for this device key. The key itself is never sent: the request carries a
 * public key ID and a nonce, and the desktop answers with an HMAC under the
 * key. Throws `HostVerificationError` when the endpoint is not the paired
 * desktop, is too old to answer, or cannot be reached.
 */
export async function verifyHostEndpoint(
  endpoint: string,
  hostId: string,
  deviceKey: string,
): Promise<void> {
  try {
    await performHostHello(endpoint, hostId, deviceKey);
  } catch (error) {
    // A failed attempt must not leave an earlier success usable.
    expireVerifiedEndpoints(endpoint);
    throw error;
  }
  recordVerifiedEndpoint(endpoint, hostId, deviceKey);
}

async function performHostHello(
  endpoint: string,
  hostId: string,
  deviceKey: string,
): Promise<void> {
  const clientNonce = await createClientNonce(deviceKey);
  let response: HostHelloResponse;
  try {
    response = await requestJson<HostHelloResponse>(endpoint, '/mobile/hello', undefined, {
      method: 'POST',
      body: JSON.stringify({key_id: helloKeyId(deviceKey), client_nonce: clientNonce}),
    });
  } catch (error) {
    if (error instanceof ControlHttpError && HELLO_UNSUPPORTED_STATUSES.has(error.status)) {
      throw new HostVerificationError(
        'unsupported',
        'This desktop cannot verify itself to the phone yet, so the pairing key was not sent. Update milim on your desktop, then reconnect.',
      );
    }
    if (error instanceof ControlHttpError) {
      throw new HostVerificationError(
        'mismatch',
        `This desktop could not be verified (${error.message}), so the pairing key was not sent.`,
      );
    }
    if (error instanceof SyntaxError) {
      throw new HostVerificationError(
        'mismatch',
        'This address did not answer like a milim desktop, so the pairing key was not sent.',
      );
    }
    throw new HostVerificationError(
      'unreachable',
      error instanceof Error ? error.message : String(error),
    );
  }
  assertHostHello(response, {hostId, deviceKey, clientNonce});
}

const endpointReverifications = new Map<string, Promise<void>>();

/**
 * Gate for every request that attaches the device key. An endpoint that was
 * never verified for this key is refused outright; one whose verification has
 * expired is verified again first. Either way a failure means the key was not
 * sent.
 */
export async function ensureEndpointVerified(
  endpoint: string,
  deviceKey: string,
): Promise<void> {
  const known = verifiedEndpoint(endpoint, deviceKey);
  if (!known) {
    throw new HostVerificationError(
      'unverified',
      'This desktop address has not been verified, so the pairing key was not sent. Reconnect and try again.',
    );
  }
  if (known.fresh) return;
  const inFlightKey = `${normalizeEndpoint(endpoint)}\n${known.hostId}\n${helloKeyId(deviceKey)}`;
  let pending = endpointReverifications.get(inFlightKey);
  if (!pending) {
    pending = verifyHostEndpoint(endpoint, known.hostId, deviceKey);
    endpointReverifications.set(inFlightKey, pending);
    const release = () => {
      if (endpointReverifications.get(inFlightKey) === pending) {
        endpointReverifications.delete(inFlightKey);
      }
    };
    void pending.then(release, release);
  }
  await pending;
}

/** `DELETE /mobile/device`: asks the desktop to revoke this phone's own key. */
export async function revokeOwnDevice(endpoint: string, deviceKey: string): Promise<void> {
  await requestJson(endpoint, '/mobile/device', deviceKey, {method: 'DELETE'});
}

export async function fetchBootstrap(
  endpoint: string,
  deviceKey: string,
): Promise<ControlBootstrapV1> {
  return requestJson(endpoint, '/control/v1/bootstrap', deviceKey);
}

export async function fetchTimeline(
  endpoint: string,
  deviceKey: string,
  threadId: string,
  query: {tail?: number; afterSeq?: number; beforeSeq?: number} = {tail: 100},
): Promise<TimelinePageV1> {
  const params = new URLSearchParams();
  if (query.tail !== undefined) params.set('tail', String(query.tail));
  if (query.afterSeq !== undefined) params.set('after_seq', String(query.afterSeq));
  if (query.beforeSeq !== undefined) params.set('before_seq', String(query.beforeSeq));
  return requestJson(
    endpoint,
    `/control/v1/threads/${encodeURIComponent(threadId)}/timeline?${params}`,
    deviceKey,
  );
}

export async function fetchRunInspection(
  endpoint: string,
  deviceKey: string,
  runId: string,
): Promise<RunInspectionV1> {
  return requestJson(
    endpoint,
    `/control/v1/runs/${encodeURIComponent(runId)}`,
    deviceKey,
  );
}

export async function fetchRunEvents(
  endpoint: string,
  deviceKey: string,
  runId: string,
  afterSeq?: number,
): Promise<RunEventPageV1> {
  const params = new URLSearchParams({limit: '50'});
  if (afterSeq !== undefined) params.set('after_seq', String(afterSeq));
  return requestJson(
    endpoint,
    `/control/v1/runs/${encodeURIComponent(runId)}/events?${params}`,
    deviceKey,
  );
}

export async function sendCommand(
  endpoint: string,
  deviceKey: string,
  command: ControlCommandV1,
): Promise<ControlCommandResultV1> {
  // Callers retain the command object and command_id across an ambiguous
  // network retry. This function never invents a replacement identifier.
  return requestJson(endpoint, '/control/v1/commands', deviceKey, {
    method: 'POST',
    body: JSON.stringify(command),
  });
}

export async function connectControlSocket(
  endpoint: string,
  deviceKey: string,
  onEvent: (event: ControlEventV1) => void,
  onClose: () => void,
): Promise<WebSocket> {
  const ticket = await requestJson<{ticket: string; expires_in_seconds: number}>(
    endpoint,
    '/control/v1/socket-ticket',
    deviceKey,
    {method: 'POST'},
  );
  const base = normalizeEndpoint(endpoint);
  const socketUrl = `${base.replace(/^http:/i, 'ws:').replace(/^https:/i, 'wss:')}/control/v1/ws?ticket=${encodeURIComponent(ticket.ticket)}`;
  const socket = new WebSocket(socketUrl);
  socket.onmessage = event => {
    try {
      onEvent(JSON.parse(String(event.data)) as ControlEventV1);
    } catch {
      // A malformed live event is treated as a gap by the next foreground
      // bootstrap/timeline fetch, never as canonical state.
    }
  };
  socket.onclose = onClose;
  socket.onerror = onClose;
  return socket;
}

export function newCommandId(): string {
  const random = Math.random().toString(36).slice(2);
  return `mobile-${Date.now().toString(36)}-${random}`;
}
