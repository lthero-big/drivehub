import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { call, client, CLIENT_HEADERS, ok, tokens, type AuthStatus, type VersionInfo } from "./lib/api";
import { Ctx } from "./lib/app";
import { mediaPool, shouldClearMediaPoolOnUserChange } from "./lib/mediaPool";
import { shareFolder } from "./lib/shareFolder";
import { tabs } from "./lib/tabs";
import { linkNotice, oauthReturn } from "./lib/oauth";
import { canAccessAdminRoute, go, legacyRouteRedirect, replaceRoute, useRoute } from "./lib/router";
import { useSkin, useTheme } from "./lib/theme";
import { Button, Overlays } from "./ui/ui";
import { AppSkeleton, PageSkeleton, routeSkeleton, SkFileRows } from "./ui/r6";
import { AuthPage, OAuthPending, TokenPage } from "./pages/Auth";
import { Layout } from "./components/Layout";
import { FilesArea } from "./components/Editor";
import { UploadQueue } from "./components/UploadQueue";
import { ShareFolderDock } from "./components/ShareFolder";
import { FilmProgressDock } from "./components/FilmProgressDock";
import { MoveQueue } from "./components/MoveQueue";
import { CommandPalette } from "./components/CommandPalette";
import { UpdateBanner } from "./components/UpdateBanner";
import { startVersionWatch, useVersion } from "./lib/version";

const SearchPage = lazy(() => import("./pages/Search").then((m) => ({ default: m.SearchPage })));
const TasksPage = lazy(() => import("./pages/Tasks").then((m) => ({ default: m.TasksPage })));
const AccountPage = lazy(() => import("./pages/Account").then((m) => ({ default: m.AccountPage })));
const DashboardPage = lazy(() => import("./pages/admin/Dashboard").then((m) => ({ default: m.DashboardPage })));
const MountsPage = lazy(() => import("./pages/admin/Mounts").then((m) => ({ default: m.MountsPage })));
const UsersPage = lazy(() => import("./pages/admin/Users").then((m) => ({ default: m.UsersPage })));
const GroupsPage = lazy(() => import("./pages/admin/Groups").then((m) => ({ default: m.GroupsPage })));
const RolesPage = lazy(() => import("./pages/admin/Roles").then((m) => ({ default: m.RolesPage })));
const AclPage = lazy(() => import("./pages/admin/Acl").then((m) => ({ default: m.AclPage })));
const AuditPage = lazy(() => import("./pages/admin/Audit").then((m) => ({ default: m.AuditPage })));
const StatsPage = lazy(() => import("./pages/Stats").then((m) => ({ default: m.StatsPage })));
const SharesPage = lazy(() => import("./pages/Shares").then((m) => ({ default: m.SharesPage })));
const GalleriesPage = lazy(() => import("./pages/Galleries").then((m) => ({ default: m.GalleriesPage })));
const FilmsPage = lazy(() => import("./pages/Films").then((m) => ({ default: m.FilmsPage })));
const GalleryPublicPage = lazy(() => import("./pages/GalleryPublic").then((m) => ({ default: m.GalleryPublicPage })));
const SharePublicPage = lazy(() => import("./pages/SharePublic").then((m) => ({ default: m.SharePublicPage })));
const PickupBox = lazy(() => import("./pages/SharePublic").then((m) => ({ default: m.PickupBox })));
const AccessPage = lazy(() => import("./pages/admin/Access").then((m) => ({ default: m.AccessPage })));
const ServicePage = lazy(() => import("./pages/admin/Service").then((m) => ({ default: m.ServicePage })));
const UpdatePage = lazy(() => import("./pages/admin/Update").then((m) => ({ default: m.UpdatePage })));
const AiCenterPage = lazy(() => import("./pages/admin/AiCenter").then((m) => ({ default: m.AiCenterPage })));

type Compat = { status: string; min_version?: string; reason?: string };

function isGalleryRoute(pathname: string): boolean {
  return pathname === "/g" || pathname.startsWith("/g/");
}

export default function App() {
  // Completely bypass DriveHub login wall, sidebar, and bootstrap API calls on `/g` & `/g/*`
  if (isGalleryRoute(location.pathname)) {
    return (
      <>
        <Suspense
          fallback={
            <div className="flex min-h-dvh items-center justify-center bg-[#f5f2ea] text-sm text-[#6b655c]">
              正在进入摄影展厅…
            </div>
          }
        >
          <GalleryPublicPage />
        </Suspense>
        <Overlays />
      </>
    );
  }
  return <DriveHubApp />;
}

