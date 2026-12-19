import { useCallback, useEffect, useRef, useState } from "react";
import {
  createPlayer,
  type CursorState,
  type DomcastPlayer,
  type FrameContext,
  type PlayerMeta,
  type PlayerOptions,
  type PlayerSource,
  type RectResult,
  type SearchHit,
} from "@domcast/player";

export type ActiveMarker = PlayerMeta["markers"][number];

export interface UseDomcastOptions extends Omit<PlayerOptions, "src"> {
  onReady?: (player: DomcastPlayer) => void;
  onError?: (err: unknown) => void;
}

export interface UseDomcastResult {
  ref: (node: HTMLDivElement | null) => void;
  player: DomcastPlayer | null;
  ready: boolean;
  error: unknown;
  ms: number;
  durationMs: number;
  playing: boolean;
  rate: number;
  copyMode: boolean;
  meta: PlayerMeta | null;
  cursor: CursorState | null;
  activeMarker: ActiveMarker | null;
  play: () => void;
  pause: () => void;
  seek: (ms: number) => Promise<void>;
  playUntil: (ms: number) => Promise<void>;
  setRate: (rate: number) => void;
  setCopyMode: (enabled: boolean) => void;
  rect: (selOrNodeId: string | number) => RectResult | null;
  search: (query: string) => SearchHit[];
  injectCSS: (css: string) => () => void;
  onFrame: (fn: (ms: number, ctx: FrameContext) => void) => () => void;
}

function findActiveMarker(
  markers: PlayerMeta["markers"] | undefined,
  ms: number,
): ActiveMarker | null {
  if (!markers || markers.length === 0) return null;
  let active: ActiveMarker | null = null;
  for (const m of markers) {
    if (m.ms <= ms && (active === null || m.ms >= active.ms)) {
      active = m;
    }
  }
  return active;
}

const NOOP_DISPOSE = () => {};

/**
 * Reactive React hook wrapping `@domcast/player`.
 * Handles `src` swaps with stale-async cancellation guards, tracks `activeMarker`
 * automatically as `ms` advances past `meta.markers`, and cleans up on unmount.
 */
