import React, { startTransition, useEffect, useMemo, useRef, useState } from "react";
import { Play, RefreshCw, Search, TerminalSquare, Trash2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { cn, formatTs, shortPath } from "@/lib/utils";

const EMPTY_STATE = {
  devices: [],
  logs: {},
  monitor_logs: {},
  activity: [],
  package: null,
  package_catalog: [],
  settings: {
    auto_flash: true,
    max_parallel: 4,
    poll_interval: 1,
    baud_override: null,
    package_scan_dir: "",
    default_monitor_baud: 115200,
    reopen_monitor_after_flash: false,
    logo_path: null,
    favicon_path: null,
  },
  branding: {
    company_name: "PrimivTech",
    app_name: "DeviceBreeder",
    has_logo: false,
  },
  health: {
    status: "starting",
  },
  watcher_running: false,
  generated_at: null,
};

const FLASHING_STATES = new Set(["queued", "probing", "flashing", "verifying"]);
const EMPTY_LINES = [];

function preserveEqualFields(current, incoming) {
  return Object.fromEntries(Object.entries(incoming).map(([key, value]) => [
    key, JSON.stringify(current[key]) === JSON.stringify(value) ? current[key] : value,
  ]));
}

function resolveTabFromHash() {
  return window.location.hash.replace("#", "").toLowerCase() === "firmware" ? "firmware" : "dashboard";
}

function packageHealthVariant(ok) {
  return ok ? "success" : "destructive";
}

function statusVariant(status) {
  if (["ready", "completed", "monitoring"].includes(status)) return "success";
  if (["queued", "probing", "flashing", "verifying"].includes(status)) return "info";
  if (["failed", "error"].includes(status)) return "destructive";
  if (status === "disconnected") return "warning";
  return "secondary";
}

function healthVariant(status) {
  if (status === "healthy") return "success";
  if (status === "degraded") return "warning";
  if (status === "error") return "destructive";
  return "secondary";
}

function wsVariant(status) {
  if (status === "live") return "success";
  if (status === "reconnecting" || status === "connecting") return "warning";
  return "destructive";
}

async function fetchJSON(url, options = {}) {
  const response = await fetch(url, {
    headers: { "Content-Type": "application/json" },
    ...options,
  });
  const payload = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(payload.detail || "Request failed");
  }
  return payload;
}

