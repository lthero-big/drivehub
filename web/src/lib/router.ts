import { useEffect, useState } from "react";
import {
  canAccessAdminRoute,
  legacyAdminRedirect,
  legacyRouteRedirect,
  parseHash,
  type Route,
} from "./routeRules";

export { canAccessAdminRoute, legacyAdminRedirect, legacyRouteRedirect, parseHash, type Route };

/** Hash routes: #/files/<path>, #/search?q=, #/admin/<tab>, #/account, #/tasks … */
export function parse(): Route {
  return parseHash(location.hash);
}

export function useRoute(): Route {
  const [r, setR] = useState(parse);
  useEffect(() => {
    const f = () => setR(parse());
    window.addEventListener("hashchange", f);
    return () => window.removeEventListener("hashchange", f);
  }, []);
  return r;
}

export const go = (h: string) => {
  location.hash = h;
};

/** Replaces the current history entry so redirects never trap the browser Back button. */
export const replaceRoute = (h: string) => {
  location.replace(h);
};

export const filesHref = (path: string) =>
  "#/files" + (path === "/" ? "" : path.split("/").map(encodeURIComponent).join("/"));
