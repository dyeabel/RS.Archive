import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { TooltipProvider } from "@/components/ui/primitives";
import { TitleBar } from "@/components/TitleBar";
import { Sidebar, type EntryFilterKind } from "@/components/Sidebar";
import { Toolbar } from "@/components/Toolbar";
import {
  ArchiveTable,
  type DisplayArchiveRow,
  type SortDir,
  type SortField,
} from "@/components/ArchiveTable";
import { PreviewPane } from "@/components/PreviewPane";
import { OperationCenter, type ActiveJobMeta } from "@/components/OperationCenter";
import {
  CreateArchiveDialog,
  ExtractDialog,
  PasswordDialog,
  SettingsDialog,
} from "@/components/Dialogs";
import {
  cancelJob,
  checkForUpdate,
  getAppVersion,
  getContextMenuStatus,
  getQuickPlaces,
  getStartupAction,
  getStartupArchive,
  installUpdate,
  isArchiveFile,
  listArchive,
  listDiskDirectory,
  nativeStartDragOut,
  onJobFinished,
  onJobProgress,
  onWindowFileDrop,
  openFolderInExplorer,
  pickArchiveToOpen,
  prepareDragOut,
  previewArchiveEntry,
  setContextMenuEnabled,
  setJobPaused,
  setWindowMode,
  startCreate,
  startExtract,
  startTest,
  windowControls,
} from "@/lib/tauri";
import { basename, dirname, formatBytes, stripArchiveExtension } from "@/lib/format";
import type {
  ArchiveEntry,
  ArchiveListing,
  ContextMenuStatus,
  DensityMode,
  DiskItem,
  ExtractTarget,
  JobFinishedPayload,
  PreviewContent,
  ProgressEvent,
  QuickPlace,
  ThemeMode,
  UpdateInfo,
} from "@/types/archive";

interface HistoryFrame {
  kind: "archive" | "disk";
  path: string;
  subPath?: string;
}

const RECENT_STORAGE_KEY = "rustyrar.recentArchives";
const THEME_STORAGE_KEY = "rustyrar.theme";
const DENSITY_STORAGE_KEY = "rustyrar.density";

