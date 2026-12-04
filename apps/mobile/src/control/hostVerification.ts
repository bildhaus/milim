// Host verification for the paired-device key.
//
// The device key is a long-lived bearer credential. Before it is attached to
// any request, the endpoint must prove that it already holds that key: the
// phone sends a public key ID and a fresh nonce to `POST /mobile/hello`, and
// the desktop answers with an HMAC under the key. This module owns the wire
// values and the per-endpoint record of what has been verified; the network
// call lives in `client.ts`.
//
// This is not transport encryption. After verification the key still travels
// as a bearer header, in cleartext on plain HTTP.

import {bytesToHex, constantTimeEqual, hmacSha256Hex} from './sha256';

const KEY_ID_LABEL = 'milim-hello-key-id-v1';
const PROOF_LABEL = 'milim-hello-v1';
const NONCE_LABEL = 'milim-hello-nonce-v1';
const HEX_64 = /^[0-9a-f]{64}$/;

/** How long one successful handshake vouches for an endpoint. */
export const HOST_VERIFICATION_TTL_MS = 60_000;

export type HostVerificationFailure =
  /** The endpoint has no handshake route: an older desktop, or not milim. */
  | 'unsupported'
  /** The endpoint answered but could not prove it holds this phone's key. */
  | 'mismatch'
  /** The endpoint identified itself as a different desktop. */
  | 'identity'
  /** The handshake could not be completed (network failure, timeout, bad reply). */
  | 'unreachable'
  /** A request tried to use the key on an endpoint nobody verified. */
  | 'unverified';

/**
 * Raised before the device key is sent. A request that fails with this error
 * never reached the desktop with a credential, so it was definitely not
 * accepted.
 */
export class HostVerificationError extends Error {
  constructor(
    readonly failure: HostVerificationFailure,
    message: string,
  ) {
    super(message);
    this.name = 'HostVerificationError';
  }
}

export interface HostHelloResponse {
  host_id: string;
  server_nonce: string;
  proof: string;
}

/** Public identifier of a device key: it selects the key without revealing it. */
export function helloKeyId(deviceKey: string): string {
  return hmacSha256Hex(deviceKey, KEY_ID_LABEL);
}

export function helloProof(
  deviceKey: string,
  hostId: string,
  keyId: string,
  clientNonce: string,
  serverNonce: string,
): string {
  // The key ID and nonces are hex, so newline-joined fields are unambiguous.
  return hmacSha256Hex(
    deviceKey,
    [PROOF_LABEL, hostId, keyId, clientNonce, serverNonce].join('\n'),
  );
}

type EntropySource = () => Promise<string> | string;
let fallbackEntropy: EntropySource | null = null;
let nonceCounter = 0;

/**
 * Supplies OS randomness on runtimes without `crypto.getRandomValues`
 * (Hermes): the controller wires in SQLite's `randomblob`.
 */
export function setHostVerificationEntropy(source: EntropySource | null): void {
  fallbackEntropy = source;
}

async function osEntropy(): Promise<string> {
  const webCrypto = (globalThis as {
    crypto?: {getRandomValues?: (array: Uint8Array) => Uint8Array};
  }).crypto;
  if (typeof webCrypto?.getRandomValues === 'function') {
    return bytesToHex(webCrypto.getRandomValues(new Uint8Array(32)));
  }
  const entropy = fallbackEntropy ? await fallbackEntropy() : '';
  if (!HEX_64.test(entropy)) {
    throw new HostVerificationError(
      'unreachable',
      'This phone has no secure random source, so the desktop cannot be verified.',
    );
  }
  return entropy;
}

/** Deterministic part of the client nonce, exposed for the cross-language fixture. */
export function deriveClientNonce(
  deviceKey: string,
  entropy: string,
  nowMs: number,
  counter: number,
): string {
  return hmacSha256Hex(deviceKey, [NONCE_LABEL, entropy, nowMs, counter].join('\n'));
}

/**
 * A nonce the desktop's answer must be bound to. It has to be unpredictable:
 * anyone who could guess it could collect a proof from the real desktop in
 * advance and replay it elsewhere. OS randomness is therefore mixed through
 * the device key, so the nonce stays unpredictable to everyone without the key
 * even if the random source is weaker than expected.
 */
export async function createClientNonce(deviceKey: string): Promise<string> {
  return deriveClientNonce(deviceKey, await osEntropy(), Date.now(), nonceCounter++);
}

/** Throws unless `response` proves the endpoint is `hostId` and holds `deviceKey`. */
export function assertHostHello(
  response: HostHelloResponse | null | undefined,
  expected: {hostId: string; deviceKey: string; clientNonce: string},
): void {
  if (
    !response ||
    typeof response.host_id !== 'string' ||
    typeof response.server_nonce !== 'string' ||
    typeof response.proof !== 'string'
  ) {
    throw new HostVerificationError(
      'mismatch',
      'This address did not answer like a milim desktop, so the pairing key was not sent.',
    );
  }
  if (response.host_id !== expected.hostId) {
    throw new HostVerificationError(
      'identity',
      'This address belongs to a different milim desktop, so the pairing key was not sent.',
    );
  }
  const proof = helloProof(
    expected.deviceKey,
    expected.hostId,
    helloKeyId(expected.deviceKey),
    expected.clientNonce,
    response.server_nonce,
  );
  if (!constantTimeEqual(proof, response.proof)) {
    throw new HostVerificationError(
      'mismatch',
      'This desktop could not be verified, so the pairing key was not sent. If this phone was removed on the desktop, pair it again.',
    );
  }
}

interface VerifiedEndpoint {
  hostId: string;
  deviceKey: string;
  verifiedAt: number;
}

const verified = new Map<string, VerifiedEndpoint>();

function endpointKey(endpoint: string): string {
  return endpoint.trim().replace(/\/+$/, '').toLowerCase();
}

export function recordVerifiedEndpoint(
  endpoint: string,
  hostId: string,
  deviceKey: string,
  now = Date.now(),
): void {
  verified.set(endpointKey(endpoint), {hostId, deviceKey, verifiedAt: now});
}

/**
 * What is known about using `deviceKey` on `endpoint`: `null` when it was
 * never verified for this key, otherwise the host it proved to be and whether
 * that proof is still recent enough to rely on.
 */
export function verifiedEndpoint(
  endpoint: string,
  deviceKey: string,
  now = Date.now(),
): {hostId: string; fresh: boolean} | null {
  const entry = verified.get(endpointKey(endpoint));
  if (!entry || !constantTimeEqual(entry.deviceKey, deviceKey)) return null;
  const age = now - entry.verifiedAt;
  return {hostId: entry.hostId, fresh: age >= 0 && age < HOST_VERIFICATION_TTL_MS};
}

/**
 * Requires a new handshake before the device key is next sent to one endpoint,
 * or to any endpoint when the network session may have changed (foreground,
 * reconnect, socket loss). The expected host identity is kept, so the next
 * request re-verifies instead of failing.
 */
export function expireVerifiedEndpoints(endpoint?: string): void {
  if (endpoint === undefined) {
    for (const entry of verified.values()) entry.verifiedAt = Number.NEGATIVE_INFINITY;
    return;
  }
  const entry = verified.get(endpointKey(endpoint));
  if (entry) entry.verifiedAt = Number.NEGATIVE_INFINITY;
}

/** Drops one endpoint's record, or all of them. */
export function forgetVerifiedEndpoints(endpoint?: string): void {
  if (endpoint === undefined) verified.clear();
  else verified.delete(endpointKey(endpoint));
}