export function useDomcast(
  src: PlayerSource | null | undefined,
  opts: UseDomcastOptions = {},
): UseDomcastResult {
  const {
    fit = "contain",
    copyMode: initialCopyMode = false,
    syncAnimations = true,
    autoplay = false,
    loop = false,
    rate: initialRate = 1,
    muted = false,
    onReady,
    onError,
  } = opts;

  const [mountEl, setMountEl] = useState<HTMLDivElement | null>(null);
  const playerRef = useRef<DomcastPlayer | null>(null);
  const metaRef = useRef<PlayerMeta | null>(null);

  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const onErrorRef = useRef(onError);
  onErrorRef.current = onError;

  const [player, setPlayer] = useState<DomcastPlayer | null>(null);
  const [ready, setReady] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [ms, setMs] = useState(0);
  const [durationMs, setDurationMs] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [rate, setRateState] = useState(initialRate);
  const [copyMode, setCopyModeState] = useState(initialCopyMode);
  const [meta, setMeta] = useState<PlayerMeta | null>(null);
  const [cursor, setCursor] = useState<CursorState | null>(null);
  const [activeMarker, setActiveMarker] = useState<ActiveMarker | null>(null);

  const ref = useCallback((node: HTMLDivElement | null) => {
    setMountEl(node);
  }, []);

  useEffect(() => {
    if (!mountEl || src === null || src === undefined) {
      setPlayer(null);
      setReady(false);
      setError(null);
      setMeta(null);
      metaRef.current = null;
      setCursor(null);
      setActiveMarker(null);
      setMs(0);
      setDurationMs(0);
      setPlaying(false);
      return;
    }

    let cancelled = false;
    let instance: DomcastPlayer | null = null;
    const unsubs: Array<() => void> = [];

    setReady(false);
    setError(null);
    setPlayer(null);
    setMeta(null);
    metaRef.current = null;
    setCursor(null);
    setActiveMarker(null);
    setMs(0);
    setDurationMs(0);
    setPlaying(false);

    (async () => {
      try {
        const created = await createPlayer(mountEl, {
          src,
          fit,
          copyMode: initialCopyMode,
          syncAnimations,
          autoplay,
          loop,
          rate: initialRate,
          muted,
        });

        if (cancelled) {
          created.destroy();
          return;
        }

        instance = created;
        playerRef.current = created;

        const m = created.meta();
        metaRef.current = m;
        setPlayer(created);
        setMeta(m);
        setDurationMs(m.durationMs);
        setCursor(created.cursor());
        setActiveMarker(findActiveMarker(m.markers, 0));
        setRateState(initialRate);
        setCopyModeState(initialCopyMode);
        setReady(true);

        unsubs.push(
          created.on("time", (ev) => {
            setMs(ev.ms);
            setDurationMs(ev.durationMs);
            setCursor(created.cursor());
            setActiveMarker(findActiveMarker(metaRef.current?.markers, ev.ms));
          }),
        );

        unsubs.push(
          created.on("state", (st) => {
            setPlaying(st.playing);
            setMs(st.ms);
            setRateState(st.rate);
            setCopyModeState(st.copyMode);
            setCursor(created.cursor());
            setActiveMarker(findActiveMarker(metaRef.current?.markers, st.ms));
          }),
        );

        unsubs.push(
          created.on("click", () => {
            setCursor(created.cursor());
          }),
        );

        onReadyRef.current?.(created);
      } catch (err) {
        if (!cancelled) {
          setError(err);
          setReady(false);
          onErrorRef.current?.(err);
        }
      }
    })();

    return () => {
      cancelled = true;
      for (const unsub of unsubs) unsub();
      unsubs.length = 0;
      if (instance) {
        instance.destroy();
        if (playerRef.current === instance) {
          playerRef.current = null;
        }
      }
      metaRef.current = null;
    };
  }, [
    mountEl,
    src,
    fit,
    initialCopyMode,
    syncAnimations,
    autoplay,
    loop,
    initialRate,
    muted,
  ]);

  const play = useCallback(() => {
    playerRef.current?.play();
  }, []);

  const pause = useCallback(() => {
    playerRef.current?.pause();
  }, []);

  const seek = useCallback((nextMs: number) => {
    if (!playerRef.current) return Promise.resolve();
    return playerRef.current.seek(nextMs);
  }, []);

  const playUntil = useCallback((targetMs: number) => {
    if (!playerRef.current) return Promise.resolve();
    return playerRef.current.playUntil(targetMs);
  }, []);

  const setRate = useCallback((nextRate: number) => {
    setRateState(nextRate);
    playerRef.current?.setRate(nextRate);
  }, []);

  const setCopyMode = useCallback((enabled: boolean) => {
    setCopyModeState(enabled);
    playerRef.current?.setCopyMode(enabled);
  }, []);

  const rect = useCallback((selOrNodeId: string | number): RectResult | null => {
    return playerRef.current ? playerRef.current.rect(selOrNodeId) : null;
  }, []);

  const search = useCallback((query: string): SearchHit[] => {
    return playerRef.current ? playerRef.current.search(query) : [];
  }, []);

  const injectCSS = useCallback((css: string): (() => void) => {
    return playerRef.current ? playerRef.current.injectCSS(css) : NOOP_DISPOSE;
  }, []);

  const onFrame = useCallback(
    (fn: (ms: number, ctx: FrameContext) => void): (() => void) => {
      return playerRef.current ? playerRef.current.onFrame(fn) : NOOP_DISPOSE;
    },
    [],
  );

  return {
    ref,
    player,
    ready,
    error,
    ms,
    durationMs,
    playing,
    rate,
    copyMode,
    meta,
    cursor,
    activeMarker,
    play,
    pause,
    seek,
    playUntil,
    setRate,
    setCopyMode,
    rect,
    search,
    injectCSS,
    onFrame,
  };
}
