import React, { startTransition, useEffect, useMemo, useRef, useState } from "react";
import { Activity, Check, Cpu, FileUp, FolderOpen, History, LayoutGrid, Play, Radio, RefreshCw, Search, Settings2, TerminalSquare, Trash2, Zap } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { GlassTabs } from "@/components/liquid-glass/glass-tabs";
import { Switch } from "@/components/liquid-glass/controls/Switch";
import { FlashHistory } from "@/History";
import { WaitingBoard } from "@/Board";
import { cn, formatTs, shortPath } from "@/lib/utils";

const EMPTY_STATE = {
  devices: [],
  logs: {},
  monitor_logs: {},
  activity: [],
  history: [],
  package: null,
  package_catalog: [],
  settings: {
    auto_flash: false,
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
    company_name: "DeviceBreeder",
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

const sections = [
  { value: "dashboard", label: "Devices", icon: <LayoutGrid /> },
  { value: "firmware", label: "Firmware", icon: <FolderOpen /> },
  { value: "serial", label: "Serial", icon: <TerminalSquare /> },
  { value: "history", label: "History", icon: <History /> },
  { value: "settings", label: "Settings", icon: <Settings2 /> },
];

function resolveTabFromHash() {
  const value = window.location.hash.slice(1).toLowerCase();
  return sections.some(item => item.value === value) ? value : "dashboard";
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

async function fetchJSON(url, options = {}) {
  const response = await fetch(url, {
    headers: options.body instanceof FormData ? {} : { "Content-Type": "application/json" },
    ...options,
  });
  const payload = await response.json().catch(() => ({}));
  if (!response.ok) {
    const detail = Array.isArray(payload.detail) ? payload.detail.map(item => item.msg).join(" · ") : payload.detail;
    throw new Error(detail || "Request failed");
  }
  return payload;
}

export default function App() {
  const [appState, setAppState] = useState(EMPTY_STATE);
  const [activeTab, setActiveTab] = useState(resolveTabFromHash);
  const [selectedDeviceId, setSelectedDeviceId] = useState(null);
  const [monitorDeviceId, setMonitorDeviceId] = useState(null);
  const [line, setLine] = useState("");
  const [manualBoot, setManualBoot] = useState(false);
  const [wsStatus, setWsStatus] = useState("connecting");
  const [deletingPackage, setDeletingPackage] = useState(null);
  const [importing, setImporting] = useState(false);
  const [importResult, setImportResult] = useState(null);
  const firmwareInput = useRef(null);
  const folderInput = useRef(null);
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
    auto_flash: false,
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
      history: snapshot.history || [],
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
      if (result?.detail) showToast(result.detail, result.ok === false ? "error" : level);
      return result;
    } catch (error) {
      showToast(error.message || "Action failed", "error");
      return null;
    }
  };

  const postAction = (path, level = "info") => withAction(() => fetchJSON(path, { method: "POST" }), level);
  const startWatcher = () => postAction("/api/watcher/start", "success");
  const stopWatcher = () => postAction("/api/watcher/stop", "warning");

  const flashDevice = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/flash${manualBoot ? "?manual_boot=true" : ""}`, "success");
  const stopDevice = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/stop`, "warning");
  const clearDeviceLog = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/logs/clear`);
  const closeMonitor = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/monitor/close`);
  const clearMonitor = deviceId => postAction(`/api/devices/${encodeURIComponent(deviceId)}/monitor/clear`);

  const openMonitor = deviceId => {
    setMonitorDeviceId(deviceId);
    onTabChange("serial");
    return withAction(
      () =>
        fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/monitor/open`, {
          method: "POST",
          body: JSON.stringify({ baud_rate: Number(monitorBaud) || 115200 }),
        }),
      "success"
    );
  };

  const selectPackage = path => {
    setImportResult(null);
    return withAction(
      () => fetchJSON("/api/package/select", { method: "POST", body: JSON.stringify({ path }) }),
      "success"
    );
  };

  const deletePackage = async item => {
    setImportResult(null);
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

  const importFiles = async event => {
    const files = Array.from(event.target.files);
    event.target.value = "";
    if (importing || hasBusyJobs || !files.length) return;
    const data = new FormData();
    for (const file of files) data.append("files", file, file.webkitRelativePath || file.name);
    setImportResult(null);
    setImporting(true);
    try {
      const result = await fetchJSON("/api/packages/import", { method: "POST", body: data });
      setChipFilter("all");
      setImportResult({ message: result.detail });
    } catch (error) {
      setImportResult({ error: true, message: error.message });
    } finally {
      setImporting(false);
    }
  };

  const scanPackages = async () => {
    setImportResult(null);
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
      setChipFilter("all");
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
      package_scan_dir: appState.settings.package_scan_dir,
    };
    const saved = await withAction(() => fetchJSON("/api/settings", { method: "POST", body: JSON.stringify(payload) }), "success");
    if (saved?.ok) showToast("Settings saved", "success");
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
    if (settings.auto_flash) setManualBoot(false);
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
  }, [monitorLines, monitorAutoScroll, monitorDeviceId, activeTab]);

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


  const monitorDisabled = monitorDevice?.monitor_open || !monitorDevice || !monitorDevice.connected || monitorDevice.active || monitorDevice.queued;
  const online = wsStatus === "live";
  const canQueue = online && appState.watcher_running && !!selectedPackage && !importing;
  const explicitChip = selectedPackage?.chip && selectedPackage.chip !== "auto";
  const batchReady = canQueue && !manualBoot && explicitChip && devices.some(device =>
    device.auto_supported && device.connected && device.status === "ready" && !device.monitor_open
  );
  const sendLine = async event => {
    event.preventDefault();
    if (!monitorDevice?.monitor_open || !line) return;
    const result = await withAction(() => fetchJSON(`/api/devices/${encodeURIComponent(monitorDevice.id)}/monitor/send`, {
      method: "POST", body: JSON.stringify({ text: line }),
    }));
    if (result?.ok) setLine("");
  };

  const [fullHistory, setFullHistory] = useState(null);
  useEffect(() => {
    if (activeTab !== "history" || appState.history.length < 100) {
      setFullHistory(null);
      return;
    }
    let stopped = false;
    const load = async () => {
      try {
        const data = await fetchJSON("/api/history");
        if (!stopped) setFullHistory(data.history);
      } catch (error) {
        if (!stopped) showToast("Unable to load older attempts. " + error.message, "error");
      }
    };
    load();
    const timer = setInterval(load, 30000);
    return () => { stopped = true; clearInterval(timer); };
  }, [appState.history, activeTab]);

  useEffect(() => {
    const onBusyClose = () => showToast("Wait for firmware operations to finish before closing DeviceBreeder.", "warning");
    window.addEventListener("devicebreeder-busy", onBusyClose);
    return () => window.removeEventListener("devicebreeder-busy", onBusyClose);
  }, []);

  const clearHistory = () => withAction(async () => {
    const result = await fetchJSON("/api/history", { method: "DELETE" });
    if (result.ok) setAppState(current => ({ ...current, history: [] }));
    return result;
  });

  return (
    <div className="db-shell">
      <header className="db-header">
        <div className="db-brand">
          {appState.branding.has_logo ? (
            <img src={`/api/branding/logo?v=${encodeURIComponent(appState.branding.logo_version || "")}`}
              alt={appState.branding.company_name} />
          ) : <div className="db-mark"><Cpu /></div>}
          <h1>{appState.branding.app_name || "DeviceBreeder"}</h1>
        </div>
        <GlassTabs slide aria-label="Workspace" options={sections} value={activeTab} onValueChange={onTabChange}
          size="lg" className="db-nav" highlightClassName="db-indicator" />
        <div className="db-live" data-online={online && appState.health.status === "healthy"}
          title={`Backend ${appState.health.status} · Updated ${formatTs(appState.generated_at)}`}>
          <span />{!online ? wsStatus : appState.health.status === "healthy" ? "Connected" : appState.health.status}
        </div>
      </header>
      <main data-glass-static="" className="space-y-5">
        {["dashboard","firmware"].includes(activeTab) && (
          <div className="db-firmware">
            <div className="db-package">
              <div className="db-cpu"><Cpu /></div>
              <div className="min-w-0">
                <p>Active firmware</p>
                <h2 title={selectedPackage?.manifest_path}>
                  {selectedPackage ? [selectedPackage.name, selectedPackage.version].filter(Boolean).join(" · ") : "No firmware selected"}
                </h2>
                {selectedPackage && <div className="db-muted">{selectedPackage.chip || "Auto-detect"} · {selectedPackage.application_only ? "Application only" : selectedPackage.merged_file ? "Merged image" : (selectedPackage.parts?.length || 0) + " images"}</div>}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-3">
              <input type="file" hidden ref={firmwareInput} accept=".zip,.bin" aria-label="Firmware ZIP or BIN" onChange={importFiles} />
              <Button variant="accent" className="db-primary" disabled={importing || hasBusyJobs} onClick={() => firmwareInput.current.click()}>
                <FileUp />{importing ? "Checking firmware…" : "Choose firmware file"}
              </Button>
            </div>
            {importResult && (
              <p role={importResult.error ? "alert" : "status"} className={cn("w-full wrap-anywhere text-sm", importResult.error ? "text-rose-300" : "text-teal-200")}>
                {importResult.message}
              </p>
            )}
            {selectedPackage?.application_only && (
              <p className="w-full text-sm text-amber-200">Application only at 0x10000. Check the installed partition layout before flashing. Use a full ZIP for blank boards or custom offsets.</p>
            )}
            {selectedPackage?.erase_all && <p className="w-full text-sm text-rose-200">This package requests a full chip erase.</p>}
          </div>
        )}
        {activeTab === "dashboard" && (
          <div className="db-columns">
            <Card>
              <CardHeader className="space-y-4">
                <div className="db-row">
                  <CardTitle>Connected devices <span className="db-count">{counts.connected}</span></CardTitle>
                  <div className="flex flex-wrap gap-2">
                    <Button variant="secondary" onClick={() => postAction("/api/devices/refresh")}><RefreshCw />Refresh USB</Button>
                    <Button variant="accent" disabled={!batchReady}
                      onClick={() => postAction("/api/devices/flash-all", "success")}><Play />Flash all ready</Button>
                  </div>
                </div>
                {devices.length > 0 && (
                  <div className="flex flex-wrap gap-2">
                    <Button variant="secondary" disabled={!canQueue || manualBoot || !devices.some(d => d.status === "failed")} onClick={() => postAction("/api/devices/retry-failed")}>Retry failed</Button>
                    <Button variant="secondary" disabled={!counts.completed} onClick={() => postAction("/api/devices/clear-completed")}>Clear completed</Button>
                    <Button variant="secondary" disabled={!devices.some(d => !d.connected)} onClick={() => postAction("/api/devices/remove-disconnected")}>Remove disconnected</Button>
                    <Button variant="destructive" disabled={hasBusyJobs} onClick={() => postAction("/api/devices/clear-all", "warning")}><Trash2 />Clear devices</Button>
                  </div>
                )}
              </CardHeader>
              <CardContent>
                {!devices.length ? (
                  <div className="db-empty db-wait">
                    <WaitingBoard />
                    <h3>{appState.watcher_running ? "Waiting for a device" : "USB scanning is paused"}</h3>
                    <p>{appState.watcher_running ? "Connect an ESP32 or ESP32-S3 with a USB data cable." : "Resume scanning to detect boards automatically."}</p>
                  </div>
                ) : (
                  <div className="space-y-3">
                  <div className="db-ports rounded-md border border-border/70">
                    <Table>
                      <TableHeader>
                        <TableRow>
                          <TableHead>Port</TableHead>
                          <TableHead>Chip / MAC</TableHead>
                          <TableHead>Progress</TableHead>
                          <TableHead>Message</TableHead>
                          <TableHead>Actions</TableHead>
                        </TableRow>
                      </TableHeader>
                      <TableBody>
                        {devices.map(device => {
                            const progress = Math.max(0, Math.min(100, Number(device.progress || 0)));
                            const busy = Boolean(device.active || device.queued);
                            const canFlash = Boolean(canQueue && device.connected && !busy);
                            return (
                              <TableRow
                                key={device.id}
                                className={cn("cursor-pointer", selectedDeviceId === device.id && "bg-muted/30")}
                                onClick={() => setSelectedDeviceId(device.id)}
                              >
                                <TableCell>
                                  <button type="button" className="db-port">
                                    {device.port}
                                  </button>
                                  <div className="db-muted truncate" title={device.description}>{device.description || "-"}</div>
                                </TableCell>
                                <TableCell>
                                  <div>{device.chip || "Unknown chip"}</div>
                                  <div className="db-muted font-mono">{device.mac || "MAC unavailable"}</div>
                                </TableCell>
                                <TableCell>
                                  <div className="mb-1.5 flex items-center justify-between gap-1 tabular-nums">
                                    <Badge variant={statusVariant(device.status)}>{device.status || "detected"}</Badge>
                                    <span>{progress}%</span>
                                  </div>
                                  <div role="progressbar" aria-label={device.port} aria-valuenow={progress}
                                    className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                                    <div className={cn("h-full transition-[width] duration-300 motion-reduce:transition-none",
                                      device.status === "failed" ? "bg-rose-400" : "bg-accent")} style={{ width: `${progress}%` }} />
                                  </div>
                                </TableCell>
                                <TableCell>
                                  <div>{device.message || "-"}</div>
                                  <time className="db-muted" title={formatTs(device.updated_at)}>
                                    {device.updated_at && new Date(device.updated_at).toLocaleTimeString()}
                                  </time>
                                </TableCell>
                                <TableCell>
                                  <div className="flex flex-wrap items-center gap-1">
                                    {busy ? (
                                      <Button
                                        variant="destructive"
                                        onClick={event => {
                                          event.stopPropagation();
                                          stopDevice(device.id);
                                        }}
                                      >
                                        Stop
                                      </Button>
                                    ) : (
                                      <>
                                        <Button
                                          variant="secondary"
                                          disabled={!canFlash}
                                          onClick={event => {
                                            event.stopPropagation();
                                            flashDevice(device.id);
                                          }}
                                        >
                                          {device.status === "completed" ? "Flash again" : "Flash"}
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
                                      </>
                                    )}
                                  </div>
                                </TableCell>
                              </TableRow>
                            );
                          })}
                      </TableBody>
                    </Table>
                  </div>

                  <div className="rounded-md border border-border/70 bg-background/60 p-3">
                    <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                      <div className="text-xs font-semibold">
                        <div>{selectedDevice ? `${selectedDevice.port} Details` : "Device Details"}</div>
                        {selectedDevice && <div className="db-muted font-normal">
                          {selectedDevice.selected_package || selectedPackage?.name || "No package"}
                          {(selectedDevice.selected_package_path || selectedPackage?.manifest_path) &&
                            " · " + shortPath(selectedDevice.selected_package_path || selectedPackage.manifest_path)}
                        </div>}
                      </div>
                      {selectedDevice ? (
                        <div className="flex flex-wrap gap-2">
                          <Button
                            variant="accent"
                            disabled={!canQueue || !selectedDevice.connected || selectedDevice.active || selectedDevice.queued}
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

                  </div>
                )}
                <div className="db-foot">
                  <span><Zap />{counts.flashing} flashing</span>
                  <span><Check />{counts.completed} completed</span>
                  <span><TerminalSquare />{counts.monitors} monitoring</span>
                </div>
              </CardContent>
            </Card>
            <aside className="space-y-5 min-w-0">
              <Card>
                <CardHeader><CardTitle><Radio />USB watcher</CardTitle></CardHeader>
                <CardContent className="space-y-3">
                  <Switch checked={appState.watcher_running} disabled={!online || hasBusyJobs} label="Scan for devices" theme="dark" color="#32c6b0"
                    onChange={enabled => enabled ? startWatcher() : stopWatcher()} />
                  <div className="db-row text-sm">Auto-flash
                    <button type="button" className="db-link" onClick={() => onTabChange("settings")}>
                      {appState.settings.auto_flash ? "On" : "Off"} <Settings2 size={15} />
                    </button>
                  </div>
                  <Switch checked={manualBoot} disabled={hasBusyJobs || appState.settings.auto_flash} label="Manual bootloader" theme="dark" color="#32c6b0" onChange={setManualBoot} />
                  {manualBoot && <p className="db-muted">Hold BOOT, tap RESET, release BOOT, then flash one device.</p>}
                </CardContent>
              </Card>
              <Card>
                <CardHeader><CardTitle><Activity />Activity</CardTitle></CardHeader>
                <CardContent>
                  <div className="db-activity">
                    {!activityEvents.length && <p className="db-muted">Waiting for USB or firmware activity.</p>}
                    {activityEvents.map((event, index) => (
                      <div key={event.timestamp + "-" + index} data-level={event.level}>
                        <div>{event.message}</div>
                        <time dateTime={event.timestamp}>{new Date(event.timestamp).toLocaleTimeString()} {event.port}</time>
                      </div>
                    ))}
                  </div>
                </CardContent>
              </Card>
            </aside>
          </div>
        )}
        {activeTab === "serial" && (
              <Card>
                <CardHeader>
                  <CardTitle className="text-base">Serial Monitor</CardTitle>
                  <CardDescription>Flashing closes the monitor first to avoid COM-port collisions.</CardDescription>
                </CardHeader>
                <CardContent className="space-y-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <label className="flex items-center gap-2 text-xs">
                      Port
                      <select
                        className="h-9 min-w-[160px] rounded-md border border-input bg-background px-2 text-xs"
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

                    <Switch label="Auto-scroll" checked={monitorAutoScroll} onChange={setMonitorAutoScroll} theme="dark" color="#32c6b0" />
                  </div>
                  <div className="db-muted">
                    {monitorDevice ? `${monitorDevice.port} | ${monitorDevice.description || "USB serial device"}` : "Select a serial device for monitoring."}
                  </div>
                  <div
                    ref={monitorBoxRef}
                    className="h-[43vh] overflow-auto rounded-md border border-border/70 bg-background p-2 font-mono text-[11px] leading-5"
                  >
                    <pre>{monitorLines.length ? monitorLines.join("\n") : "No monitor output yet."}</pre>
                  </div>

                  <form className="flex items-center gap-2" onSubmit={sendLine}>
                    <Input value={line} onValueChange={setLine} disabled={!monitorDevice?.monitor_open} placeholder="Send a line over serial" />
                    <Button variant="accent" type="submit" disabled={!monitorDevice?.monitor_open || !line}>Send</Button>
                  </form>
                </CardContent>
              </Card>

        )}
        {activeTab === "history" && (
          <FlashHistory history={appState.history.length >= 100 && fullHistory ? fullHistory : appState.history} onClear={clearHistory} />
        )}
        {activeTab === "firmware" && (
          <div className="db-columns db-library">
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Firmware Library</CardTitle>
                <CardDescription>ESP32 and ESP32-S3 firmware packages. Deleted files are kept in a recovery folder.</CardDescription>
                <div className="flex flex-col gap-2 sm:flex-row">
                  <Input value={scanDir} onValueChange={setScanDir} placeholder="Firmware library folder" />
                  <Button variant="accent" onClick={scanPackages}>
                    <Search className="mr-1.5 h-3.5 w-3.5" />
                    Scan Packages
                  </Button>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <input type="file" hidden ref={folderInput} webkitdirectory="" multiple aria-label="Firmware folder" onChange={importFiles} />
                  <Button variant="secondary" disabled={importing || hasBusyJobs} onClick={() => folderInput.current.click()}>Import folder</Button>
                  <span className="db-muted break-all">Or choose a ZIP or BIN above.</span>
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
                <ScrollArea className="h-[min(460px,52vh)] rounded-md border border-border/70 bg-background/70 p-2">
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
                                <div className="mt-1 text-[11px] text-muted-foreground" title={item.manifest_path}>{shortPath(item.manifest_path)}</div>
                              </div>
                              <Badge className="shrink-0 whitespace-nowrap" variant={packageHealthVariant(item.ok)}>{item.ok ? "Valid" : "Invalid"}</Badge>
                            </div>
                            {item.errors?.map((error, index) => <p className="mb-2 break-all text-xs text-rose-400" key={index}>{error}</p>)}
                            <div className="flex flex-wrap gap-2">
                              <Button variant="accent" disabled={isSelected || !item.ok || hasBusyJobs} onClick={() => selectPackage(item.manifest_path)}>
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
              <Card>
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
                        <div className="db-muted" title={selectedPackage.manifest_path}>{shortPath(selectedPackage.manifest_path)}</div>
                        <Badge variant="info">Target: {selectedPackage.chip || "auto"}</Badge>
                        {(appState.settings.erase_all_override ?? selectedPackage.erase_all) && <Badge variant="destructive">Full chip erase</Badge>}
                      </div>
                      <div className="space-y-1 rounded-md border border-border/70 bg-background/70 p-2 text-[11px]">
                        {(selectedPackage.merged_file ? [selectedPackage.merged_file] : selectedPackage.parts || []).map((part, index) => (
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

              <Card>
                <CardHeader>
                  <CardTitle className="text-base">Create From PlatformIO</CardTitle>
                  <CardDescription>Builds go into the current library by default. Choose an environment if the project contains several builds.</CardDescription>
                </CardHeader>
                <CardContent className="space-y-2">
                  <Input placeholder="Project directory" value={createForm.project_dir} onValueChange={value => setCreateForm(current => ({ ...current, project_dir: value }))} />
                  <label className="db-muted" htmlFor="create-chip">Target chip</label>
                  <select id="create-chip" className="h-9 w-full rounded-md border border-input bg-background px-3 text-xs" value={createForm.chip} onChange={event => setCreateForm(current => ({ ...current, chip: event.target.value }))}>
                    <option value="auto">Auto-detect from build</option>
                    <option value="esp32">ESP32</option>
                    <option value="esp32s3">ESP32-S3</option>
                  </select>
                  <div className="grid grid-cols-2 gap-2">
                    <Input placeholder="Environment" value={createForm.environment} onValueChange={value => setCreateForm(current => ({ ...current, environment: value }))} />
                    <Input placeholder="Version" value={createForm.version} onValueChange={value => setCreateForm(current => ({ ...current, version: value }))} />
                  </div>
                  <Input placeholder="Package name" value={createForm.name} onValueChange={value => setCreateForm(current => ({ ...current, name: value }))} />
                  <Input placeholder="Output folder (optional)" value={createForm.output_dir} onValueChange={value => setCreateForm(current => ({ ...current, output_dir: value }))} />
                  <Button fullWidth variant="accent" disabled={hasBusyJobs} onClick={createPackageFromPlatformIO}>Create PlatformIO Package</Button>
                </CardContent>
              </Card>

            </div>
          </div>
        )}
        {activeTab === "settings" && (
          <Card className="db-settings">
            <CardHeader><CardTitle><Settings2 />Settings</CardTitle></CardHeader>
            <CardContent className="space-y-5">
              <div className="grid gap-4 sm:grid-cols-2">
                <label>Parallel flashes
                  <Input type="number" min="1" max="64" value={settingsForm.max_parallel} onValueChange={max_parallel => setSettingsForm(current => ({ ...current, max_parallel }))} />
                </label>
                <label>USB scan interval in seconds
                  <Input type="number" min="0.25" max="10" step="0.25" value={settingsForm.poll_interval} onValueChange={poll_interval => setSettingsForm(current => ({ ...current, poll_interval }))} />
                </label>
                <label>Flash baud rate
                  <Input type="number" min="1200" max="4000000" value={settingsForm.baud_override} placeholder="Package default" onValueChange={baud_override => setSettingsForm(current => ({ ...current, baud_override }))} />
                </label>
                <label>Serial monitor baud rate
                  <Input type="number" min="1200" max="4000000" value={settingsForm.default_monitor_baud} onValueChange={default_monitor_baud => setSettingsForm(current => ({ ...current, default_monitor_baud }))} />
                </label>
                <label>Logo path
                  <Input value={settingsForm.logo_path} placeholder="Default logo" onValueChange={logo_path => setSettingsForm(current => ({ ...current, logo_path }))} />
                </label>
                <label>Favicon path
                  <Input value={settingsForm.favicon_path} placeholder="Default favicon" onValueChange={favicon_path => setSettingsForm(current => ({ ...current, favicon_path }))} />
                </label>
              </div>
              <Switch label="Reopen serial monitor after flashing" theme="dark" color="#32c6b0" checked={settingsForm.reopen_monitor_after_flash}
                onChange={value => setSettingsForm(current => ({ ...current, reopen_monitor_after_flash: value }))} />
              <Switch label="Auto-flash new devices for this session and package" theme="dark" color="#32c6b0"
                description="Saving this setting can start flashing compatible USB devices. Choose the correct firmware first."
                checked={settingsForm.auto_flash} disabled={!canQueue || !explicitChip || manualBoot}
                onChange={value => setSettingsForm(current => ({ ...current, auto_flash: value }))} />
              <Button variant="accent" disabled={hasBusyJobs} onClick={saveSettings}>Save settings</Button>
            </CardContent>
          </Card>
        )}
      </main>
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
