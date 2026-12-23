import { useEffect, useRef } from "react";

export function useChatWorkerController() {
  const workerRunEventControllersRef = useRef<Map<string, AbortController>>(
    new Map(),
  );
  const approvedWorkerRunsRef = useRef<Set<string>>(new Set());
  const resumingWorkerRunsRef = useRef<Set<string>>(new Set());
  const workerRunReconcileRetriesRef = useRef<Map<string, number>>(new Map());

  useEffect(
    () => () => {
      workerRunEventControllersRef.current.forEach((controller) =>
        controller.abort(),
      );
      workerRunEventControllersRef.current.clear();
    },
    [],
  );

  return {
    approvedWorkerRunsRef,
    resumingWorkerRunsRef,
    workerRunEventControllersRef,
    workerRunReconcileRetriesRef,
  };
}