export default function App() {
  const [appState, setAppState] = useState(EMPTY_STATE);
  const [activeTab, setActiveTab] = useState(resolveTabFromHash);
  const [selectedDeviceId, setSelectedDeviceId] = useState(null);
  const [monitorDeviceId, setMonitorDeviceId] = useState(null);
  const [wsStatus, setWsStatus] = useState("connecting");
  const [deletingPackage, setDeletingPackage] = useState(null);
  const [deletedPackage, setDeletedPackage] = useState(null);
  const [chipFilter, setChipFilter] = useState("all");
  const [scanDir, setScanDir] = useState("");
  const [monitorBaud, setMonitorBaud] = useState("115200");
  const [monitorAutoScroll, setMonitorAutoScroll] = useState(true);
  const [createForm, setCreateForm] = useState({
    project_dir: "",
    environment: "",
    name: "",
    version: "",
    output_dir: "",
    chip: "auto",
  });
  const [settingsForm, setSettingsForm] = useState({
    auto_flash: true,
    max_parallel: 4,
    poll_interval: 1,
    baud_override: "",
    default_monitor_baud: 115200,
    logo_path: "",
    favicon_path: "",
    reopen_monitor_after_flash: false,
  });
  const [toast, setToast] = useState({ open: false, level: "info", text: "" });

  const wsRef = useRef(null);
  const reconnectTimerRef = useRef(null);
  const monitorBoxRef = useRef(null);
  const toastTimerRef = useRef(null);

  const devices = useMemo(
    () => [...(appState.devices || [])].sort((a, b) => (b.first_seen || "").localeCompare(a.first_seen || "") || a.id.localeCompare(b.id)),
    [appState.devices]
  );
  const selectedDevice = useMemo(
    () => devices.find(device => device.id === selectedDeviceId) || null,
    [devices, selectedDeviceId]
  );
  const monitorDevice = useMemo(
    () => devices.find(device => device.id === monitorDeviceId) || null,
    [devices, monitorDeviceId]
  );
  const selectedPackage = appState.package;
  const libraryPackages = useMemo(() => appState.package_catalog.filter(item =>
    chipFilter === "all" || (item.chip || "auto").toLowerCase().replace(/[-_ ]/g, "") === chipFilter
  ), [appState.package_catalog, chipFilter]);
  const hasBusyJobs = devices.some(device => device.active || device.queued);
  const monitorLines = monitorDevice ? appState.monitor_logs[monitorDevice.id] || EMPTY_LINES : EMPTY_LINES;
  const deviceLogLines = selectedDevice ? appState.logs[selectedDevice.id] || [] : [];
  const activityEvents = useMemo(() => [...(appState.activity || [])].slice(-240).reverse(), [appState.activity]);

  const counts = useMemo(() => {
    const connected = devices.filter(device => device.connected).length;
    const flashing = devices.filter(device => FLASHING_STATES.has(device.status)).length;
    const completed = devices.filter(device => device.status === "completed").length;
    const monitors = devices.filter(device => device.monitor_open).length;
    return { connected, flashing, completed, monitors };
  }, [devices]);

  const showToast = (text, level = "info") => {
    setToast({ open: true, text, level });
    if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => {
      setToast(current => ({ ...current, open: false }));
    }, 3200);
  };

  const applySnapshot = snapshot => {
    const normalized = {
      devices: snapshot.devices || [],
      logs: snapshot.logs || {},
      monitor_logs: snapshot.monitor_logs || {},
      activity: snapshot.activity || [],
      package: snapshot.package || null,
      package_catalog: snapshot.package_catalog || [],
      settings: snapshot.settings || EMPTY_STATE.settings,
      branding: snapshot.branding || EMPTY_STATE.branding,
      health: snapshot.health || EMPTY_STATE.health,
      watcher_running: Boolean(snapshot.watcher_running),
      generated_at: snapshot.generated_at || null,
    };
    startTransition(() => {
      setAppState(current => preserveEqualFields(current, normalized));
      setSelectedDeviceId(current => {
        if (current && normalized.devices.some(device => device.id === current)) {
          return current;
        }
        return normalized.devices[0]?.id ?? null;
      });
    });
  };

  const withAction = async (requestFn, level = "info") => {
    try {
      const result = await requestFn();
      if (result?.detail) showToast(result.detail, level);
      return result;
    } catch (error) {
      showToast(error.message || "Action failed", "error");
      return null;
    }
  };

  const postAction = (path, level = "info") => withAction(() => fetchJSON(path, { method: "POST" }), level);
  const startWatcher = () => postAction("/api/watcher/start", "success");
  const stopWatcher = () => postAction("/api/watcher/stop", "warning");

  const flashDevice = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/flash`, "success");
  const stopDevice = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/stop`, "warning");
  const clearDeviceLog = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/logs/clear`);
  const closeMonitor = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/monitor/close`);
  const clearMonitor = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/monitor/clear`);

  const openMonitor = deviceId => {
    setMonitorDeviceId(deviceId);
    return withAction(
      () =>
        fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/monitor/open`, {
          method: "POST",
          body: JSON.stringify({ baud_rate: Number(monitorBaud) || 115200 }),
        }),
      "success"
    );
  };

  const selectPackage = path =>
    withAction(
      () => fetchJSON("/api/package/select", { method: "POST", body: JSON.stringify({ path }) }),
      "success"
    );

  const deletePackage = async item => {
    if (deletingPackage) return;
    setDeletingPackage(item.manifest_path);
    try {
      const result = await withAction(() => fetchJSON("/api/packages/delete", {
        method: "POST", body: JSON.stringify({ path: item.manifest_path }),
      }), "success");
      if (result?.ok) setDeletedPackage({ name: item.name, recoveryPath: result.recovery_path });
    } finally {
      setDeletingPackage(null);
    }
  };

  const validatePackage = async path => {
    const result = await withAction(
      () => fetchJSON("/api/packages/validate", { method: "POST", body: JSON.stringify({ path }) }),
      "info"
    );
    if (result?.validation?.ok) {
      showToast(`Package valid: ${shortPath(result.validation.manifest_path)}`, "success");
    }
    return result;
  };

  const scanPackages = async () => {
    await withAction(
      () => fetchJSON("/api/packages/scan", { method: "POST", body: JSON.stringify({ scan_dir: scanDir.trim() }) }),
      "info"
    );
  };

  const createPackageFromPlatformIO = async () => {
    const payload = {
      project_dir: createForm.project_dir.trim(),
      environment: createForm.environment.trim() || null,
      name: createForm.name.trim(),
      version: createForm.version.trim() || null,
      output_dir: createForm.output_dir.trim() || null,
      chip: createForm.chip,
    };
    if (!payload.project_dir || !payload.name) {
      showToast("Project directory and package name are required", "error");
      return;
    }
    const result = await withAction(
      () => fetchJSON("/api/packages/create-platformio", { method: "POST", body: JSON.stringify(payload) }),
      "success"
    );
    if (result?.manifest_path) {
      await selectPackage(result.manifest_path);
    }
  };

  const saveSettings = async () => {
    const payload = {
      auto_flash: settingsForm.auto_flash,
      max_parallel: Number(settingsForm.max_parallel || 4),
      poll_interval: Number(settingsForm.poll_interval || 1),
      baud_override: settingsForm.baud_override ? Number(settingsForm.baud_override) : null,
      default_monitor_baud: Number(settingsForm.default_monitor_baud || 115200),
      logo_path: settingsForm.logo_path.trim() || null,
      favicon_path: settingsForm.favicon_path.trim() || null,
      reopen_monitor_after_flash: settingsForm.reopen_monitor_after_flash,
      package_scan_dir: scanDir.trim() || appState.settings.package_scan_dir || "",
    };
    await withAction(() => fetchJSON("/api/settings", { method: "POST", body: JSON.stringify(payload) }), "success");
  };

  useEffect(() => {
    setSelectedDeviceId(current => {
      if (current && devices.some(device => device.id === current)) return current;
      return devices[0]?.id ?? null;
    });
  }, [devices]);

  useEffect(() => {
    setMonitorDeviceId(current => {
      if (current && devices.some(device => device.id === current)) return current;
      if (selectedDeviceId && devices.some(device => device.id === selectedDeviceId)) return selectedDeviceId;
      return devices[0]?.id ?? null;
    });
  }, [devices, selectedDeviceId]);

  useEffect(() => {
    const settings = appState.settings;
    setScanDir(settings.package_scan_dir || "");
    setMonitorBaud(String(settings.default_monitor_baud || 115200));
    setSettingsForm({
      auto_flash: Boolean(settings.auto_flash),
      max_parallel: settings.max_parallel ?? 4,
      poll_interval: settings.poll_interval ?? 1,
      baud_override: settings.baud_override ?? "",
      default_monitor_baud: settings.default_monitor_baud ?? 115200,
      logo_path: settings.logo_path ?? "",
      favicon_path: settings.favicon_path ?? "",
      reopen_monitor_after_flash: Boolean(settings.reopen_monitor_after_flash),
    });
  }, [appState.settings]);

  useEffect(() => {
    const existing = document.getElementById("app-favicon");
    const faviconLink = existing instanceof HTMLLinkElement ? existing : null;
    if (!faviconLink) return;
    faviconLink.href = appState.branding?.has_favicon ? `/api/branding/favicon?v=${encodeURIComponent(appState.branding.favicon_version || appState.branding.favicon_path || "")}` : "/favicon.ico";
  }, [appState.branding.has_favicon, appState.branding.favicon_version, appState.branding.favicon_path]);

  useEffect(() => {
    if (!monitorAutoScroll || !monitorBoxRef.current) return;
    monitorBoxRef.current.scrollTop = monitorBoxRef.current.scrollHeight;
  }, [monitorLines, monitorAutoScroll, monitorDeviceId]);

  useEffect(() => {
    const onHashChange = () => setActiveTab(resolveTabFromHash());
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  useEffect(() => {
    let disposed = false;
    let receivedSnapshot = false;
    let pendingFlush = null;
    let pendingMessages = [];

    const connect = () => {
      if (disposed) return;
      setWsStatus("connecting");
      const protocol = window.location.protocol === "https:" ? "wss" : "ws";
      const ws = new WebSocket(`${protocol}://${window.location.host}/ws`);
      wsRef.current = ws;

      ws.addEventListener("open", () => !disposed && setWsStatus("live"));
      const applyMessage = payload => {
        switch (payload.type) {
          case "snapshot":
            receivedSnapshot = true;
            applySnapshot(payload.data);
            return;
          case "device":
            startTransition(() =>
              setAppState(current => {
                const next = [...current.devices];
                const idx = next.findIndex(item => item.id === payload.data.id);
                if (idx >= 0) next[idx] = payload.data;
                else next.unshift(payload.data);
                return { ...current, devices: next };
              })
            );
            return;
          case "devices_removed":
            startTransition(() =>
              setAppState(current => {
                const removed = new Set(payload.data?.device_ids || []);
                const nextLogs = { ...current.logs };
                const nextMonitorLogs = { ...current.monitor_logs };
                for (const id of removed) {
                  delete nextLogs[id];
                  delete nextMonitorLogs[id];
                }
                return {
                  ...current,
                  devices: current.devices.filter(device => !removed.has(device.id)),
                  logs: nextLogs,
                  monitor_logs: nextMonitorLogs,
                };
              })
            );
            return;
          case "log":
            startTransition(() =>
              setAppState(current => ({
                ...current,
                logs: { ...current.logs, [payload.data.device_id]: payload.data.lines || [] },
              }))
            );
            return;
          case "monitor":
            startTransition(() =>
              setAppState(current => ({
                ...current,
                monitor_logs: { ...current.monitor_logs, [payload.data.device_id]: payload.data.lines || [] },
              }))
            );
            return;
          case "activity":
            startTransition(() =>
              setAppState(current => ({ ...current, activity: [...current.activity, payload.data].slice(-600) }))
            );
            return;
          case "activity_reset":
            startTransition(() => setAppState(current => ({ ...current, activity: [] })));
            return;
          case "package":
            startTransition(() => setAppState(current => ({ ...current, package: payload.data || null })));
            return;
          case "package_catalog":
            startTransition(() => setAppState(current => ({ ...current, package_catalog: payload.data || [] })));
            return;
          case "settings":
            startTransition(() => setAppState(current => ({ ...current, settings: payload.data || current.settings })));
            return;
          case "watcher":
            startTransition(() =>
              setAppState(current => ({ ...current, watcher_running: Boolean(payload.data?.running) }))
            );
            return;
          case "health":
            startTransition(() => setAppState(current => ({ ...current, health: payload.data || current.health })));
            return;
          case "branding":
            startTransition(() => {
              setAppState(current => ({ ...current, branding: payload.data || current.branding }));
            });
            return;
          default:
            return;
        }
      };
      ws.addEventListener("message", event => {
        if (disposed) return;
        try {
          const payload = JSON.parse(event.data);
          if (!payload?.type || payload.type === "heartbeat") return;
          pendingMessages.push(payload);
          if (pendingFlush === null) {
            pendingFlush = window.setTimeout(() => {
              pendingFlush = null;
              const messages = pendingMessages;
              pendingMessages = [];
              for (const message of messages) applyMessage(message);
            }, 50);
          }
        } catch {
          showToast("Invalid websocket event received", "error");
        }
      });
      ws.addEventListener("close", () => {
        if (disposed) return;
        setWsStatus("reconnecting");
        reconnectTimerRef.current = window.setTimeout(connect, 1500);
      });
      ws.addEventListener("error", () => ws.close());
    };

    fetchJSON("/api/state")
      .then(snapshot => !disposed && !receivedSnapshot && applySnapshot(snapshot))
      .catch(error => !disposed && showToast(error.message || "Failed to load state", "error"));
    connect();

    return () => {
      disposed = true;
      if (pendingFlush !== null) window.clearTimeout(pendingFlush);
      pendingMessages = [];
      if (reconnectTimerRef.current) window.clearTimeout(reconnectTimerRef.current);
      if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current);
      if (wsRef.current) wsRef.current.close();
    };
  }, []);

  const onTabChange = value => {
    setActiveTab(value);
    const next = `#${value}`;
    if (window.location.hash !== next) {
      window.history.replaceState(null, "", next);
    }
  };

  const logoFallback = (appState.branding.company_name || "PT").slice(0, 2).toUpperCase();
  const monitorDisabled = !monitorDevice || !monitorDevice.connected || monitorDevice.active || monitorDevice.queued;

  return (
    <div className="db-shell space-y-4">
      <Card className="db-card border-border/80 bg-card/95">
        <CardContent className="p-4">
          <div className="flex flex-col gap-4 xl:flex-row xl:items-center xl:justify-between">
            <div className="flex items-center gap-3">
              {appState.branding.has_logo ? (
                <div className="h-11 w-11 overflow-hidden rounded-md bg-secondary/40">
                  <img src={`/api/branding/logo?v=${encodeURIComponent(appState.branding.logo_version || appState.branding.logo_path || "")}`} alt="PrimivTech logo" className="h-full w-full object-contain" />
                </div>
              ) : (
                <div className="flex h-11 w-11 items-center justify-center rounded-md bg-secondary text-sm font-semibold text-secondary-foreground">
                  {logoFallback}
                </div>
              )}
              <div>
                <div className="text-[11px] font-semibold uppercase tracking-[0.16em] text-muted-foreground">
                  {appState.branding.company_name || "PrimivTech"}
                </div>
                <div className="text-xl font-semibold leading-tight">{appState.branding.app_name || "DeviceBreeder"}</div>
                <div className="mt-1 text-xs text-muted-foreground">
                  {selectedPackage
                    ? `${selectedPackage.name} ${selectedPackage.version ? `(${selectedPackage.version})` : ""} - ${shortPath(selectedPackage.manifest_path)}`
                    : "No firmware package selected"}
                </div>
              </div>
            </div>
            <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
              <div className="rounded-md border border-border/70 bg-background/70 px-3 py-2 text-xs">Connected: {counts.connected}</div>
              <div className="rounded-md border border-border/70 bg-background/70 px-3 py-2 text-xs">Flashing: {counts.flashing}</div>
              <div className="rounded-md border border-border/70 bg-background/70 px-3 py-2 text-xs">Completed: {counts.completed}</div>
              <div className="rounded-md border border-border/70 bg-background/70 px-3 py-2 text-xs">Monitors: {counts.monitors}</div>
            </div>
          </div>
          <div className="mt-3 flex flex-wrap gap-2 border-t border-border/70 pt-3">
            <Badge variant={healthVariant(appState.health.status)}>Health: {appState.health.status || "starting"}</Badge>
            <Badge variant={appState.watcher_running ? "success" : "warning"}>
              Watcher: {appState.watcher_running ? "running" : "stopped"}
            </Badge>
            <Button
              variant={appState.watcher_running ? "secondary" : "accent"}
              onClick={appState.watcher_running ? stopWatcher : startWatcher}
            >
              {appState.watcher_running ? "Stop Watcher" : "Start Watcher"}
            </Button>
            <Badge variant={wsVariant(wsStatus)}>WebSocket: {wsStatus}</Badge>
            <Badge variant={selectedPackage ? "info" : "secondary"}>
              {selectedPackage ? `Package: ${selectedPackage.name}` : "Package: none"}
            </Badge>
            <span className="ml-auto text-[11px] text-muted-foreground">Updated: {formatTs(appState.generated_at)}</span>
          </div>
        </CardContent>
      </Card>

      <Tabs value={activeTab} onValueChange={onTabChange} className="space-y-4">
        <Card className="db-card border-border/80 bg-card/95">
          <CardContent className="p-3">
            <TabsList className="h-10 w-full justify-start gap-2 bg-background/60">
              <TabsTrigger value="dashboard">Dashboard</TabsTrigger>
              <TabsTrigger value="firmware">Firmware</TabsTrigger>
            </TabsList>
          </CardContent>
        </Card>

        <TabsContent value="dashboard">
          <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_360px]">
            <div className="space-y-4">
              <Card className="db-card border-border/80 bg-card/95">
                <CardHeader>
                  <CardTitle className="text-base">Connected Devices</CardTitle>
                  <CardDescription>Main device list with real-time state, progress, and actions.</CardDescription>
                  <div className="flex flex-wrap gap-2">
                    <Button variant="accent" onClick={() => postAction("/api/devices/flash-all", "success")}>
                      <Play className="mr-1.5 h-3.5 w-3.5" />
                      Flash All Ready
                    </Button>
                    <Button variant="secondary" onClick={() => postAction("/api/devices/retry-failed")}>Retry Failed</Button>
                    <Button variant="secondary" onClick={() => postAction("/api/devices/refresh")}>
                      <RefreshCw className="mr-1.5 h-3.5 w-3.5" />
                      Refresh USB
                    </Button>
                    <Button variant="secondary" onClick={() => postAction("/api/devices/clear-completed")}>Clear Completed</Button>
                    <Button variant="secondary" onClick={() => postAction("/api/devices/remove-disconnected")}>Remove Disconnected</Button>
                    <Button variant="destructive" onClick={() => postAction("/api/devices/clear-all", "warning")}>
                      <Trash2 className="mr-1.5 h-3.5 w-3.5" />
                      Clear All Devices
                    </Button>
                  </div>
                </CardHeader>
                <CardContent className="space-y-3">
                  <div className="max-h-[360px] overflow-auto rounded-md border border-border/70">
                    <Table>
                      <TableHeader>
                        <TableRow>
                          <TableHead>Port</TableHead>
                          <TableHead>Chip / MAC</TableHead>
                          <TableHead>Package</TableHead>
                          <TableHead>State</TableHead>
                          <TableHead>Progress</TableHead>
                          <TableHead>Message</TableHead>
                          <TableHead>Actions</TableHead>
                        </TableRow>
                      </TableHeader>
                      <TableBody>
                        {devices.length === 0 ? (
                          <TableRow>
                            <TableCell colSpan={7} className="py-8 text-center text-xs text-muted-foreground">
                              No devices detected yet.
                            </TableCell>
                          </TableRow>
                        ) : (
                          devices.map(device => {
                            const progress = Math.max(0, Math.min(100, Number(device.progress || 0)));
                            const busy = Boolean(device.active || device.queued);
                            const canFlash = Boolean(selectedPackage && device.connected && !busy);
                            return (
                              <TableRow
                                key={device.id}
                                className={cn("cursor-pointer", selectedDeviceId === device.id && "bg-muted/30")}
                                onClick={() => setSelectedDeviceId(device.id)}
                              >
                                <TableCell>
                                  <div className="font-semibold">{device.port}</div>
                                  <div className="db-muted">{device.description || "-"}</div>
                                </TableCell>
                                <TableCell>
                                  <div>{device.chip || "Unknown chip"}</div>
                                  <div className="db-muted">{device.mac || "MAC unavailable"}</div>
                                </TableCell>
                                <TableCell>
                                  <div>{device.selected_package || selectedPackage?.name || "No package"}</div>
                                  <div className="db-muted">{shortPath(device.selected_package_path || selectedPackage?.manifest_path || "")}</div>
                                </TableCell>
                                <TableCell>
                                  <Badge variant={statusVariant(device.status)}>{device.status || "detected"}</Badge>
                                </TableCell>
                                <TableCell className="min-w-[140px]">
                                  <div className="mb-1 text-[11px]">{progress}%</div>
                                  <div className="h-1.5 w-full rounded-full bg-muted">
                                    <div className="h-full rounded-full bg-accent transition-[width] duration-300 ease-out motion-reduce:transition-none" style={{ width: `${progress}%` }} />
                                  </div>
                                </TableCell>
                                <TableCell>
                                  <div>{device.message || "-"}</div>
                                  <div className="db-muted">{formatTs(device.updated_at)}</div>
                                </TableCell>
                                <TableCell className="min-w-[220px]">
                                  <div className="flex flex-wrap gap-1">
                                    <Button
                                      variant="secondary"
                                      disabled={!canFlash}
                                      onClick={event => {
                                        event.stopPropagation();
                                        flashDevice(device.id);
                                      }}
                                    >
                                      Flash
                                    </Button>
                                    <Button
                                      variant="secondary"
                                      disabled={!device.connected || busy}
                                      onClick={event => {
                                        event.stopPropagation();
                                        if (device.monitor_open) closeMonitor(device.id);
                                        else openMonitor(device.id);
                                      }}
                                    >
                                      {device.monitor_open ? "Close Monitor" : "Open Monitor"}
                                    </Button>
                                    <Button
                                      variant="destructive"
                                      disabled={!busy}
                                      onClick={event => {
                                        event.stopPropagation();
                                        stopDevice(device.id);
                                      }}
                                    >
                                      Stop
                                    </Button>
                                  </div>
                                </TableCell>
                              </TableRow>
                            );
                          })
                        )}
                      </TableBody>
                    </Table>
                  </div>

                  <div className="rounded-md border border-border/70 bg-background/60 p-3">
                    <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                      <div className="text-xs font-semibold">
                        {selectedDevice ? `${selectedDevice.port} Details` : "Device Details"}
                      </div>
                      {selectedDevice ? (
                        <div className="flex flex-wrap gap-2">
                          <Button
                            variant="accent"
                            disabled={!selectedPackage || !selectedDevice.connected || selectedDevice.active || selectedDevice.queued}
                            onClick={() => flashDevice(selectedDevice.id)}
                          >
                            Flash Selected
                          </Button>
                          <Button
                            variant="secondary"
                            disabled={!selectedDevice.connected || selectedDevice.active || selectedDevice.queued}
                            onClick={() => (selectedDevice.monitor_open ? closeMonitor(selectedDevice.id) : openMonitor(selectedDevice.id))}
                          >
                            {selectedDevice.monitor_open ? "Close Monitor" : "Open Monitor"}
                          </Button>
                          <Button variant="secondary" onClick={() => clearDeviceLog(selectedDevice.id)}>Clear Log</Button>
                        </div>
                      ) : null}
                    </div>
                    <pre className="h-32 overflow-auto rounded-md border border-border/70 bg-background p-2 text-[11px] leading-5">
                      {deviceLogLines.length ? deviceLogLines.join("\n") : "No device log lines yet."}
                    </pre>
                  </div>
                </CardContent>
              </Card>

              <Card className="db-card border-border/80 bg-card/95">
                <CardHeader>
                  <CardTitle className="text-base">Serial Monitor</CardTitle>
                  <CardDescription>Flashing closes the monitor first to avoid COM-port collisions.</CardDescription>
                </CardHeader>
                <CardContent className="space-y-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <label className="flex items-center gap-2 text-xs">
                      Port
                      <select
                        className="h-9 min-w-[220px] rounded-md border border-input bg-background px-2 text-xs"
                        value={monitorDeviceId || ""}
                        onChange={event => {
                          const nextDeviceId = event.target.value || null;
                          setMonitorDeviceId(nextDeviceId);
                          if (nextDeviceId) {
                            setSelectedDeviceId(nextDeviceId);
                          }
                        }}
                      >
                        {devices.length === 0 ? <option value="">No serial devices</option> : null}
                        {devices.map(device => (
                          <option key={device.id} value={device.id}>
                            {device.port} - {device.description || "USB serial device"}
                          </option>
                        ))}
                      </select>
                    </label>
                    <Button variant="accent" disabled={monitorDisabled} onClick={() => monitorDevice && openMonitor(monitorDevice.id)}>
                      <TerminalSquare className="mr-1.5 h-3.5 w-3.5" />
                      Open Monitor
                    </Button>
                    <Button variant="secondary" disabled={!monitorDevice?.monitor_open} onClick={() => monitorDevice && closeMonitor(monitorDevice.id)}>
                      Close Monitor
                    </Button>
                    <Button variant="secondary" disabled={!monitorDevice} onClick={() => monitorDevice && clearMonitor(monitorDevice.id)}>
                      Clear
                    </Button>
                    <label className="flex items-center gap-2 text-xs">
                      Baud
                      <select
                        className="h-9 rounded-md border border-input bg-background px-2 text-xs"
                        value={monitorBaud}
                        onChange={event => setMonitorBaud(event.target.value)}
                      >
                        {["9600", "57600", "115200", "230400", "460800", "921600"].map(rate => (
                          <option key={rate} value={rate}>
                            {rate}
                          </option>
                        ))}
                      </select>
                    </label>
                    <label className="flex items-center gap-2 text-xs">
                      <Checkbox checked={monitorAutoScroll} onChange={event => setMonitorAutoScroll(event.target.checked)} />
                      Auto-scroll
                    </label>
                  </div>
                  <div className="db-muted">
                    {monitorDevice ? `${monitorDevice.port} | ${monitorDevice.description || "USB serial device"}` : "Select a serial device for monitoring."}
                  </div>
                  <div
                    ref={monitorBoxRef}
                    className="h-64 overflow-auto rounded-md border border-border/70 bg-background p-2 font-mono text-[11px] leading-5"
                  >
                    <pre>{monitorLines.length ? monitorLines.join("\n") : "No monitor output yet."}</pre>
                  </div>
                </CardContent>
              </Card>
            </div>

            <Card className="db-card border-border/80 bg-card/95">
              <CardHeader>
                <CardTitle className="text-base">Activity Log</CardTitle>
                <CardDescription>Live package/device/flash/monitor events from backend.</CardDescription>
              </CardHeader>
              <CardContent>
                <ScrollArea className="h-[760px] rounded-md border border-border/70 bg-background/70 p-2">
                  <div className="space-y-2">
                    {activityEvents.length === 0 ? (
                      <div className="p-3 text-xs text-muted-foreground">No activity events yet.</div>
                    ) : (
                      activityEvents.map(event => (
                        <div key={`${event.timestamp}-${event.category}-${event.device_id || ""}`} className="rounded-md border border-border/70 bg-card/80 p-2">
                          <div className="mb-1 flex items-center justify-between gap-2">
                            <Badge variant={event.level === "error" ? "destructive" : event.level === "warning" ? "warning" : "info"}>
                              {event.level || "info"}
                            </Badge>
                            <div className="text-[10px] text-muted-foreground">{formatTs(event.timestamp)}</div>
                          </div>
                          <div className="text-xs font-medium">{event.message || "-"}</div>
                          <div className="mt-1 text-[11px] text-muted-foreground">
                            {event.category || "event"}
                            {event.port ? ` | ${event.port}` : ""}
                            {event.device_id ? ` | ${event.device_id}` : ""}
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                </ScrollArea>
              </CardContent>
            </Card>
          </div>
        </TabsContent>

        <TabsContent value="firmware">
          <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_390px]">
            <Card className="db-card border-border/80 bg-card/95">
              <CardHeader>
                <CardTitle className="text-base">Firmware Library</CardTitle>
                <CardDescription>ESP32 and ESP32-S3 firmware packages. Deleted files are kept in a recovery folder.</CardDescription>
                <div className="flex flex-col gap-2 sm:flex-row">
                  <Input value={scanDir} onChange={event => setScanDir(event.target.value)} placeholder="C:\\firmware\\packages or /opt/firmware/packages" />
                  <Button variant="accent" onClick={scanPackages}>
                    <Search className="mr-1.5 h-3.5 w-3.5" />
                    Scan Packages
                  </Button>
                </div>
                <label className="db-muted" htmlFor="firmware-chip-filter">Chip family</label>
                <select id="firmware-chip-filter" className="h-9 rounded-md border border-input bg-background px-3 text-xs" value={chipFilter} onChange={event => setChipFilter(event.target.value)}>
                  <option value="all">All chips</option>
                  <option value="esp32">ESP32</option>
                  <option value="esp32s3">ESP32-S3</option>
                  <option value="auto">Auto / unspecified</option>
                </select>
              </CardHeader>
              <CardContent>
                {deletedPackage && (
                  <div role="status" className="mb-3 rounded-md border border-border bg-background/70 p-3 text-xs">
                    <div>Deleted {deletedPackage.name}. Recovery files:</div>
                    <div className="mt-1 break-all text-muted-foreground">{deletedPackage.recoveryPath}</div>
                  </div>
                )}
                <ScrollArea className="h-[670px] rounded-md border border-border/70 bg-background/70 p-2">
                  <div className="space-y-2">
                    {libraryPackages.length === 0 ? (
                      <div className="p-3 text-xs text-muted-foreground">No firmware packages match the current directory and chip filter.</div>
                    ) : (
                      libraryPackages.map(item => {
                        const isSelected = selectedPackage?.manifest_path === item.manifest_path;
                        return (
                          <div key={item.manifest_path} className={cn("rounded-md border p-3", isSelected ? "border-accent/70 bg-accent/10" : "border-border/70 bg-card/80")}>
                            <div className="mb-2 flex items-start justify-between gap-2">
                              <div>
                                <div className="text-sm font-semibold">{item.name || "Unnamed package"}</div>
                                <div className="text-[11px] text-muted-foreground">
                                  {item.version || "no version"} | {item.chip || "auto"} | {item.parts?.length || 0} part(s)
                                </div>
                                <div className="mt-1 text-[11px] text-muted-foreground">{item.manifest_path}</div>
                              </div>
                              <Badge variant={packageHealthVariant(item.ok)}>{item.ok ? "Valid" : "Invalid"}</Badge>
                            </div>
                            <div className="flex flex-wrap gap-2">
                              <Button variant="accent" disabled={!item.ok} onClick={() => selectPackage(item.manifest_path)}>
                                {isSelected ? "Selected" : "Select Package"}
                              </Button>
                              <Button variant="secondary" onClick={() => validatePackage(item.manifest_path)}>Validate</Button>
                              <Button variant="destructive" disabled={Boolean(deletingPackage) || hasBusyJobs} onClick={() => deletePackage(item)}>
                                <Trash2 className="h-3.5 w-3.5" />
                                {deletingPackage === item.manifest_path ? "Deleting…" : "Delete Firmware"}
                              </Button>
                            </div>
                          </div>
                        );
                      })
                    )}
                  </div>
                </ScrollArea>
              </CardContent>
            </Card>

            <div className="space-y-4">
              <Card className="db-card border-border/80 bg-card/95">
                <CardHeader>
                  <CardTitle className="text-base">Selected Firmware</CardTitle>
                  <CardDescription>Manifest details and flash address/file pairs.</CardDescription>
                </CardHeader>
                <CardContent className="space-y-2">
                  {!selectedPackage ? (
                    <div className="rounded-md border border-border/70 bg-background/70 p-3 text-xs text-muted-foreground">No package selected.</div>
                  ) : (
                    <>
                      <div className="rounded-md border border-border/70 bg-background/70 p-2">
                        <div className="text-xs font-semibold">
                          {selectedPackage.name}
                          {selectedPackage.version ? ` (${selectedPackage.version})` : ""}
                        </div>
                        <div className="db-muted">{selectedPackage.manifest_path}</div>
                        <Badge variant="info">Target: {selectedPackage.chip || "auto"}</Badge>
                      </div>
                      <div className="space-y-1 rounded-md border border-border/70 bg-background/70 p-2 text-[11px]">
                        {(selectedPackage.parts || []).map((part, index) => (
                          <div key={`${part.address}-${part.file}-${index}`} className="flex justify-between gap-3">
                            <span className="font-medium">{part.address}</span>
                            <span className="truncate text-muted-foreground">{part.file}</span>
                          </div>
                        ))}
                      </div>
                    </>
                  )}
                </CardContent>
              </Card>

              <Card className="db-card border-border/80 bg-card/95">
                <CardHeader>
                  <CardTitle className="text-base">Create From PlatformIO</CardTitle>
                  <CardDescription>Environment and output folder are optional. Defaults use auto-environment and DeviceBreeder root.</CardDescription>
                </CardHeader>
                <CardContent className="space-y-2">
                  <Input placeholder="Project directory" value={createForm.project_dir} onChange={event => setCreateForm(current => ({ ...current, project_dir: event.target.value }))} />
                  <label className="db-muted" htmlFor="create-chip">Target chip</label>
                  <select id="create-chip" className="h-9 w-full rounded-md border border-input bg-background px-3 text-xs" value={createForm.chip} onChange={event => setCreateForm(current => ({ ...current, chip: event.target.value }))}>
                    <option value="auto">Auto-detect from build</option>
                    <option value="esp32">ESP32</option>
                    <option value="esp32s3">ESP32-S3</option>
                  </select>
                  <div className="grid grid-cols-2 gap-2">
                    <Input placeholder="Environment (optional, auto-detect)" value={createForm.environment} onChange={event => setCreateForm(current => ({ ...current, environment: event.target.value }))} />
                    <Input placeholder="Version" value={createForm.version} onChange={event => setCreateForm(current => ({ ...current, version: event.target.value }))} />
                  </div>
                  <Input placeholder="Package name" value={createForm.name} onChange={event => setCreateForm(current => ({ ...current, name: event.target.value }))} />
                  <Input placeholder="Output folder (optional, default: DeviceBreeder root/<name>)" value={createForm.output_dir} onChange={event => setCreateForm(current => ({ ...current, output_dir: event.target.value }))} />
                  <Button fullWidth variant="accent" onClick={createPackageFromPlatformIO}>Create PlatformIO Package</Button>
                </CardContent>
              </Card>

              <Card className="db-card border-border/80 bg-card/95">
                <CardHeader>
                  <CardTitle className="text-base">Runtime Settings</CardTitle>
                </CardHeader>
                <CardContent className="space-y-2">
                  <div className="grid grid-cols-2 gap-2">
                    <Input type="number" min="1" max="64" value={settingsForm.max_parallel} onChange={event => setSettingsForm(current => ({ ...current, max_parallel: Number(event.target.value || 4) }))} />
                    <Input type="number" min="0.25" max="10" step="0.25" value={settingsForm.poll_interval} onChange={event => setSettingsForm(current => ({ ...current, poll_interval: Number(event.target.value || 1) }))} />
                  </div>
                  <div className="grid grid-cols-2 gap-2">
                    <Input type="number" min="1200" max="4000000" value={settingsForm.baud_override} placeholder="Flash baud override" onChange={event => setSettingsForm(current => ({ ...current, baud_override: event.target.value }))} />
                    <Input type="number" min="1200" max="4000000" value={settingsForm.default_monitor_baud} placeholder="Default monitor baud" onChange={event => setSettingsForm(current => ({ ...current, default_monitor_baud: Number(event.target.value || 115200) }))} />
                  </div>
                  <Input value={settingsForm.logo_path} placeholder="Custom logo path (assets/logo.png)" onChange={event => setSettingsForm(current => ({ ...current, logo_path: event.target.value }))} />
                  <Input value={settingsForm.favicon_path} placeholder="Custom favicon path (assets/favicon.ico)" onChange={event => setSettingsForm(current => ({ ...current, favicon_path: event.target.value }))} />
                  <label className="flex items-center gap-2 text-xs">
                    <Checkbox checked={settingsForm.auto_flash} onChange={event => setSettingsForm(current => ({ ...current, auto_flash: event.target.checked }))} />
                    Auto flash on detect
                  </label>
                  <label className="flex items-center gap-2 text-xs">
                    <Checkbox checked={settingsForm.reopen_monitor_after_flash} onChange={event => setSettingsForm(current => ({ ...current, reopen_monitor_after_flash: event.target.checked }))} />
                    Reopen monitor after flash
                  </label>
                  <Button fullWidth variant="secondary" onClick={saveSettings}>Save Settings</Button>
                </CardContent>
              </Card>
            </div>
          </div>
        </TabsContent>
      </Tabs>

      <div
        className={cn(
          "pointer-events-none fixed bottom-4 left-1/2 z-50 w-[min(94vw,520px)] -translate-x-1/2 rounded-md border px-3 py-2 text-xs shadow-2xl transition-all",
          toast.open ? "translate-y-0 opacity-100" : "translate-y-3 opacity-0",
          toast.level === "error"
            ? "border-destructive/60 bg-destructive/90 text-destructive-foreground"
            : toast.level === "success"
              ? "border-emerald-500/60 bg-emerald-700/90 text-emerald-100"
              : toast.level === "warning"
                ? "border-amber-500/60 bg-amber-700/90 text-amber-100"
                : "border-border bg-card/95 text-foreground"
        )}
        role="status"
        aria-live="polite"
      >
        {toast.text}
      </div>
    </div>
  );
}