export function App() {
  const [theme, setTheme] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "dark" || saved === "gray" || saved === "light") return saved;
    return window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });
  const [density, setDensity] = useState<DensityMode>(() => {
    const saved = localStorage.getItem(DENSITY_STORAGE_KEY);
    if (saved === "compact" || saved === "comfortable" || saved === "standard") return saved;
    return "standard";
  });

  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [quickPlaces, setQuickPlaces] = useState<QuickPlace[]>([]);
  const [recentArchives, setRecentArchives] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem(RECENT_STORAGE_KEY);
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });

  // Explorer state
  const [listing, setListing] = useState<ArchiveListing | null>(null);
  const [archiveSubPath, setArchiveSubPath] = useState("");
  const [archivePassword, setArchivePassword] = useState<string | null>(null);
  const [diskPath, setDiskPath] = useState<string | null>(null);
  const [diskItems, setDiskItems] = useState<DiskItem[]>([]);

  const [history, setHistory] = useState<HistoryFrame[]>([]);
  const [historyIndex, setHistoryIndex] = useState(-1);

  const [searchQuery, setSearchQuery] = useState("");
  const [entryFilter, setEntryFilter] = useState<EntryFilterKind>("all");
  const [sortField, setSortField] = useState<SortField>("name");
  const [sortDir, setSortDir] = useState<SortDir>("asc");

  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(new Set());
  const [focusedPath, setFocusedPath] = useState<string | null>(null);
  const [lastSelectedAnchor, setLastSelectedAnchor] = useState<string | null>(null);

  // Preview state
  const [previewOpen, setPreviewOpen] = useState(false);
  const [previewEntry, setPreviewEntry] = useState<ArchiveEntry | null>(null);
  const [previewContent, setPreviewContent] = useState<PreviewContent | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);

  // Job / Operation Center state
  const [activeJobId, setActiveJobId] = useState<number | null>(null);
  const [activeJobMeta, setActiveJobMeta] = useState<ActiveJobMeta | null>(null);
  const [lastJobMeta, setLastJobMeta] = useState<ActiveJobMeta | null>(null);
  const [standaloneMode, setStandaloneMode] = useState(false);
  const [jobInBackground, setJobInBackground] = useState(false);
  const [jobProgress, setJobProgress] = useState<ProgressEvent | null>(null);
  const [lastOutcome, setLastOutcome] = useState<JobFinishedPayload | null>(null);
  const pendingActionRef = useRef<string | null>(null);
  const startupStartedRef = useRef(false);
  const activeArchiveRef = useRef<string | null>(null);

  // Dialogs
  const [createOpen, setCreateOpen] = useState(false);
  const [createInputs, setCreateInputs] = useState<string[]>([]);
  const [extractOpen, setExtractOpen] = useState(false);
  const [passwordPromptOpen, setPasswordPromptOpen] = useState(false);
  const [passwordPromptErr, setPasswordPromptErr] = useState<string | null>(null);
  const [pendingPasswordTarget, setPendingPasswordTarget] = useState<{
    path: string;
    action: "open" | "extract_here" | "extract_folder" | "test";
  } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [contextMenuStatus, setContextMenuStatus] = useState<ContextMenuStatus>({
    supported: false,
    enabled: false,
    executable: null,
  });
  const [appVersion, setAppVersion] = useState("0.3.1");
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [dropHover, setDropHover] = useState(false);
  const [bannerError, setBannerError] = useState<string | null>(null);

  const searchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    localStorage.setItem(THEME_STORAGE_KEY, theme);
  }, [theme]);

  useEffect(() => {
    document.documentElement.setAttribute("data-density", density);
    localStorage.setItem(DENSITY_STORAGE_KEY, density);
  }, [density]);

  const recordRecentArchive = useCallback((path: string) => {
    setRecentArchives((prev) => {
      const next = [path, ...prev.filter((p) => p !== path)].slice(0, 10);
      localStorage.setItem(RECENT_STORAGE_KEY, JSON.stringify(next));
      return next;
    });
  }, []);

  const pushHistory = useCallback((frame: HistoryFrame) => {
    setHistory((prev) => [...prev.slice(0, historyIndex + 1), frame]);
    setHistoryIndex((i) => i + 1);
  }, [historyIndex]);

  const openDiskFolder = useCallback(
    async (path: string, recordHist = true) => {
      setBannerError(null);
      try {
        const items = await listDiskDirectory(path);
        setListing(null);
        setArchiveSubPath("");
        setArchivePassword(null);
        setPreviewEntry(null);
        setPreviewContent(null);
        setDiskPath(path);
        setDiskItems(items);
        setSelectedPaths(new Set());
        setFocusedPath(null);
        setSearchQuery("");
        if (recordHist) {
          pushHistory({ kind: "disk", path });
        }
      } catch (err) {
        setBannerError(String((err as { message?: string })?.message ?? err));
      }
    },
    [pushHistory],
  );

  const openArchive = useCallback(
    async (path: string, password: string | null = null, recordHist = true) => {
      setBannerError(null);
      try {
        const data = await listArchive(path, password);
        setListing(data);
        setArchiveSubPath("");
        setArchivePassword(password);
        setDiskPath(null);
        setDiskItems([]);
        setSelectedPaths(new Set());
        setFocusedPath(null);
        setPreviewEntry(null);
        setPreviewContent(null);
        setEntryFilter("all");
        setSearchQuery("");
        recordRecentArchive(path);
        if (recordHist) {
          pushHistory({ kind: "archive", path, subPath: "" });
        }
      } catch (err) {
        const e = err as { code?: string; message?: string };
        if (e?.code === "password_required" || e?.code === "invalid_password") {
          setPendingPasswordTarget({ path, action: "open" });
          setPasswordPromptErr(
            e.code === "invalid_password" ? "Incorrect password. Try again." : null,
          );
          setPasswordPromptOpen(true);
        } else {
          setBannerError(e?.message ?? String(err));
        }
      }
    },
    [pushHistory, recordRecentArchive],
  );

  // Startup initialization + Tauri event listeners
  useEffect(() => {
    let disposed = false;
    let unlistenProgress: (() => void) | null = null;
    let unlistenFinished: (() => void) | null = null;
    let unlistenDrop: (() => void) | null = null;

    (async () => {
      const pUnlisten = await onJobProgress((payload) => {
        setJobProgress(payload.progress);
      });
      if (disposed) {
        pUnlisten();
        return;
      }
      unlistenProgress = pUnlisten;

      const fUnlisten = await onJobFinished((payload) => {
        setActiveJobId(null);
        setActiveJobMeta((prev) => {
          if (prev) setLastJobMeta(prev);
          return null;
        });
        setJobInBackground(false);
        setJobProgress(null);
        setLastOutcome(payload);
        if (payload.ok && payload.summary && pendingActionRef.current === "open_created") {
          pendingActionRef.current = null;
          openArchive(payload.summary.outputPath);
        } else if (!payload.ok && (payload.errorCode === "password_required" || payload.errorCode === "invalid_password")) {
          const pwArchive = activeArchiveRef.current;
          if (pwArchive) {
            setPendingPasswordTarget({ path: pwArchive, action: "extract_folder" });
            setPasswordPromptErr(
              payload.errorCode === "invalid_password" ? "Incorrect password." : null,
            );
            setPasswordPromptOpen(true);
          }
        }
      });
      if (disposed) {
        fUnlisten();
        return;
      }
      unlistenFinished = fUnlisten;

      const dUnlisten = await onWindowFileDrop(async (paths, type) => {
        if (type === "enter" || type === "over") {
          setDropHover(true);
          return;
        }
        setDropHover(false);
        if (type !== "drop" || paths.length === 0) return;

        if (paths.length === 1 && (await isArchiveFile(paths[0]))) {
          await openArchive(paths[0]);
        } else {
          setCreateInputs(paths);
          setCreateOpen(true);
        }
      });
      if (disposed) {
        dUnlisten();
        return;
      }
      unlistenDrop = dUnlisten;

      if (startupStartedRef.current) return;
      startupStartedRef.current = true;

      try {
        const [places, startup, startupAction, ctx, ver] = await Promise.all([
          getQuickPlaces(),
          getStartupArchive(),
          getStartupAction(),
          getContextMenuStatus(),
          getAppVersion(),
        ]);
        if (disposed) return;
        setQuickPlaces(places);
        setContextMenuStatus(ctx);
        setAppVersion(ver);

        // Silent background update check (fails quietly when offline)
        void checkForUpdate()
          .then((info) => {
            if (!disposed) setUpdateInfo(info);
          })
          .catch(() => {});

        if (startupAction) {
          setStandaloneMode(true);
          if (startupAction.kind === "extractHere" || startupAction.kind === "extractToFolder") {
            const archivePath = startupAction.archivePath;
            activeArchiveRef.current = archivePath;
            const parent = dirname(archivePath);
            if (parent) {
              void openDiskFolder(parent);
            }
            const target: ExtractTarget =
              startupAction.kind === "extractHere" ? { mode: "here" } : { mode: "to_folder" };
            const destLabel =
              startupAction.kind === "extractHere"
                ? parent
                : `${parent}\\${stripArchiveExtension(basename(archivePath))}`;
            const meta: ActiveJobMeta = {
              operation: "extract",
              sourcePath: archivePath,
              destinationLabel: destLabel,
            };
            setJobInBackground(false);
            setActiveJobMeta(meta);
            setLastJobMeta(meta);
            const jobId = await startExtract({
              archivePath,
              target,
              password: null,
              selectedEntries: [],
              overwrite: false,
            });
            setActiveJobId(jobId);
          } else if (startupAction.kind === "createZip") {
            const parent = dirname(startupAction.outputPath);
            if (parent) {
              void openDiskFolder(parent);
            }
            pendingActionRef.current = "open_created";
            const meta: ActiveJobMeta = {
              operation: "create",
              sourcePath: startupAction.outputPath,
              destinationLabel: `${startupAction.inputs.length} item(s)`,
            };
            setJobInBackground(false);
            setActiveJobMeta(meta);
            setLastJobMeta(meta);
            const jobId = await startCreate({
              inputs: startupAction.inputs,
              outputPath: startupAction.outputPath,
              format: "zip",
              level: "normal",
              password: null,
              threads: 0,
            });
            setActiveJobId(jobId);
          }
        } else if (startup) {
          await openArchive(startup);
        } else if (places.length > 0) {
          const downloads = places.find((p) => p.id === "downloads") ?? places[0];
          await openDiskFolder(downloads.path);
        }
      } catch (err) {
        setActiveJobMeta(null);
        setBannerError(String((err as { message?: string })?.message ?? err));
      }
    })();

    return () => {
      disposed = true;
      unlistenProgress?.();
      unlistenFinished?.();
      unlistenDrop?.();
    };
  }, []);

  // Derive visible entries for the active archive folder (or flattened search)
  const visibleArchiveRows = useMemo<DisplayArchiveRow[]>(() => {
    if (!listing) return [];
    const q = searchQuery.trim().toLowerCase();
    const rows: DisplayArchiveRow[] = [];
    const seenSubDirs = new Set<string>();

    if (q.length > 0 || entryFilter !== "all") {
      for (const e of listing.entries) {
        if (entryFilter === "files" && e.isDir) continue;
        if (entryFilter === "folders" && !e.isDir) continue;
        if (entryFilter === "encrypted" && !e.encrypted) continue;
        if (q && !e.path.toLowerCase().includes(q) && !e.name.toLowerCase().includes(q)) {
          continue;
        }
        rows.push({ entry: e, syntheticDir: false });
      }
      return rows;
    }

    const prefix = archiveSubPath ? `${archiveSubPath}/` : "";
    for (const e of listing.entries) {
      if (!e.path.startsWith(prefix)) continue;
      const rest = e.path.slice(prefix.length);
      if (!rest) continue;

      const slashIdx = rest.indexOf("/");
      if (slashIdx === -1) {
        if (e.isDir) {
          seenSubDirs.add(e.path);
        }
        rows.push({ entry: e, syntheticDir: false });
      } else {
        const folderName = rest.slice(0, slashIdx);
        const folderPath = `${prefix}${folderName}`;
        if (!seenSubDirs.has(folderPath)) {
          seenSubDirs.add(folderPath);
          const realFolder = listing.entries.find((x) => x.path === folderPath && x.isDir);
          rows.push({
            entry: realFolder ?? {
              path: folderPath,
              name: folderName,
              parent: archiveSubPath,
              isDir: true,
              size: 0,
              compressedSize: null,
              ratio: null,
              modified: null,
              encrypted: false,
              method: null,
              crc32: null,
            },
            syntheticDir: !realFolder,
          });
        }
      }
    }

    return rows;
  }, [listing, archiveSubPath, searchQuery, entryFilter]);

  const visibleDiskItems = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return diskItems;
    return diskItems.filter((item) => item.name.toLowerCase().includes(q));
  }, [diskItems, searchQuery]);

  const loadPreview = useCallback(
    async (entry: ArchiveEntry) => {
      if (!listing) return;
      setPreviewOpen(true);
      setPreviewEntry(entry);
      if (entry.isDir) {
        setPreviewContent(null);
        setPreviewError(null);
        return;
      }
      setPreviewLoading(true);
      setPreviewError(null);
      try {
        const res = await previewArchiveEntry(listing.archivePath, entry.path, archivePassword);
        setPreviewContent(res);
      } catch (err) {
        const e = err as { message?: string };
        setPreviewError(e?.message ?? String(err));
        setPreviewContent(null);
      } finally {
        setPreviewLoading(false);
      }
    },
    [listing, archivePassword],
  );

  const handleSelectRow = (path: string, mode: "single" | "toggle" | "range") => {
    const orderedPaths = listing
      ? visibleArchiveRows.map((r) => r.entry.path)
      : visibleDiskItems.map((d) => d.path);

    if (mode === "single") {
      setSelectedPaths(new Set([path]));
      setFocusedPath(path);
      setLastSelectedAnchor(path);
      if (listing && previewOpen) {
        const found = visibleArchiveRows.find((r) => r.entry.path === path);
        if (found) loadPreview(found.entry);
      }
    } else if (mode === "toggle") {
      setSelectedPaths((prev) => {
        const next = new Set(prev);
        if (next.has(path)) next.delete(path);
        else next.add(path);
        return next;
      });
      setFocusedPath(path);
      setLastSelectedAnchor(path);
    } else if (mode === "range") {
      const anchor = lastSelectedAnchor ?? orderedPaths[0];
      const a = orderedPaths.indexOf(anchor);
      const b = orderedPaths.indexOf(path);
      if (a >= 0 && b >= 0) {
        const [lo, hi] = a < b ? [a, b] : [b, a];
        setSelectedPaths(new Set(orderedPaths.slice(lo, hi + 1)));
      } else {
        setSelectedPaths(new Set([path]));
      }
      setFocusedPath(path);
    }
  };

  const navigateArchiveSubPath = (subPath: string) => {
    if (!listing) return;
    setArchiveSubPath(subPath);
    setSelectedPaths(new Set());
    setFocusedPath(null);
    pushHistory({ kind: "archive", path: listing.archivePath, subPath });
  };

  const goBack = () => {
    if (historyIndex <= 0) return;
    const target = history[historyIndex - 1];
    setHistoryIndex(historyIndex - 1);
    if (target.kind === "disk") {
      openDiskFolder(target.path, false);
    } else if (listing?.archivePath === target.path) {
      setArchiveSubPath(target.subPath ?? "");
    } else {
      openArchive(target.path, archivePassword, false);
    }
  };

  const goForward = () => {
    if (historyIndex >= history.length - 1) return;
    const target = history[historyIndex + 1];
    setHistoryIndex(historyIndex + 1);
    if (target.kind === "disk") {
      openDiskFolder(target.path, false);
    } else if (listing?.archivePath === target.path) {
      setArchiveSubPath(target.subPath ?? "");
    } else {
      openArchive(target.path, archivePassword, false);
    }
  };

  const goUp = () => {
    if (listing) {
      if (!archiveSubPath) return;
      const parts = archiveSubPath.split("/").filter(Boolean);
      parts.pop();
      navigateArchiveSubPath(parts.join("/"));
    } else if (diskPath) {
      const parent = dirname(diskPath);
      if (parent && parent !== diskPath) {
        openDiskFolder(parent);
      }
    }
  };

  const runExtract = async (
    target: ExtractTarget,
    overwrite = false,
    overridePassword: string | null = archivePassword,
    specificEntries?: string[],
    archivePathOverride?: string,
  ) => {
    const archivePath = archivePathOverride ?? listing?.archivePath;
    if (!archivePath) return;
    setLastOutcome(null);
    setBannerError(null);
    try {
      const selected = specificEntries ?? Array.from(selectedPaths);
      const parent = dirname(archivePath);
      const destinationLabel =
        target.mode === "custom"
          ? target.path
          : target.mode === "here"
            ? parent
            : `${parent}\\${stripArchiveExtension(basename(archivePath))}`;
      activeArchiveRef.current = archivePath;
      setJobInBackground(false);
      setActiveJobMeta({
        operation: "extract",
        sourcePath: archivePath,
        destinationLabel,
      });
      const jobId = await startExtract({
        archivePath,
        target,
        password: overridePassword,
        selectedEntries: selected,
        overwrite,
      });
      setActiveJobId(jobId);
    } catch (err) {
      setActiveJobMeta(null);
      setBannerError(String((err as { message?: string })?.message ?? err));
    }
  };

  const runTest = async () => {
    if (!listing) return;
    setLastOutcome(null);
    setBannerError(null);
    try {
      activeArchiveRef.current = listing.archivePath;
      setJobInBackground(false);
      setActiveJobMeta({
        operation: "test",
        sourcePath: listing.archivePath,
        destinationLabel: "CRC & integrity verification",
      });
      const jobId = await startTest(listing.archivePath, archivePassword);
      setActiveJobId(jobId);
    } catch (err) {
      setActiveJobMeta(null);
      setBannerError(String((err as { message?: string })?.message ?? err));
    }
  };

  const handleDragOutEntries = async (paths: string[]) => {
    if (!listing || paths.length === 0) return;
    try {
      const extractedPaths = await prepareDragOut(listing.archivePath, paths, archivePassword);
      await nativeStartDragOut(extractedPaths);
    } catch (err) {
      setBannerError(String((err as { message?: string })?.message ?? err));
    }
  };

  // Global keyboard shortcuts & Arke-style list cursor navigation
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      const targetTag = (ev.target as HTMLElement | null)?.tagName;
      const inInput = targetTag === "INPUT" || targetTag === "TEXTAREA";

      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "f") {
        ev.preventDefault();
        searchInputRef.current?.focus();
      } else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "o") {
        ev.preventDefault();
        pickArchiveToOpen().then((p) => { if (p) void openArchive(p); });
      } else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "a" && !inInput) {
        ev.preventDefault();
        const allPaths = listing
          ? visibleArchiveRows.map((r) => r.entry.path)
          : visibleDiskItems.map((d) => d.path);
        setSelectedPaths(new Set(allPaths));
      } else if ((ev.key === "ArrowDown" || ev.key === "ArrowUp") && !inInput) {
        const ordered = listing
          ? visibleArchiveRows.map((r) => r.entry.path)
          : visibleDiskItems.map((d) => d.path);
        if (ordered.length === 0) return;
        ev.preventDefault();
        const curIdx = focusedPath ? ordered.indexOf(focusedPath) : -1;
        const nextIdx =
          ev.key === "ArrowDown"
            ? Math.min(ordered.length - 1, curIdx + 1)
            : curIdx <= 0
              ? 0
              : curIdx - 1;
        const nextPath = ordered[nextIdx];
        setFocusedPath(nextPath);
        setSelectedPaths(new Set([nextPath]));
        setLastSelectedAnchor(nextPath);
        if (listing && previewOpen) {
          const found = visibleArchiveRows.find((r) => r.entry.path === nextPath);
          if (found) loadPreview(found.entry);
        }
      } else if (ev.key === "Enter" && !inInput && focusedPath) {
        ev.preventDefault();
        if (listing) {
          const row = visibleArchiveRows.find((r) => r.entry.path === focusedPath);
          if (row) {
            if (row.entry.isDir) navigateArchiveSubPath(row.entry.path);
            else loadPreview(row.entry);
          }
        } else {
          const item = visibleDiskItems.find((d) => d.path === focusedPath);
          if (item) {
            if (item.isDir) openDiskFolder(item.path);
            else if (item.isArchive) openArchive(item.path);
          }
        }
      } else if (ev.key === " " && !inInput) {
        if (listing && focusedPath) {
          ev.preventDefault();
          const row = visibleArchiveRows.find((r) => r.entry.path === focusedPath);
          if (row && !row.entry.isDir) {
            if (previewOpen && previewEntry?.path === row.entry.path) {
              setPreviewOpen(false);
            } else {
              loadPreview(row.entry);
            }
          }
        }
      } else if (ev.key === "Backspace" && !inInput) {
        ev.preventDefault();
        goUp();
      } else if (ev.key === "Escape" && !inInput) {
        if (searchQuery) setSearchQuery("");
        else setSelectedPaths(new Set());
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    listing,
    focusedPath,
    visibleArchiveRows,
    visibleDiskItems,
    previewOpen,
    previewEntry,
    searchQuery,
    loadPreview,
    openArchive,
    openDiskFolder,
  ]);

  const cycleTheme = () => {
    setTheme((t) => (t === "light" ? "dark" : t === "dark" ? "gray" : "light"));
  };

  const selectedSizeSum = useMemo(() => {
    if (listing) {
      return visibleArchiveRows
        .filter((r) => selectedPaths.has(r.entry.path) && !r.entry.isDir)
        .reduce((acc, r) => acc + r.entry.size, 0);
    }
    return visibleDiskItems
      .filter((d) => selectedPaths.has(d.path) && !d.isDir)
      .reduce((acc, d) => acc + d.size, 0);
  }, [listing, visibleArchiveRows, visibleDiskItems, selectedPaths]);

  const canUp = listing ? archiveSubPath.length > 0 : Boolean(diskPath && dirname(diskPath) !== diskPath);

  if (standaloneMode) {
    return (
      <TooltipProvider>
        <OperationCenter
          standalone
          activeJobId={activeJobId}
          jobMeta={activeJobMeta ?? lastJobMeta}
          progress={jobProgress}
          lastOutcome={lastOutcome}
          inBackground={false}
          onToggleBackground={() => void windowControls.minimize()}
          onTogglePause={(id, paused) => {
            void setJobPaused(id, paused);
          }}
          onCancel={(id) => {
            void cancelJob(id);
          }}
          onDismissOutcome={() => setLastOutcome(null)}
          onMinimizeWindow={() => void windowControls.minimize()}
          onCloseWindow={() => void windowControls.close()}
          onOpenFolder={(p) => {
            const targetDir = p.toLowerCase().endsWith(".zip") ? dirname(p) : p;
            void openFolderInExplorer(targetDir);
          }}
          onOpenFullApp={() => {
            setStandaloneMode(false);
            void setWindowMode(false);
          }}
        />
        <PasswordDialog
          open={passwordPromptOpen}
          archiveName={pendingPasswordTarget ? basename(pendingPasswordTarget.path) : "archive"}
          errorMessage={passwordPromptErr}
          onOpenChange={setPasswordPromptOpen}
          onSubmit={async (pw) => {
            setPasswordPromptOpen(false);
            if (!pendingPasswordTarget) return;
            const targetArchive = pendingPasswordTarget.path;
            const action = pendingPasswordTarget.action;
            if (action === "extract_folder") {
              void runExtract({ mode: "to_folder" }, true, pw, undefined, targetArchive);
            } else if (action === "extract_here") {
              void runExtract({ mode: "here" }, true, pw, undefined, targetArchive);
            } else {
              await openArchive(targetArchive, pw);
            }
          }}
        />
      </TooltipProvider>
    );
  }

  return (
    <TooltipProvider>
      <div className="flex h-screen w-screen flex-col overflow-hidden bg-[var(--rr-frame)] text-foreground">
        <TitleBar
          canBack={historyIndex > 0}
          canForward={historyIndex < history.length - 1}
          canUp={canUp}
          onBack={goBack}
          onForward={goForward}
          onUp={goUp}
          searchQuery={searchQuery}
          onSearchChange={setSearchQuery}
          searchInputRef={searchInputRef}
          theme={theme}
          onCycleTheme={cycleTheme}
          onOpenSettings={() => setSettingsOpen(true)}
          updateAvailableVersion={updateInfo?.updateAvailable ? updateInfo.latestVersion : null}
        />

        <div className="flex min-h-0 flex-1">
          <Sidebar
            collapsed={sidebarCollapsed}
            onToggleCollapse={() => setSidebarCollapsed((c) => !c)}
            quickPlaces={quickPlaces}
            activeDiskPath={diskPath}
            activeArchivePath={listing?.archivePath ?? null}
            recentArchives={recentArchives}
            onOpenDiskPlace={(p) => openDiskFolder(p)}
            onOpenArchive={(p) => openArchive(p)}
            entryFilter={entryFilter}
            onChangeFilter={setEntryFilter}
            hasOpenArchive={Boolean(listing)}
          />

          {/* Arke Raised Paper Sheet */}
          <main
            className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-[var(--rr-r-paper)] bg-[var(--rr-paper)] shadow-[var(--rr-elev-paper)]"
            style={{
              marginRight: "var(--rr-paper-gap)",
              marginBottom: "var(--rr-paper-gap)",
            }}
          >
            <Toolbar
              listing={listing}
              archiveSubPath={archiveSubPath}
              diskPath={diskPath}
              selectedCount={selectedPaths.size}
              previewOpen={previewOpen}
              onNavigateArchiveSubPath={navigateArchiveSubPath}
              onNavigateDiskPath={(p) => openDiskFolder(p)}
              onOpenArchiveDialog={() => pickArchiveToOpen().then((p) => { if (p) void openArchive(p); })}
              onOpenCreateDialog={() => {
                if (diskPath && selectedPaths.size > 0) {
                  setCreateInputs(Array.from(selectedPaths));
                } else {
                  setCreateInputs([]);
                }
                setCreateOpen(true);
              }}
              onExtractHere={() => runExtract({ mode: "here" })}
              onExtractToFolder={() => runExtract({ mode: "to_folder" })}
              onExtractCustom={() => setExtractOpen(true)}
              onTestArchive={runTest}
              onTogglePreview={() => {
                if (previewOpen) {
                  setPreviewOpen(false);
                } else {
                  setPreviewOpen(true);
                  const firstSel = Array.from(selectedPaths)[0];
                  const found = visibleArchiveRows.find((r) => r.entry.path === firstSel);
                  if (found) loadPreview(found.entry);
                }
              }}
              onEnterPassword={() => {
                if (!listing) return;
                setPendingPasswordTarget({ path: listing.archivePath, action: "open" });
                setPasswordPromptErr(null);
                setPasswordPromptOpen(true);
              }}
              busy={activeJobId !== null}
            />

            {bannerError ? (
              <div className="flex items-center justify-between border-b border-[var(--rr-line)] bg-[var(--rr-danger-surface)] px-3 py-1.5 text-[12px] text-foreground">
                <span className="truncate">{bannerError}</span>
                <button
                  type="button"
                  onClick={() => setBannerError(null)}
                  className="ml-2 cursor-pointer text-[12px] font-medium underline"
                >
                  Dismiss
                </button>
              </div>
            ) : null}

            <div className="flex min-h-0 flex-1 overflow-hidden">
              <ArchiveTable
                mode={listing ? "archive" : diskPath ? "disk" : "empty"}
                archiveRows={visibleArchiveRows}
                diskItems={visibleDiskItems}
                selectedPaths={selectedPaths}
                focusedPath={focusedPath}
                sortField={sortField}
                sortDir={sortDir}
                onSortChange={(f) => {
                  if (sortField === f) {
                    setSortDir((d) => (d === "asc" ? "desc" : "asc"));
                  } else {
                    setSortField(f);
                    setSortDir("asc");
                  }
                }}
                onSelectRow={handleSelectRow}
                onOpenArchiveEntry={(row) => {
                  if (row.entry.isDir) {
                    navigateArchiveSubPath(row.entry.path);
                  } else {
                    loadPreview(row.entry);
                  }
                }}
                onOpenDiskItem={(item) => {
                  if (item.isDir) {
                    openDiskFolder(item.path);
                  } else if (item.isArchive) {
                    openArchive(item.path);
                  } else {
                    setCreateInputs([item.path]);
                    setCreateOpen(true);
                  }
                }}
                onExtractSelectedToFolder={() => runExtract({ mode: "to_folder" })}
                onExtractSelectedHere={() => runExtract({ mode: "here" })}
                onPreviewEntry={loadPreview}
                onDragOutEntries={handleDragOutEntries}
                onCreateFromDiskSelection={() => {
                  setCreateInputs(Array.from(selectedPaths));
                  setCreateOpen(true);
                }}
                onOpenArchiveDialog={() => pickArchiveToOpen().then((p) => { if (p) void openArchive(p); })}
                onOpenCreateDialog={() => {
                  setCreateInputs([]);
                  setCreateOpen(true);
                }}
                isSearchActive={searchQuery.trim().length > 0 || entryFilter !== "all"}
                dropHover={dropHover}
              />

              {listing && previewOpen ? (
                <PreviewPane
                  entry={previewEntry}
                  preview={previewContent}
                  loading={previewLoading}
                  error={previewError}
                  onClose={() => setPreviewOpen(false)}
                  onExtractEntry={(entry) =>
                    runExtract({ mode: "to_folder" }, true, archivePassword, [entry.path])
                  }
                  onEnterPassword={() => {
                    setPendingPasswordTarget({ path: listing.archivePath, action: "open" });
                    setPasswordPromptErr(null);
                    setPasswordPromptOpen(true);
                  }}
                />
              ) : null}
            </div>

            {/* Arke Status Chip Strip */}
            <footer className="flex h-7 shrink-0 items-center justify-between border-t border-[var(--rr-line)] px-3 text-[12px] tabular-nums text-[var(--rr-text-muted)]">
              <div className="flex items-center gap-3">
                {listing ? (
                  <>
                    <span>
                      {visibleArchiveRows.length} items ({listing.entryCount} files, {listing.folderCount} folders)
                    </span>
                    {selectedPaths.size > 0 ? (
                      <span className="text-foreground">
                        {selectedPaths.size} selected ({formatBytes(selectedSizeSum)})
                      </span>
                    ) : null}
                  </>
                ) : diskPath ? (
                  <>
                    <span>{visibleDiskItems.length} items</span>
                    {selectedPaths.size > 0 ? (
                      <span className="text-foreground">
                        {selectedPaths.size} selected ({formatBytes(selectedSizeSum)})
                      </span>
                    ) : null}
                  </>
                ) : (
                  <span>Ready</span>
                )}
              </div>

              <div className="flex items-center gap-3">
                {listing ? (
                  <span>
                    Archive: {formatBytes(listing.archiveSize)} · Uncompressed: {formatBytes(listing.totalUncompressed)}
                  </span>
                ) : (
                  <span>Drag files here to compress or extract</span>
                )}
              </div>
            </footer>
          </main>
        </div>

        <OperationCenter
          activeJobId={activeJobId}
          jobMeta={activeJobMeta}
          progress={jobProgress}
          lastOutcome={lastOutcome}
          inBackground={jobInBackground}
          onToggleBackground={() => setJobInBackground((b) => !b)}
          onTogglePause={(id, paused) => {
            void setJobPaused(id, paused);
          }}
          onCancel={(id) => {
            void cancelJob(id);
          }}
          onDismissOutcome={() => setLastOutcome(null)}
        />

        <CreateArchiveDialog
          open={createOpen}
          initialInputs={createInputs}
          onOpenChange={setCreateOpen}
          onConfirm={async (opts) => {
            setLastOutcome(null);
            setBannerError(null);
            try {
              pendingActionRef.current = "open_created";
              setJobInBackground(false);
              setActiveJobMeta({
                operation: "create",
                sourcePath: opts.outputPath,
                destinationLabel: `${opts.inputs.length} item(s) · ${opts.format.toUpperCase()}`,
              });
              // The save dialog has already asked about replacing the file.
              const jobId = await startCreate({ ...opts, overwrite: true });
              setActiveJobId(jobId);
            } catch (err) {
              pendingActionRef.current = null;
              setActiveJobMeta(null);
              setBannerError(String((err as { message?: string })?.message ?? err));
            }
          }}
        />

        {listing ? (
          <ExtractDialog
            open={extractOpen}
            archivePath={listing.archivePath}
            selectedCount={selectedPaths.size}
            onOpenChange={setExtractOpen}
            onConfirm={(target, overwrite, pw) => runExtract(target, overwrite, pw ?? archivePassword)}
          />
        ) : null}

        <PasswordDialog
          open={passwordPromptOpen}
          archiveName={pendingPasswordTarget ? basename(pendingPasswordTarget.path) : "archive"}
          errorMessage={passwordPromptErr}
          onOpenChange={setPasswordPromptOpen}
          onSubmit={async (pw) => {
            setPasswordPromptOpen(false);
            if (!pendingPasswordTarget) return;
            const targetArchive = pendingPasswordTarget.path;
            const action = pendingPasswordTarget.action;
            await openArchive(targetArchive, pw);
            if (action === "extract_folder") {
              void runExtract({ mode: "to_folder" }, true, pw, undefined, targetArchive);
            } else if (action === "extract_here") {
              void runExtract({ mode: "here" }, true, pw, undefined, targetArchive);
            }
          }}
        />

        <SettingsDialog
          open={settingsOpen}
          onOpenChange={setSettingsOpen}
          theme={theme}
          onThemeChange={setTheme}
          density={density}
          onDensityChange={setDensity}
          contextMenuStatus={contextMenuStatus}
          onToggleContextMenu={async (enable) => {
            const next = await setContextMenuEnabled(enable);
            setContextMenuStatus(next);
          }}
          appVersion={appVersion}
          updateInfo={updateInfo}
          checkingUpdate={checkingUpdate}
          installingUpdate={installingUpdate}
          updateError={updateError}
          onCheckUpdate={async () => {
            setCheckingUpdate(true);
            setUpdateError(null);
            try {
              const info = await checkForUpdate();
              setUpdateInfo(info);
            } catch (err) {
              setUpdateError(String((err as { message?: string })?.message ?? err));
            } finally {
              setCheckingUpdate(false);
            }
          }}
          onInstallUpdate={async () => {
            if (!updateInfo?.installerUrl || !updateInfo.installerName) return;
            setInstallingUpdate(true);
            setUpdateError(null);
            try {
              await installUpdate(updateInfo.installerUrl, updateInfo.installerName);
            } catch (err) {
              setUpdateError(String((err as { message?: string })?.message ?? err));
              setInstallingUpdate(false);
            }
          }}
        />
      </div>
    </TooltipProvider>
  );
}