function DriveHubApp() {
  const route = useRoute();
  const [theme, setTheme] = useTheme();
  useSkin();
  const [status, setStatus] = useState<AuthStatus | null>(null);
  const [failed, setFailed] = useState(false);
  const [ver, setVer] = useState<VersionInfo | null>(null);
  const [compat, setCompat] = useState<Compat | null>(null);
  const [palette, setPalette] = useState(false);
  const [fsVersion, setFsVersion] = useState(0);
  const [guest, setGuest] = useState(() => sessionStorage.getItem("dh_guest") === "1");
  const [oauthTicket, setOauthTicket] = useState<string | null>(null);
  const [oauthErr, setOauthErr] = useState<string | null>(null);
  const [oauthBusy, setOauthBusy] = useState(!!oauthReturn);
  const [filesVisited, setFilesVisited] = useState(() => route.name === "files");
  const lastFilesPathRef = useRef(route.name === "files" ? "/" + route.rest : "/");
  if (route.name === "files") {
    lastFilesPathRef.current = "/" + route.rest;
  }
  const live = useVersion();
  const legacyRedirect = !location.pathname.startsWith("/s/") ? legacyRouteRedirect(route) : null;

  useEffect(() => {
    if (route.name === "files") setFilesVisited(true);
  }, [route.name]);

  useEffect(() => {
    if (legacyRedirect) replaceRoute(legacyRedirect);
  }, [legacyRedirect]);

  const reload = useCallback(() => {
    setGuest(sessionStorage.getItem("dh_guest") === "1");
    call<AuthStatus>("GET", "/api/auth/status")
      .then((s) => (setStatus(s), setFailed(false)))
      .catch(() => setFailed(true));
  }, []);

  useEffect(() => {
    oauthReturn?.then((r) => {
      if (r.kind === "totp") setOauthTicket(r.ticket);
      else if (r.kind === "linked" || (r.kind === "error" && tokens.get())) {
        linkNotice.current = { ok: r.kind === "linked", text: r.text };
        go("#/account/security");
      } else if (r.kind === "error") setOauthErr(r.text);
      setOauthBusy(false);
    });
    ok(client.GET("/api/version")).then(setVer).catch(() => {});
    startVersionWatch();
    fetch("/api/v1/health", { headers: CLIENT_HEADERS }).then(async (r) => {
      if (r.status === 426 || r.status === 400) setCompat(await r.json());
    });
    reload();
    return tokens.subscribe(reload);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPalette((p) => !p);
      }
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, []);

  const me = status?.me ?? null;
  const prevUserIdRef = useRef<number | null>(null);
  useEffect(() => {
    const uid = me?.id ?? null;
    if (shouldClearMediaPoolOnUserChange(prevUserIdRef.current, uid)) {
      mediaPool.clearAll();
      shareFolder.clear();
      if (uid !== null) {
        const cur = tabs.get();
        mediaPool.syncTabs(cur.tabs, cur.active);
      }
    }
    prevUserIdRef.current = uid;
  }, [me?.id]);
  useEffect(() => {
    if (status && !me && !guest) {
      mediaPool.clearAll();
      shareFolder.clear();
    }
  }, [status, me, guest]);
  const ctx = useMemo(
    () =>
      status && {
        status,
        me,
        isAdmin: me?.role === "admin" || !status.initialized,
        reload,
        openPalette: () => setPalette(true),
        fsVersion,
        bumpFs: () => setFsVersion((v) => v + 1),
      },
    [status, me, reload, fsVersion],
  );

  const banner = compat && compat.status !== "ok" && (
    <div role="alert" className="bg-warn/15 px-4 py-2 text-center text-[13px] text-warn">
      {compat.status === "client_too_old" && `Web 版本过旧，请刷新或升级到 ${compat.min_version} 以上`}
      {compat.status === "server_too_old" && "服务端版本过旧，请升级服务端"}
      {compat.status === "invalid" && `版本号无效：${compat.reason}`}
    </div>
  );

  if (location.pathname.startsWith("/s/"))
    return (
      <>
        <UpdateBanner />
        <Suspense fallback={<div className="mx-auto max-w-3xl p-6"><SkFileRows rows={5} /></div>}>
          <SharePublicPage />
        </Suspense>
        <Overlays />
      </>
    );
  if ((route.name === "verify" || route.name === "reset") && route.q.get("token"))
    return (
      <>
        <TokenPage kind={route.name} token={route.q.get("token")!} />
        <Overlays />
      </>
    );
  if (!status || !ctx)
    return (
      failed ? <div className="flex h-full items-center justify-center"><p className="text-sm text-danger">无法连接服务器，请稍后刷新</p></div> : <AppSkeleton />
    );
  if (oauthBusy) return <OAuthPending />;
  if (!status.initialized || oauthTicket || (!me && !guest))
    return (
      <Ctx.Provider value={ctx}>
        {banner}
        <UpdateBanner />
        <AuthPage status={status} onDone={() => (setOauthTicket(null), setOauthErr(null), reload())} totpTicket={oauthTicket} error={oauthErr} />
        {status.initialized && !oauthTicket && (
          <p className="-mt-6 pb-8 text-center text-[13px]">
            <Button variant="ghost" size="sm" onClick={() => (sessionStorage.setItem("dh_guest", "1"), setGuest(true))}>以访客身份浏览公开目录</Button>
          </p>
        )}
        <Suspense fallback={null}>
          <PickupBox />
        </Suspense>
        <Overlays />
      </Ctx.Provider>
    );

  const admin = ctx.isAdmin;
  const page = (() => {
    switch (route.name) {
      case "search":
        return <SearchPage initial={route.q.get("q") ?? ""} />;
      case "tasks":
        return <TasksPage />;
      case "shares":
        return me ? <SharesPage /> : null;
      case "galleries":
        return me ? <GalleriesPage /> : null;
      case "films":
        return me ? <FilmsPage subRoute={route.rest} /> : null;
      case "stats":
        return me ? <StatsPage /> : null;
      case "account":
        return me ? <AccountPage tab={route.rest} /> : null;
      case "admin": {
        if (legacyRedirect) return null;
        if (!canAccessAdminRoute(route.rest, admin, me?.caps ?? [])) {
          const sub = route.rest.replace(/\/+$/, "").split("/")[0];
          const adminOnly = !sub || sub === "dashboard" || sub === "update" || !(me?.caps?.length);
          return (
            <p className="py-10 text-center text-sm text-muted" data-admin-denied="">
              {adminOnly ? "仅管理员可用" : "无权访问此页面"}
            </p>
          );
        }
        const sub = route.rest.replace(/\/+$/, "").split("/")[0];
        return (
          <div className="mx-auto max-w-6xl py-4">
            {sub === "mounts" ? <MountsPage /> : sub === "users" ? <UsersPage /> : sub === "groups" ? <GroupsPage /> : sub === "roles" ? <RolesPage /> : sub === "acl" ? <AclPage initialPath={route.q.get("path") ?? "/"} /> : sub === "audit" ? <AuditPage /> : sub === "ai" ? <AiCenterPage tab={route.rest.split("/")[1]} /> : sub === "access" ? <AccessPage /> : sub === "service" ? <ServicePage /> : sub === "update" ? <UpdatePage /> : <DashboardPage />}
          </div>
        );
      }
      default:
        return null;
    }
  })();

  return (
    <Ctx.Provider value={ctx}>
      <div className="flex h-full flex-col">
        {banner}
        <UpdateBanner />
        <div className="min-h-0 flex-1">
          <Layout route={route} theme={theme} setTheme={setTheme} serverVersion={live.current ?? ver?.server_version} updateAvailable={live.updateAvailable}>
            {filesVisited && (
              <FilesArea
                path={lastFilesPathRef.current}
                openParam={route.name === "files" ? route.q.get("open") : null}
                activeRoute={route.name === "files"}
              />
            )}
            {route.name !== "files" && (
              <Suspense fallback={<PageSkeleton kind={routeSkeleton(route.name, route.rest)} />}>
                <div key={route.name === "admin" ? `admin/${route.rest.replace(/\/+$/, "").split("/")[0] || "dashboard"}` : route.name} className="page-in h-full">
                  {page}
                </div>
              </Suspense>
            )}
          </Layout>
        </div>
      </div>
      <div className="dh-queue-stack pointer-events-none fixed right-3 bottom-3 z-40 flex w-[calc(100vw-1.5rem)] max-w-sm flex-col items-end gap-3">
        <FilmProgressDock enabled={!!me} activeRoute={route.name} />
        <ShareFolderDock enabled={!!me} />
        <UploadQueue />
      </div>
      <CommandPalette open={palette} onClose={() => setPalette(false)} setTheme={setTheme} />
      <Overlays topSlot={<MoveQueue />} />
    </Ctx.Provider>
  );
}
