import {useCallback, useEffect, useRef, useState} from 'react';
import {AppState, Platform, type AppStateStatus} from 'react-native';
import {
  cleanupAppearanceBackgrounds,
  fetchAppearanceBackground,
} from '../appearance';
import {prepareWireAttachments} from '../attachments';
import {
  ControlHttpError,
  cancelPairingRequest,
  claimPairing,
  claimPairingRequest,
  connectControlSocket,
  createPairingRequest,
  fetchBootstrap,
  fetchMobileHostProbe,
  fetchPairingRequestStatus,
  fetchRunEvents,
  fetchRunInspection,
  fetchTimeline,
  newCommandId,
  normalizeEndpoint,
  revokeOwnDevice,
  sendCommand,
  verifyHostEndpoint,
} from '../control/client';
import {
  HostVerificationError,
  expireVerifiedEndpoints,
  forgetVerifiedEndpoints,
  recordVerifiedEndpoint,
  setHostVerificationEntropy,
} from '../control/hostVerification';
import {
  applyControlEvents,
  applyTimelinePage,
  controlEventInvalidatesBootstrap,
  emptyReplica,
  mergeTimelinePage,
  type TimelineReplica,
} from '../control/replica';
import type {
  ControlBootstrapV1,
  ControlCommandResultV1,
  ControlCommandV1,
  ControlEventV1,
  ControlAttachmentV1,
  JsonValue,
  SavedHost,
} from '../control/types';
import {isProtocolCompatible} from '../control/types';
import type {RunEventPageV1, RunInspectionV1} from '../control/generated-v1';
import {discoverMilimHosts} from '../discovery';
import type {DiscoveredHost} from '../discovery';
import {friendlyConnectionError} from '../mobileUi';
import {assertHostIdentity, parsePairingClaim} from '../pairing';
import {
  listHosts,
  randomHex,
  readDraft,
  readTimelineTail,
  removeHost as removeCachedHost,
  saveDraft as persistDraft,
  saveHost,
  saveTimelineTail,
} from '../storage/cache';
import {
  readDeviceCredential,
  removeDeviceCredential,
  saveDeviceCredential,
} from '../storage/secure';
import {mobilePerfMark, mobilePerfMeasure} from '../performance';
import {createHotStore} from './hotStore';

export type ConnectionStatus = 'offline' | 'connecting' | 'online' | 'incompatible';
type PendingCommand = {hostId: string; command: ControlCommandV1};
type TimelineRefreshMode = 'tail' | 'after' | 'before';

// While connected, the desktop is asked to prove itself again this often. The
// control socket has no heartbeat the app can observe, so this is also what
// notices a connection that died without a close event.
const HOST_LIVENESS_INTERVAL_MS = 20_000;
const HOST_LIVENESS_MAX_MISSES = 2;

// Hermes may not provide `crypto.getRandomValues`; SQLite's generator is the
// OS-seeded random source the app already ships.
setHostVerificationEntropy(() => randomHex(32));

export type NearbyPairingStage = 'requesting' | 'waiting' | 'connecting';

function pairingCancelledError(): Error {
  const error = new Error('Pairing cancelled.');
  error.name = 'AbortError';
  return error;
}

function waitForPairingPoll(signal: AbortSignal, timeoutMs = 900): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(pairingCancelledError());
      return;
    }
    const timeout = setTimeout(done, timeoutMs);
    const onAbort = () => done(pairingCancelledError());
    function done(error?: Error) {
      clearTimeout(timeout);
      signal.removeEventListener('abort', onAbort);
      if (error) reject(error);
      else resolve();
    }
    signal.addEventListener('abort', onAbort, {once: true});
  });
}

function pageFromReplica(replica: TimelineReplica) {
  const items = replica.items.slice(-150);
  return {
    thread_id: replica.threadId,
    epoch: replica.epoch,
    first_seq: items.at(0)?.seq ?? null,
    last_seq: items.at(-1)?.seq ?? null,
    has_older: replica.hasOlder || replica.items.length > items.length,
    has_newer: replica.hasNewer,
    before_seq: null,
    after_seq: null,
    items,
  };
}

export type MilimController = ReturnType<typeof useMilimController>;

