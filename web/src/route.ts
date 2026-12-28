import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { MOCK } from "./api";

export type Tab = "real" | "new" | "record" | "watch" | "boosts";
export const TABS: Tab[] = ["real", "new", "record", "watch", "boosts"];
export const PATHS: Record<Tab, string> = { real: "/", new: "/new", record: "/record", watch: "/watchlist", boosts: "/boosts" };
export const QUERY = MOCK ? location.search : ""; // sample mode survives navigation
interface Entry { tab?: Tab; inApp?: boolean }
export interface Route { tab: Tab; open: string | null }

export const entry = () => (history.state ?? {}) as Entry;
export function readRoute(): Route {
  const open = /^\/t\/(0x[0-9a-f]{40})\/?$/i.exec(location.pathname)?.[1]?.toLowerCase() ?? null;
  return { tab: (open ? entry().tab : TABS.find((k) => PATHS[k] === location.pathname)) ?? "real", open };
}
export function useRoute() {
  const [route, setRoute] = useState(readRoute);
  useEffect(() => { const f = () => setRoute(readRoute()); addEventListener("popstate", f); return () => removeEventListener("popstate", f); }, []);
  const go = useCallback((path: string, state: Entry = {}, replace = false) => {
    history[replace ? "replaceState" : "pushState"](state, "", path + QUERY);
    setRoute(readRoute());
  }, []);
  return [route, go] as const;
}
export function useMedia(query: string): boolean {
  const [list] = useState(() => matchMedia(query));
  return useSyncExternalStore((f) => { list.addEventListener("change", f); return () => list.removeEventListener("change", f); }, () => list.matches);
}
export const plainClick = (e: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; button: number }) => !(e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button);

/** State kept in this browser. Storage can be unavailable (private mode) or hold old data. */
export function useSaved<V>(name: string, first: V, valid: (v: unknown) => v is V) {
  const key = (MOCK ? "xscan.mock." : "xscan.") + name;
  const [value, setValue] = useState<V>(() => {
    try { const v: unknown = JSON.parse(localStorage.getItem(key) ?? "null"); return valid(v) ? v : first; } catch { return first; }
  });
  useEffect(() => { try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* not available */ } }, [key, value]);
  return [value, setValue] as const;
}