export function useMilimController() {
  const [hosts, setHosts] = useState<SavedHost[]>([]);
  const [activeHost, setActiveHostState] = useState<SavedHost | null>(null);
  const [bootstrap, setBootstrap] = useState<ControlBootstrapV1 | null>(null);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);
  const [hot] = useState(createHotStore);
  const [status, setStatus] = useState<ConnectionStatus>('offline');
  const statusRef = useRef(status);
  statusRef.current = status;
  const [lastError, setLastError] = useState<string | null>(null);
  const [connectionRevision, setConnectionRevision] = useState(0);
  const [pendingCommands, setPendingCommands] = useState<Record<string, PendingCommand>>({});
  const pendingCommandsRef = useRef<Record<string, PendingCommand>>({});
  const commandsInFlight = useRef(new Set<string>());
  const [acceptedRetry, setAcceptedRetry] = useState<PendingCommand | null>(null);
  const pendingRetry = activeHost ? pendingCommands[activeHost.hostId] ?? null : null;
  const reconnectAttempt = useRef(0);
  const [appearanceBackgroundUri, setAppearanceBackgroundUri] = useState<string | null>(null);
  const [appState, setAppState] = useState<AppStateStatus>(
    () => (AppState.currentState || 'active') as AppStateStatus,
  );
  const socket = useRef<WebSocket | null>(null);
  const credential = useRef<string | null>(null);
  const activeHostRef = useRef<SavedHost | null>(null);
  const selectedThreadRef = useRef<string | null>(null);
  const timelineRef = useRef<TimelineReplica | null>(null);
  const bootstrapRefreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const bootstrapRefreshPromise = useRef<Promise<ControlBootstrapV1 | null> | null>(null);
  const timelineRefreshPromises = useRef(new Map<string, Promise<void>>());
  const eventBuffer = useRef<ControlEventV1[]>([]);
  const eventFlushFrame = useRef<number | null>(null);
  const reconciliationTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const draftPersistTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingDraft = useRef<{hostId: string; threadId: string; text: string} | null>(null);
  const draftPersistChain = useRef<Promise<void>>(Promise.resolve());
  const timelineCacheTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingTimelineCache = useRef<{hostId: string; replica: TimelineReplica} | null>(null);
  const timelineCacheChain = useRef<Promise<void>>(Promise.resolve());
  const lastTimelineCacheKey = useRef('');

  useEffect(() => {
    listHosts()
      .then(saved => {
        setHosts(saved);
        setActiveHostState(saved[0] ?? null);
      })
      .catch(error => setLastError(String(error)));
    const subscription = AppState.addEventListener('change', setAppState);
    return () => subscription.remove();
  }, []);

  activeHostRef.current = activeHost;
  selectedThreadRef.current = selectedThreadId;

  const rememberHost = useCallback(async (host: SavedHost) => {
    await saveHost(host);
    setHosts(current => [host, ...current.filter(item => item.hostId !== host.hostId)]);
    setActiveHostState(host);
  }, []);

  const tryBootstrap = useCallback(async (host: SavedHost) => {
    const key = await readDeviceCredential(host.hostId);
    if (!key) throw new Error('This host no longer has a device credential. Pair it again.');
    const savedCandidates = [host.lastSuccessfulUrl, ...host.candidates].filter(
      (value, index, all): value is string => Boolean(value) && all.indexOf(value) === index,
    );
    let failure: unknown = null;
    const attempt = async (endpoint: string) => {
      try {
        // The endpoint must prove it holds this phone's key before the key is
        // sent to it. One that cannot is skipped without ever receiving it.
        await verifyHostEndpoint(endpoint, host.hostId, key);
        const result = await fetchBootstrap(endpoint, key);
        assertHostIdentity(host.hostId, result.host_id);
        return {endpoint, result, key};
      } catch (error) {
        // An address that answered but failed verification explains the
        // outage better than another address that merely did not answer.
        const answered = (value: unknown) =>
          value instanceof HostVerificationError && value.failure !== 'unreachable';
        if (!answered(failure) || answered(error)) failure = error;
        return null;
      }
    };
    for (const endpoint of savedCandidates) {
      const connected = await attempt(endpoint);
      if (connected) return connected;
    }
    const discovered = await discoverMilimHosts().catch(() => []);
    // Only an advertisement naming this exact desktop is a candidate. The
    // advertised ID is public, so it selects candidates but proves nothing.
    const candidates = discovered
      .filter(item => item.hostId === host.hostId)
      .map(item => item.endpoint)
      .filter((value, index, all) =>
        all.indexOf(value) === index && !savedCandidates.includes(value));
    for (const endpoint of candidates) {
      const connected = await attempt(endpoint);
      if (connected) return connected;
    }
    throw failure ?? new Error('milim desktop is unavailable.');
  }, []);

  const flushDraftPersistence = useCallback(async () => {
    if (draftPersistTimer.current) clearTimeout(draftPersistTimer.current);
    draftPersistTimer.current = null;
    const pending = pendingDraft.current;
    pendingDraft.current = null;
    if (!pending) return;
    const operation = draftPersistChain.current.catch(() => {}).then(async () => {
      mobilePerfMark('draft.persist.start');
      await persistDraft(pending.hostId, pending.threadId, pending.text);
      mobilePerfMark('draft.persist.end');
      mobilePerfMeasure('draft.persist', 'draft.persist.start', 'draft.persist.end');
    });
    draftPersistChain.current = operation;
    try {
      await operation;
    } catch {
      // The in-memory draft remains authoritative until the next flush.
    }
  }, []);

  const flushTimelineCache = useCallback(async () => {
    if (timelineCacheTimer.current) clearTimeout(timelineCacheTimer.current);
    timelineCacheTimer.current = null;
    const pending = pendingTimelineCache.current;
    pendingTimelineCache.current = null;
    if (!pending) return;
    const key = `${pending.hostId}:${pending.replica.threadId}:${pending.replica.epoch}:${pending.replica.lastSeq ?? ''}`;
    if (key === lastTimelineCacheKey.current) return;
    const operation = timelineCacheChain.current.catch(() => {}).then(async () => {
      if (key === lastTimelineCacheKey.current) return;
      await saveTimelineTail(pending.hostId, pageFromReplica(pending.replica));
      lastTimelineCacheKey.current = key;
    });
    timelineCacheChain.current = operation;
    try {
      await operation;
    } catch {
      // A later authoritative tail refresh can repopulate this bounded cache.
    }
  }, []);

  const queueTimelineCache = useCallback((hostId: string, replica: TimelineReplica) => {
    pendingTimelineCache.current = {hostId, replica};
    if (timelineCacheTimer.current) clearTimeout(timelineCacheTimer.current);
    timelineCacheTimer.current = setTimeout(() => void flushTimelineCache(), 500);
  }, [flushTimelineCache]);

  const refreshBootstrap = useCallback((): Promise<ControlBootstrapV1 | null> => {
    if (bootstrapRefreshPromise.current) return bootstrapRefreshPromise.current;
    const request = (async () => {
      const host = activeHostRef.current;
      if (!host || !credential.current || !host.lastSuccessfulUrl) return null;
      const next = await fetchBootstrap(host.lastSuccessfulUrl, credential.current);
      assertHostIdentity(host.hostId, next.host_id);
      if (activeHostRef.current?.hostId !== host.hostId) return null;
      setBootstrap(current =>
        current?.appearance?.revision &&
        current.appearance.revision === next.appearance?.revision
          ? {...next, appearance: current.appearance}
          : next,
      );
      return next;
    })();
    bootstrapRefreshPromise.current = request;
    const release = () => {
      if (bootstrapRefreshPromise.current === request) bootstrapRefreshPromise.current = null;
    };
    void request.then(release, release);
    return request;
  }, []);

  const refreshTimeline = useCallback(
    (mode: TimelineRefreshMode = 'after'): Promise<void> => {
      const host = activeHostRef.current;
      const threadId = selectedThreadRef.current;
      const endpoint = host?.lastSuccessfulUrl;
      const key = credential.current;
      if (!host || !endpoint || !key || !threadId) return Promise.resolve();
      // One request per host, thread, and mode: a refresh already running for
      // another thread must not stand in for this one.
      const requestKey = `${host.hostId}\n${threadId}\n${mode}`;
      const existing = timelineRefreshPromises.current.get(requestKey);
      if (existing) return existing;
      // The replica as it is now. It can still belong to the previous thread
      // for a moment after a switch, and it moves while a request is in flight.
      const replica = () =>
        timelineRef.current?.threadId === threadId
          ? timelineRef.current
          : emptyReplica(threadId);
      const stillSelected = () =>
        selectedThreadRef.current === threadId && activeHostRef.current?.hostId === host.hostId;
      const request = (async () => {
        const started = replica();
        if (mode === 'before' && started.firstSeq === null) return;
        const query = mode === 'before'
          ? {beforeSeq: started.firstSeq!}
          : mode === 'after' && started.lastSeq !== null
            ? {afterSeq: started.lastSeq}
            : {tail: 150};
        const page = await fetchTimeline(endpoint, key, threadId, query);
        if (!stillSelected()) return;
        // Merge into the replica as it is after the wait, not the snapshot the
        // request started from: live events applied meanwhile must survive.
        const latest = replica();
        let next = mergeTimelinePage(latest, page, mode);
        if (mode !== 'tail' && latest.needsTailRefresh && !started.needsTailRefresh) {
          // A gap reported while this page was in flight is not covered by it.
          next = {...next, needsTailRefresh: true};
        }
        if (next.needsTailRefresh) {
          const tail = await fetchTimeline(endpoint, key, threadId, {tail: 150});
          if (!stillSelected()) return;
          next = mergeTimelinePage(replica(), tail, 'tail');
        }
        timelineRef.current = next;
        hot.set({timeline: next});
        queueTimelineCache(host.hostId, next);
      })();
      timelineRefreshPromises.current.set(requestKey, request);
      const release = () => {
        if (timelineRefreshPromises.current.get(requestKey) === request) {
          timelineRefreshPromises.current.delete(requestKey);
        }
      };
      void request.then(release, release);
      return request;
    },
    [hot, queueTimelineCache],
  );

  const queueControlEvent = useCallback((event: ControlEventV1, expectedHostId: string) => {
    eventBuffer.current.push(event);
    if (eventFlushFrame.current !== null) return;
    eventFlushFrame.current = requestAnimationFrame(() => {
      eventFlushFrame.current = null;
      const events = eventBuffer.current.splice(0);
      const current = timelineRef.current;
      if (!current || !events.length) return;
      mobilePerfMark('timeline.flush.start');
      const next = applyControlEvents(current, events, expectedHostId);
      if (next !== current) {
        timelineRef.current = next;
        hot.set({timeline: next});
      }
      mobilePerfMark('timeline.flush.end');
      mobilePerfMeasure('timeline.flush', 'timeline.flush.start', 'timeline.flush.end');
      if (next.needsTailRefresh && !current.needsTailRefresh) void refreshTimeline('tail');
    });
  }, [hot, refreshTimeline]);

  useEffect(() => {
    reconnectAttempt.current = 0;
  }, [activeHost?.hostId, appState]);

  useEffect(() => {
    const host = activeHostRef.current;
    socket.current?.close();
    socket.current = null;
    // A new connection attempt, a foreground return, or a host switch may
    // follow a network change, so no earlier verification is carried over.
    expireVerifiedEndpoints();
    setBootstrap(null);
    setStatus(host && appState === 'active' ? 'connecting' : 'offline');
    if (!host || appState !== 'active') return;
    let cancelled = false;
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
    let stableTimer: ReturnType<typeof setTimeout> | null = null;
    let livenessTimer: ReturnType<typeof setInterval> | null = null;
    const scheduleReconnect = () => {
      if (cancelled || reconnectTimer || AppState.currentState !== 'active' || reconnectAttempt.current >= 6) return;
      const delay = Math.min(1_000 * 2 ** reconnectAttempt.current++, 30_000);
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        setConnectionRevision(current => current + 1);
      }, delay);
    };
    void tryBootstrap(host)
      .then(async ({endpoint, result, key}) => {
        if (cancelled) return;
        if (!isProtocolCompatible(result.protocol)) {
          setStatus('incompatible');
          setBootstrap(result);
          return;
        }
        const connected: SavedHost = {
          ...host,
          displayName: result.host_name,
          protocol: result.protocol,
          lastSuccessfulUrl: endpoint,
          candidates: [endpoint, ...host.candidates.filter(value => value !== endpoint)],
          lastConnectedAt: Date.now(),
        };
        await saveHost(connected);
        if (cancelled) return;
        credential.current = key;
        setHosts(current => [connected, ...current.filter(item => item.hostId !== connected.hostId)]);
        setActiveHostState(connected);
        setBootstrap(result);
        setSelectedThreadId(current =>
          current && result.threads.some(thread => thread.id === current)
            ? current
            : (result.threads.find(thread => !thread.archived_at_ms)?.id ?? null),
        );
        setStatus('online');
        setLastError(null);
        let dropped = false;
        const dropConnection = (reason: unknown) => {
          if (dropped || cancelled || AppState.currentState !== 'active') return;
          dropped = true;
          if (stableTimer) clearTimeout(stableTimer);
          if (livenessTimer) clearInterval(livenessTimer);
          livenessTimer = null;
          expireVerifiedEndpoints();
          scheduleReconnect();
          setStatus('offline');
          setLastError(friendlyConnectionError([endpoint], reason));
        };
        const connectedSocket = await connectControlSocket(
          endpoint,
          key,
          event => {
            if (cancelled) return;
            if (event.host_id !== host.hostId) {
              setLastError('Ignored an event from a different milim desktop.');
              return;
            }
            queueControlEvent(event, host.hostId);
            if (controlEventInvalidatesBootstrap(event.type)) {
              if (bootstrapRefreshTimer.current) clearTimeout(bootstrapRefreshTimer.current);
              bootstrapRefreshTimer.current = setTimeout(() => void refreshBootstrap(), 250);
            }
          },
          () => dropConnection(new Error('The connection closed unexpectedly.')),
        );
        if (cancelled) {
          connectedSocket.close();
          return;
        }
        socket.current = connectedSocket;
        stableTimer = setTimeout(() => { reconnectAttempt.current = 0; }, 30_000);
        let misses = 0;
        let probing = false;
        const probe = async () => {
          if (probing || dropped || cancelled || AppState.currentState !== 'active') return;
          probing = true;
          try {
            await verifyHostEndpoint(endpoint, host.hostId, key);
            misses = 0;
          } catch (error) {
            // One lost request is tolerated; a desktop that answers but no
            // longer verifies is not.
            const answered =
              error instanceof HostVerificationError && error.failure !== 'unreachable';
            misses += 1;
            if (answered || misses >= HOST_LIVENESS_MAX_MISSES) {
              dropConnection(error);
              connectedSocket.close();
            }
          } finally {
            probing = false;
          }
        };
        livenessTimer = setInterval(() => void probe(), HOST_LIVENESS_INTERVAL_MS);
      })
      .catch(error => {
        if (!cancelled) {
          scheduleReconnect();
          setStatus('offline');
          setLastError(friendlyConnectionError(
            [host.lastSuccessfulUrl, ...host.candidates],
            error,
          ));
        }
      });
    return () => {
      cancelled = true;
      if (reconnectTimer) clearTimeout(reconnectTimer);
      if (stableTimer) clearTimeout(stableTimer);
      if (livenessTimer) clearInterval(livenessTimer);
      socket.current?.close();
      socket.current = null;
      eventBuffer.current = [];
      if (eventFlushFrame.current !== null) cancelAnimationFrame(eventFlushFrame.current);
      eventFlushFrame.current = null;
    };
  }, [activeHost?.hostId, appState, connectionRevision, queueControlEvent, refreshBootstrap, tryBootstrap]);

  const reconnect = useCallback(() => {
    reconnectAttempt.current = 0;
    setLastError(null);
    setConnectionRevision(current => current + 1);
  }, []);

  useEffect(() => {
    const host = activeHostRef.current;
    const appearance = bootstrap?.appearance;
    if (!host || bootstrap?.host_id !== host.hostId || !appearance?.background.has_image) {
      setAppearanceBackgroundUri(null);
      if (host && bootstrap?.host_id === host.hostId) {
        void cleanupAppearanceBackgrounds(host.hostId);
      }
      return;
    }
    const endpoint = host.lastSuccessfulUrl;
    const key = credential.current;
    if (!endpoint || !key || bootstrap.capabilities.appearance_assets === false) return;
    let cancelled = false;
    setAppearanceBackgroundUri(current =>
      current?.includes(appearance.revision) ? current : null,
    );
    void fetchAppearanceBackground(
      endpoint,
      key,
      host.hostId,
      appearance.revision,
    )
      .then(uri => {
        if (!cancelled) setAppearanceBackgroundUri(uri);
        return cleanupAppearanceBackgrounds(host.hostId, appearance.revision);
      })
      .catch(error => console.warn('Could not mirror desktop background:', error));
    return () => {
      cancelled = true;
    };
  }, [
    activeHost?.hostId,
    bootstrap?.appearance,
    bootstrap?.appearance?.background.has_image,
    bootstrap?.appearance?.revision,
    bootstrap?.capabilities.appearance_assets,
    bootstrap?.host_id,
  ]);

  useEffect(() => {
    const host = activeHostRef.current;
    if (!host || !selectedThreadId) {
      timelineRef.current = null;
      hot.set({timeline: null, draft: ''});
      return;
    }
    let cancelled = false;
    Promise.all([
      readTimelineTail(host.hostId, selectedThreadId),
      readDraft(host.hostId, selectedThreadId),
    ]).then(([page, savedDraft]) => {
      if (cancelled) return;
      const cached = page
        ? applyTimelinePage(emptyReplica(selectedThreadId), page, 'tail')
        : emptyReplica(selectedThreadId);
      timelineRef.current = cached;
      hot.set({timeline: cached, draft: savedDraft});
      if (statusRef.current === 'online') void refreshTimeline('after').catch(() => {});
    });
    return () => {
      cancelled = true;
    };
  }, [activeHost?.hostId, hot, refreshTimeline, selectedThreadId]);

  useEffect(() => {
    if (status === 'online') void refreshTimeline('after').catch(() => {});
  }, [status, refreshTimeline]);

  const setActiveHost = useCallback(
    (hostId: string) => {
      const host = hosts.find(item => item.hostId === hostId) ?? null;
      reconnectAttempt.current = 0;
      activeHostRef.current = host;
      credential.current = null;
      setStatus('connecting');
      setSelectedThreadId(null);
      setActiveHostState(host);
    },
    [hosts],
  );

  const finishPairing = useCallback(
    async (endpoint: string, hostId: string, paired: {device_key: string}) => {
      // This endpoint issued the key a moment ago, so it already holds it.
      recordVerifiedEndpoint(endpoint, hostId, paired.device_key);
      const result = await fetchBootstrap(endpoint, paired.device_key);
      assertHostIdentity(hostId, result.host_id);
      if (!isProtocolCompatible(result.protocol)) {
        throw new Error(
          `Desktop protocol ${result.protocol.min}-${result.protocol.max} is not compatible with mobile v1.`,
        );
      }
      await saveDeviceCredential(result.host_id, paired.device_key);
      credential.current = paired.device_key;
      const host: SavedHost = {
        hostId: result.host_id,
        displayName: result.host_name,
        protocol: result.protocol,
        candidates: [endpoint],
        lastSuccessfulUrl: endpoint,
        lastConnectedAt: Date.now(),
      };
      await rememberHost(host);
      setBootstrap(result);
      return host;
    },
    [rememberHost],
  );

  const pair = useCallback(
    async (rawClaim: string, deviceName: string) => {
      const claim = parsePairingClaim(rawClaim);
      const supplied = normalizeEndpoint(claim.endpoint);
      const discovered = claim.hostId
        ? await discoverMilimHosts(2_500).catch(() => [])
        : [];
      const candidates = [
        supplied,
        ...discovered
          .filter(host => host.hostId === claim.hostId)
          .map(host => normalizeEndpoint(host.endpoint)),
      ].filter((value, index, values) => values.indexOf(value) === index);
      let endpoint: string | null = null;
      let lastFailure: unknown = null;
      for (const candidate of candidates) {
        try {
          const probe = await Promise.race([
            fetchMobileHostProbe(candidate),
            new Promise<null>(resolve => setTimeout(() => resolve(null), 2_000)),
          ]);
          if (!probe || probe.service !== 'milim-mobile-control') continue;
          assertHostIdentity(claim.hostId, probe.host_id);
          endpoint = candidate;
          break;
        } catch (error) {
          lastFailure = error;
        }
      }
      if (!endpoint) {
        throw lastFailure ?? new Error(
          'The paired desktop was not reachable at its saved URL or matching LAN discovery record.',
        );
      }
      const paired = await claimPairing(endpoint, claim.pairId, claim.secret, deviceName);
      return finishPairing(endpoint, claim.hostId, paired);
    },
    [finishPairing],
  );

  const pairNearby = useCallback(
    async (
      discoveredHost: DiscoveredHost,
      deviceName: string,
      signal: AbortSignal,
      onStage: (stage: NearbyPairingStage) => void,
    ) => {
      const endpoint = normalizeEndpoint(discoveredHost.endpoint);
      onStage('requesting');
      const probe = await fetchMobileHostProbe(endpoint, signal);
      if (probe.service !== 'milim-mobile-control') {
        throw new Error('This address is not a milim desktop.');
      }
      if (discoveredHost.hostId) assertHostIdentity(discoveredHost.hostId, probe.host_id);
      const request = await createPairingRequest(
        endpoint,
        deviceName,
        Platform.OS === 'ios' ? 'ios' : 'android',
        signal,
      );
      let claimed = false;
      try {
        onStage('waiting');
        while (!signal.aborted) {
          const requestStatus = await fetchPairingRequestStatus(
            endpoint,
            request.request_id,
            request.request_key,
            signal,
          );
          if (requestStatus.status === 'denied') {
            throw new Error('Connection declined on the desktop.');
          }
          if (requestStatus.status === 'approved' || requestStatus.status === 'paired') {
            onStage('connecting');
            const paired = await claimPairingRequest(
              endpoint,
              request.request_id,
              request.request_key,
              signal,
            );
            claimed = true;
            return await finishPairing(endpoint, probe.host_id, paired);
          }
          if (Date.now() >= requestStatus.expires_at * 1000) {
            throw new Error('The desktop did not approve this request in time. Try again.');
          }
          await waitForPairingPoll(signal);
        }
        throw pairingCancelledError();
      } finally {
        if (!claimed) {
          void cancelPairingRequest(
            endpoint,
            request.request_id,
            request.request_key,
          ).catch(() => {});
        }
      }
    },
    [finishPairing],
  );

  const addManualHostCandidate = useCallback(
    async (endpoint: string) => {
      if (!activeHost) throw new Error('Pair a host before adding another endpoint.');
      const normalized = normalizeEndpoint(endpoint);
      await rememberHost({
        ...activeHost,
        candidates: [normalized, ...activeHost.candidates.filter(value => value !== normalized)],
      });
    },
    [activeHost, rememberHost],
  );

  const removeHost = useCallback(async () => {
    if (!activeHost) return;
    const oldId = activeHost.hostId;
    if (activeHost.lastSuccessfulUrl && credential.current) {
      // Best effort, and only for a desktop that still verifies: the key is
      // not sent to an address that cannot prove it is this host.
      await revokeOwnDevice(activeHost.lastSuccessfulUrl, credential.current)
        .catch(() => undefined);
    }
    for (const endpoint of [activeHost.lastSuccessfulUrl, ...activeHost.candidates]) {
      if (endpoint) forgetVerifiedEndpoints(endpoint);
    }
    await removeDeviceCredential(oldId);
    await removeCachedHost(oldId);
    await cleanupAppearanceBackgrounds(oldId);
    credential.current = null;
    const remaining = hosts.filter(host => host.hostId !== oldId);
    setHosts(remaining);
    setActiveHostState(remaining[0] ?? null);
    setBootstrap(null);
  }, [activeHost, hosts]);

  const setDraft = useCallback(
    (text: string) => {
      hot.set({draft: text});
      const hostId = activeHostRef.current?.hostId;
      const threadId = selectedThreadRef.current;
      if (hostId && threadId) {
        pendingDraft.current = {hostId, threadId, text};
        if (draftPersistTimer.current) clearTimeout(draftPersistTimer.current);
        if (!text) void flushDraftPersistence();
        else draftPersistTimer.current = setTimeout(() => void flushDraftPersistence(), 300);
      }
    },
    [flushDraftPersistence, hot],
  );

  useEffect(() => () => {
    void flushDraftPersistence();
  }, [activeHost?.hostId, flushDraftPersistence, selectedThreadId]);

  useEffect(() => {
    if (appState !== 'active') {
      void flushDraftPersistence();
      void flushTimelineCache();
    }
  }, [appState, flushDraftPersistence, flushTimelineCache]);

  useEffect(() => () => {
    if (bootstrapRefreshTimer.current) clearTimeout(bootstrapRefreshTimer.current);
    if (reconciliationTimer.current) clearTimeout(reconciliationTimer.current);
    if (draftPersistTimer.current) clearTimeout(draftPersistTimer.current);
    if (timelineCacheTimer.current) clearTimeout(timelineCacheTimer.current);
    if (eventFlushFrame.current !== null) cancelAnimationFrame(eventFlushFrame.current);
    void flushDraftPersistence();
    void flushTimelineCache();
  }, [flushDraftPersistence, flushTimelineCache]);

  const execute = useCallback(
    async (command: ControlCommandV1, retry = false): Promise<ControlCommandResultV1> => {
      const host = activeHostRef.current;
      if (!host) throw new Error('Pair a desktop first.');
      const pending = pendingCommandsRef.current[host.hostId];
      if (pending && pending.command.command_id !== command.command_id) {
        throw new Error('The previous command may have been accepted. Retry that command before sending another.');
      }
      if (commandsInFlight.current.has(host.hostId)) throw new Error('A command is already being sent.');
      if (!retry && (!host.lastSuccessfulUrl || !credential.current || status !== 'online')) {
        throw new Error('The desktop is offline. Prompts and decisions stay local until you reconnect.');
      }
      commandsInFlight.current.add(host.hostId);
      const clearPending = () => {
        delete pendingCommandsRef.current[host.hostId];
        setPendingCommands({...pendingCommandsRef.current});
      };
      try {
        let endpoint = host.lastSuccessfulUrl!;
        let key = credential.current!;
        if (retry) {
          const recovered = await tryBootstrap(host);
          if (activeHostRef.current?.hostId !== host.hostId || AppState.currentState !== 'active') {
            throw new Error('Return to the original desktop to retry this command.');
          }
          if (!isProtocolCompatible(recovered.result.protocol)) throw new Error('Update the desktop before retrying.');
          endpoint = recovered.endpoint;
          key = recovered.key;
          reconnect();
        }
        let result: ControlCommandResultV1;
        try {
          result = await sendCommand(endpoint, key, command);
        } catch (error) {
          // The desktop failed verification before the command left the phone,
          // so this attempt changed nothing: a new command was not accepted,
          // and an earlier uncertain one is still uncertain.
          if (error instanceof HostVerificationError) {
            throw error.failure === 'unreachable'
              ? new HostVerificationError(
                'unreachable',
                'The desktop is unreachable, so this was not sent. Check the connection and try again.',
              )
              : error;
          }
          // An HTTP rejection is definitive. Transport/body failures may follow acceptance.
          if (!(error instanceof ControlHttpError) || error.status >= 500) {
            pendingCommandsRef.current[host.hostId] = {hostId: host.hostId, command};
            setPendingCommands({...pendingCommandsRef.current});
          } else {
            clearPending();
          }
          throw error;
        }
        clearPending();
        if (result.status === 'failed' || result.status === 'conflict') {
          throw new Error(result.message ?? result.status);
        }
        if (retry) {
          setAcceptedRetry({hostId: host.hostId, command});
          if (command.thread_id && (command.kind === 'turn.send' || command.kind === 'turn.steer')) {
            const payload = command.payload as {display_text?: string};
            await flushDraftPersistence();
            const saved = await readDraft(host.hostId, command.thread_id);
            if (saved === payload.display_text) {
              await persistDraft(host.hostId, command.thread_id, '');
              if (activeHostRef.current?.hostId === host.hostId && selectedThreadRef.current === command.thread_id) {
                if (hot.get().draft === payload.display_text) hot.set({draft: ''});
              }
            }
          }
        }
        if (activeHostRef.current?.hostId === host.hostId) {
          if (reconciliationTimer.current) clearTimeout(reconciliationTimer.current);
          reconciliationTimer.current = setTimeout(() => {
            reconciliationTimer.current = null;
            void Promise.allSettled([refreshBootstrap(), refreshTimeline('after')]);
          }, 250);
        }
        return result;
      } finally {
        commandsInFlight.current.delete(host.hostId);
      }
    },
    [flushDraftPersistence, hot, reconnect, refreshBootstrap, refreshTimeline, status, tryBootstrap],
  );

  const command = useCallback(
    (
      kind: ControlCommandV1['kind'],
      payload: JsonValue = null,
      threadId = selectedThreadId,
      expectedRevision?: number,
    ) =>
      execute({
        command_id: newCommandId(),
        kind,
        ...(threadId ? {thread_id: threadId} : {}),
        ...(expectedRevision !== undefined ? {expected_revision: expectedRevision} : {}),
        payload,
      }),
    [execute, selectedThreadId],
  );

  const retryPendingCommand = useCallback(async () => {
    const hostId = activeHostRef.current?.hostId;
    const pending = hostId ? pendingCommandsRef.current[hostId] : null;
    if (!pending) return null;
    return execute(pending.command, true);
  }, [execute]);

  const loadRunDetails = useCallback(
    async (runId: string): Promise<{inspection: RunInspectionV1; events: RunEventPageV1}> => {
      if (!activeHost?.lastSuccessfulUrl || !credential.current || status !== 'online') {
        throw new Error('Reconnect to the desktop to inspect this run.');
      }
      const [inspection, events] = await Promise.all([
        fetchRunInspection(activeHost.lastSuccessfulUrl, credential.current, runId),
        fetchRunEvents(activeHost.lastSuccessfulUrl, credential.current, runId),
      ]);
      return {inspection, events};
    },
    [activeHost, status],
  );

  const loadMoreRunEvents = useCallback(
    async (runId: string, afterSeq: number): Promise<RunEventPageV1> => {
      if (!activeHost?.lastSuccessfulUrl || !credential.current || status !== 'online') {
        throw new Error('Reconnect to the desktop to inspect this run.');
      }
      return fetchRunEvents(activeHost.lastSuccessfulUrl, credential.current, runId, afterSeq);
    },
    [activeHost, status],
  );

  const prepareAttachments = useCallback(
    async (attachments: ControlAttachmentV1[]) => {
      if (!activeHost?.lastSuccessfulUrl || !credential.current || status !== 'online') {
        throw new Error('Reconnect to the desktop before uploading attachments.');
      }
      return prepareWireAttachments(attachments, {
        endpoint: activeHost.lastSuccessfulUrl,
        deviceKey: credential.current,
        uploads: bootstrap?.capabilities.attachment_uploads === true,
      });
    },
    [activeHost, bootstrap?.capabilities.attachment_uploads, status],
  );

  return {
    hosts,
    activeHost,
    bootstrap,
    selectedThreadId,
    hot,
    status,
    lastError,
    pendingRetry,
    acceptedRetry,
    appearanceBackgroundUri,
    setActiveHost,
    setSelectedThreadId,
    setDraft,
    reconnect,
    pair,
    pairNearby,
    addManualHostCandidate,
    removeHost,
    refreshBootstrap,
    refreshTimeline,
    execute,
    command,
    loadRunDetails,
    loadMoreRunEvents,
    prepareAttachments,
    retryPendingCommand,
  };
}
