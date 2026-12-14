const state = {
  devices: [],
  logs: {},
  monitor_logs: {},
  activity: [],
  package: null,
  package_catalog: [],
  settings: {
    auto_flash: true,
    max_parallel: 4,
    poll_interval: 1.0,
    baud_override: null,
    skip_flashed_override: null,
    erase_all_override: null,
    package_scan_dir: "",
    default_monitor_baud: 115200,
    reopen_monitor_after_flash: false,
  },
  branding: {
    company_name: "PrimivTech",
    app_name: "DeviceBreeder",
    has_logo: false,
  },
  health: {
    status: "starting",
    watcher_running: false,
    active_jobs: 0,
    open_monitors: 0,
  },
  watcher_running: false,
  selectedDeviceId: null,
  activeTab: "dashboard",
  ws: null,
  generated_at: null,
};

const els = {
  tabButtonDashboard: document.getElementById("tabButtonDashboard"),
  tabButtonFirmware: document.getElementById("tabButtonFirmware"),
  tabPanelDashboard: document.getElementById("tab-dashboard"),
  tabPanelFirmware: document.getElementById("tab-firmware"),
  companyName: document.getElementById("companyName"),
  appName: document.getElementById("appName"),
  healthBadge: document.getElementById("healthBadge"),
  watcherBadge: document.getElementById("watcherBadge"),
  wsBadge: document.getElementById("wsBadge"),
  packageHeaderBadge: document.getElementById("packageHeaderBadge"),
  headerPackageName: document.getElementById("headerPackageName"),
  headerPackageMeta: document.getElementById("headerPackageMeta"),
  generatedAt: document.getElementById("generatedAt"),
  metricConnected: document.getElementById("metricConnected"),
  metricFlashing: document.getElementById("metricFlashing"),
  metricCompleted: document.getElementById("metricCompleted"),
  metricMonitors: document.getElementById("metricMonitors"),
  packageCountBadge: document.getElementById("packageCountBadge"),
  scanDir: document.getElementById("scanDir"),
  scanPackagesBtn: document.getElementById("scanPackagesBtn"),
  packageList: document.getElementById("packageList"),
  packageDetailPane: document.getElementById("packageDetailPane"),
  createProjectDir: document.getElementById("createProjectDir"),
  createEnvironment: document.getElementById("createEnvironment"),
  createChip: document.getElementById("createChip"),
  createName: document.getElementById("createName"),
  createVersion: document.getElementById("createVersion"),
  createOutputDir: document.getElementById("createOutputDir"),
  createPackageBtn: document.getElementById("createPackageBtn"),
  maxParallel: document.getElementById("maxParallel"),
  pollInterval: document.getElementById("pollInterval"),
  baudOverride: document.getElementById("baudOverride"),
  defaultMonitorBaud: document.getElementById("defaultMonitorBaud"),
  logoPath: document.getElementById("logoPath"),
  autoFlash: document.getElementById("autoFlash"),
  reopenMonitorAfterFlash: document.getElementById("reopenMonitorAfterFlash"),
  saveSettingsBtn: document.getElementById("saveSettingsBtn"),
  flashAllBtn: document.getElementById("flashAllBtn"),
  retryFailedBtn: document.getElementById("retryFailedBtn"),
  refreshUsbBtn: document.getElementById("refreshUsbBtn"),
  clearCompletedBtn: document.getElementById("clearCompletedBtn"),
  removeDisconnectedBtn: document.getElementById("removeDisconnectedBtn"),
  clearAllBtn: document.getElementById("clearAllBtn"),
  startWatcherBtn: document.getElementById("startWatcherBtn"),
  stopWatcherBtn: document.getElementById("stopWatcherBtn"),
  devicesBody: document.getElementById("devicesBody"),
  deviceDetailPane: document.getElementById("deviceDetailPane"),
  openMonitorBtn: document.getElementById("openMonitorBtn"),
  closeMonitorBtn: document.getElementById("closeMonitorBtn"),
  clearMonitorBtn: document.getElementById("clearMonitorBtn"),
  monitorBaud: document.getElementById("monitorBaud"),
  monitorAutoscroll: document.getElementById("monitorAutoscroll"),
  monitorTargetText: document.getElementById("monitorTargetText"),
  monitorStatusBadge: document.getElementById("monitorStatusBadge"),
  monitorBox: document.getElementById("monitorBox"),
  activityList: document.getElementById("activityList"),
  toast: document.getElementById("toast"),
  brandLogo: document.getElementById("brandLogo"),
  brandFallback: document.getElementById("brandFallback"),
};

async function fetchJSON(url, options = {}) {
  const response = await fetch(url, {
    headers: { "Content-Type": "application/json" },
    ...options,
  });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(data.detail || "Request failed");
  }
  return data;
}

function showToast(message) {
  els.toast.textContent = message;
  els.toast.classList.add("visible");
  window.clearTimeout(showToast._timer);
  showToast._timer = window.setTimeout(() => els.toast.classList.remove("visible"), 3000);
}

function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function formatTs(value) {
  if (!value) return "-";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString();
}

function shortPath(value) {
  if (!value) return "-";
  const parts = String(value).replaceAll("\\", "/").split("/");
  return parts.slice(-3).join("/");
}

function setBadge(el, label, variant) {
  el.className = `badge ${variant || "neutral"}`;
  el.textContent = label;
}

function applySnapshot(snapshot) {
  state.devices = snapshot.devices || [];
  state.logs = snapshot.logs || {};
  state.monitor_logs = snapshot.monitor_logs || {};
  state.activity = snapshot.activity || [];
  state.package = snapshot.package || null;
  state.package_catalog = snapshot.package_catalog || [];
  state.settings = snapshot.settings || state.settings;
  state.branding = snapshot.branding || state.branding;
  state.health = snapshot.health || state.health;
  state.watcher_running = Boolean(snapshot.watcher_running);
  state.generated_at = snapshot.generated_at;
  if (!state.selectedDeviceId || !state.devices.some(device => device.id === state.selectedDeviceId)) {
    state.selectedDeviceId = state.devices[0] ? state.devices[0].id : null;
  }
  syncControls();
  render();
}

function tabFromHash() {
  const raw = String(window.location.hash || "").replace("#", "").trim().toLowerCase();
  return raw === "firmware" ? "firmware" : "dashboard";
}

function setActiveTab(tab, { updateHash = true, focusButton = false } = {}) {
  state.activeTab = tab === "firmware" ? "firmware" : "dashboard";
  if (updateHash) {
    const nextHash = `#${state.activeTab}`;
    if (window.location.hash !== nextHash) {
      history.replaceState(null, "", nextHash);
    }
  }
  syncTabUI();
  if (focusButton) {
    const target = state.activeTab === "firmware" ? els.tabButtonFirmware : els.tabButtonDashboard;
    target.focus();
  }
}

function syncTabUI() {
  const isDashboard = state.activeTab === "dashboard";
  els.tabButtonDashboard.setAttribute("aria-selected", String(isDashboard));
  els.tabButtonDashboard.tabIndex = isDashboard ? 0 : -1;
  els.tabButtonFirmware.setAttribute("aria-selected", String(!isDashboard));
  els.tabButtonFirmware.tabIndex = isDashboard ? -1 : 0;
  els.tabPanelDashboard.hidden = !isDashboard;
  els.tabPanelFirmware.hidden = isDashboard;
}

function initializeTabs() {
  const tabOrder = ["dashboard", "firmware"];

  function moveTab(current, direction) {
    const currentIndex = tabOrder.indexOf(current);
    const nextIndex = (currentIndex + direction + tabOrder.length) % tabOrder.length;
    setActiveTab(tabOrder[nextIndex], { updateHash: true, focusButton: true });
  }

  [els.tabButtonDashboard, els.tabButtonFirmware].forEach(button => {
    button.addEventListener("click", () => {
      setActiveTab(button.dataset.tab, { updateHash: true });
    });
    button.addEventListener("keydown", event => {
      if (event.key === "ArrowRight") {
        event.preventDefault();
        moveTab(button.dataset.tab, 1);
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        moveTab(button.dataset.tab, -1);
      } else if (event.key === "Home") {
        event.preventDefault();
        setActiveTab("dashboard", { updateHash: true, focusButton: true });
      } else if (event.key === "End") {
        event.preventDefault();
        setActiveTab("firmware", { updateHash: true, focusButton: true });
      }
    });
  });

  window.addEventListener("hashchange", () => {
    setActiveTab(tabFromHash(), { updateHash: false });
  });

  setActiveTab(tabFromHash(), { updateHash: false });
}

function syncControls() {
  els.companyName.textContent = state.branding.company_name || "PrimivTech";
  els.appName.textContent = state.branding.app_name || "DeviceBreeder";
  els.scanDir.value = state.settings.package_scan_dir || "";
  els.monitorBaud.value = String(state.settings.default_monitor_baud || 115200);
  els.maxParallel.value = state.settings.max_parallel ?? 4;
  els.pollInterval.value = state.settings.poll_interval ?? 1;
  els.baudOverride.value = state.settings.baud_override ?? "";
  els.defaultMonitorBaud.value = state.settings.default_monitor_baud ?? 115200;
  els.logoPath.value = state.settings.logo_path ?? "";
  els.autoFlash.checked = Boolean(state.settings.auto_flash);
  els.reopenMonitorAfterFlash.checked = Boolean(state.settings.reopen_monitor_after_flash);
  els.generatedAt.textContent = `Last update: ${formatTs(state.generated_at)}`;

  if (state.branding.has_logo) {
    const logoUrl = `/api/branding/logo?v=${encodeURIComponent(state.branding.logo_version || state.branding.logo_path || "")}`;
    if (els.brandLogo.getAttribute("src") !== logoUrl) els.brandLogo.src = logoUrl;
    els.brandLogo.hidden = false;
    els.brandFallback.hidden = true;
  } else {
    els.brandLogo.hidden = true;
    els.brandFallback.hidden = false;
    els.brandFallback.textContent = (state.branding.company_name || "PT").slice(0, 2).toUpperCase();
  }
}

function updateDevice(device) {
  const index = state.devices.findIndex(item => item.id === device.id);
  if (index >= 0) {
    state.devices[index] = device;
  } else {
    state.devices.unshift(device);
  }
  if (!state.selectedDeviceId) {
    state.selectedDeviceId = device.id;
  }
}

function removeDevices(deviceIds) {
  const removed = new Set(deviceIds || []);
  state.devices = state.devices.filter(device => !removed.has(device.id));
  for (const id of removed) {
    delete state.logs[id];
    delete state.monitor_logs[id];
  }
  if (state.selectedDeviceId && removed.has(state.selectedDeviceId)) {
    state.selectedDeviceId = state.devices[0] ? state.devices[0].id : null;
  }
}

function currentDevice() {
  return state.devices.find(device => device.id === state.selectedDeviceId) || null;
}

const renderedSections = new Map();
function sectionChanged(section, values) {
  const signature = JSON.stringify(values);
  if (renderedSections.get(section) === signature) return false;
  renderedSections.set(section, signature);
  return true;
}

function render() {
  renderHeader();
  renderPackages();
  renderPackageDetail();
  renderDevices();
  renderDeviceDetail();
  renderMonitor();
  renderActivity();
  syncTabUI();
}

function renderHeader() {
  const devices = [...state.devices];
  const connected = devices.filter(device => device.connected).length;
  const flashing = devices.filter(device => ["queued", "probing", "flashing", "verifying"].includes(device.status)).length;
  const completed = devices.filter(device => device.status === "completed").length;
  const monitors = devices.filter(device => device.monitor_open).length;

  els.metricConnected.textContent = String(connected);
  els.metricFlashing.textContent = String(flashing);
  els.metricCompleted.textContent = String(completed);
  els.metricMonitors.textContent = String(monitors);

  const healthVariant = state.health.status === "healthy" ? "healthy" : state.health.status === "degraded" ? "warning" : "error";
  setBadge(els.healthBadge, `Health: ${state.health.status || "starting"}`, healthVariant);
  setBadge(els.watcherBadge, `Watcher: ${state.watcher_running ? "running" : "stopped"}`, state.watcher_running ? "healthy" : "warning");
  setBadge(els.packageHeaderBadge, state.package ? `Package: ${state.package.name}` : "Package not selected", state.package ? "monitoring" : "neutral");

  if (state.package) {
    els.headerPackageName.textContent = state.package.version ? `${state.package.name} (${state.package.version})` : state.package.name;
    els.headerPackageMeta.textContent = `${state.package.chip || "auto"} | ${state.package.parts.length} part(s) | ${shortPath(state.package.manifest_path)}`;
  } else {
    els.headerPackageName.textContent = "No package selected";
    els.headerPackageMeta.textContent = "Scan a package directory and select a package to flash.";
  }
}

function renderPackages() {
  if (!sectionChanged("packages", [state.package_catalog, state.package, state.devices.some(device => device.active || device.queued)])) return;
  const packages = [...state.package_catalog];
  els.packageCountBadge.textContent = `${packages.length} package${packages.length === 1 ? "" : "s"}`;
  if (!packages.length) {
    els.packageList.innerHTML = `<div class="empty">No packages were found in the current scan directory.</div>`;
    return;
  }

  els.packageList.innerHTML = packages.map(pkg => {
    const isActive = state.package && state.package.manifest_path === pkg.manifest_path;
    const badgeClass = pkg.ok ? "healthy" : "error";
    const issues = [
      ...(pkg.errors || []).map(message => `<div class="issue error">${escapeHtml(message)}</div>`),
      ...(pkg.warnings || []).slice(0, 2).map(message => `<div class="issue warning">${escapeHtml(message)}</div>`),
    ].join("");

    return `
      <div class="package-card ${isActive ? "active" : ""}">
        <div class="package-head">
          <div>
            <div class="package-name">${escapeHtml(pkg.name || "Unnamed package")}</div>
            <div class="package-meta">${escapeHtml(pkg.version || "no version")} | ${escapeHtml(pkg.chip || "auto")} | ${pkg.parts.length} part(s)</div>
            <div class="package-meta">${escapeHtml(pkg.manifest_path)}</div>
          </div>
          <div class="badge ${badgeClass}">${pkg.ok ? "Valid" : "Invalid"}</div>
        </div>
        ${issues ? `<div class="issue-list">${issues}</div>` : ""}
        <div class="btn-row">
          <button class="btn-primary" data-package-action="select" data-package-path="${escapeHtml(pkg.manifest_path)}" ${pkg.ok ? "" : "disabled"}>${isActive ? "Selected" : "Select Package"}</button>
          <button class="btn-secondary" data-package-action="validate" data-package-path="${escapeHtml(pkg.manifest_path)}">Validate</button>
          <button class="btn-danger" data-package-action="delete" data-package-path="${escapeHtml(pkg.manifest_path)}" ${state.devices.some(device => device.active || device.queued) ? "disabled" : ""}>Delete Firmware</button>
        </div>
      </div>
    `;
  }).join("");

  document.querySelectorAll("[data-package-action='select']").forEach(button => {
    button.addEventListener("click", async () => {
      await selectPackage(button.dataset.packagePath);
    });
  });

  document.querySelectorAll("[data-package-action='validate']").forEach(button => {
    button.addEventListener("click", async () => {
      await validatePackage(button.dataset.packagePath);
    });
  });
  document.querySelectorAll("[data-package-action='delete']").forEach(button => {
    button.addEventListener("click", async () => {
      button.disabled = true;
      try {
        const result = await fetchJSON("/api/packages/delete", { method: "POST", body: JSON.stringify({ path: button.dataset.packagePath }) });
        showToast(result.detail);
      } catch (error) {
        showToast(error.message);
      } finally {
        button.disabled = state.devices.some(device => device.active || device.queued);
      }
    });
  });
}

function renderPackageDetail() {
  if (!sectionChanged("package-detail", state.package)) return;
  const pkg = state.package;
  if (!pkg) {
    els.packageDetailPane.innerHTML = `<div class="empty">No active package. Select a package from the list above.</div>`;
    return;
  }

  const warnings = (pkg.validation_warnings || []).map(message => `<div class="issue warning">${escapeHtml(message)}</div>`).join("");
  const errors = (pkg.validation_errors || []).map(message => `<div class="issue error">${escapeHtml(message)}</div>`).join("");
  const parts = (pkg.parts || []).map(part => `
    <div class="part-row">
      <span>${escapeHtml(part.address)}</span>
      <span>${escapeHtml(part.file)}</span>
    </div>
  `).join("");

  els.packageDetailPane.innerHTML = `
    <div class="detail-grid">
      <div class="detail-card"><div class="detail-key">Manifest</div><div class="detail-value">${escapeHtml(pkg.manifest_path)}</div></div>
      <div class="detail-card"><div class="detail-key">Chip</div><div class="detail-value">${escapeHtml(pkg.chip || "auto")}</div></div>
      <div class="detail-card"><div class="detail-key">Baud / Reset</div><div class="detail-value">${escapeHtml(String(pkg.baud_rate))} | ${escapeHtml(pkg.before)} -> ${escapeHtml(pkg.after)}</div></div>
      <div class="detail-card"><div class="detail-key">Flags</div><div class="detail-value">erase_all=${escapeHtml(String(pkg.erase_all))}<br/>skip_flashed=${escapeHtml(String(pkg.skip_flashed))}</div></div>
    </div>
    ${(errors || warnings) ? `<div class="issue-list section-gap">${errors}${warnings}</div>` : ""}
    <div class="part-list section-gap">${parts || `<div class="empty">No flash parts listed.</div>`}</div>
  `;
}

function renderDevices() {
  if (!sectionChanged("devices", [state.devices, state.selectedDeviceId, state.package])) return;
  const devices = [...state.devices].sort((a, b) => (b.first_seen || "").localeCompare(a.first_seen || "") || a.id.localeCompare(b.id));
  if (!devices.length) {
    els.devicesBody.innerHTML = `<tr><td colspan="9"><div class="empty section-gap">No devices detected yet.</div></td></tr>`;
    return;
  }

  els.devicesBody.innerHTML = devices.map(device => {
    const progress = Math.max(0, Math.min(100, Number(device.progress || 0)));
    const busy = Boolean(device.active || device.queued);
    const canFlash = Boolean(state.package && device.connected && !busy);
    const monitorLabel = device.monitor_open ? "Open" : "Closed";
    const vidPid = device.vid != null && device.pid != null
      ? `${device.vid.toString(16).padStart(4, "0")}:${device.pid.toString(16).padStart(4, "0")}`
      : "n/a";

    return `
      <tr data-device-id="${escapeHtml(device.id)}" class="${state.selectedDeviceId === device.id ? "active" : ""}">
        <td>
          <strong>${escapeHtml(device.port)}</strong>
          <div class="small-text">${escapeHtml(device.serial_number || device.location || device.description || "")}</div>
        </td>
        <td>
          <div>${escapeHtml(device.chip || "Unknown chip")}</div>
          <div class="small-text">${escapeHtml(device.mac || "MAC unavailable")} | ${escapeHtml(vidPid)}</div>
        </td>
        <td>
          <div>${escapeHtml(device.selected_package || (state.package ? state.package.name : "No package"))}</div>
          <div class="small-text">${escapeHtml(shortPath(device.selected_package_path || (state.package ? state.package.manifest_path : "")))}</div>
        </td>
        <td><span class="status ${escapeHtml(device.status || "detected")}">${escapeHtml(device.status || "detected")}</span></td>
        <td>
          <div class="progress-wrap">
            <div>${progress}%</div>
            <div class="progress-track"><div class="progress-fill" style="width:${progress}%"></div></div>
          </div>
        </td>
        <td>
          <div>${escapeHtml(device.message || "")}</div>
          <div class="small-text">${device.connected ? "Connected" : "Disconnected"} | ${formatTs(device.updated_at)}</div>
        </td>
        <td>
          <div>${escapeHtml(device.last_flash_result || "-")}</div>
          <div class="small-text">${formatTs(device.last_flash_at)}</div>
        </td>
        <td>
          <div>${escapeHtml(monitorLabel)}</div>
          <div class="small-text">${device.monitor_baud ? `${device.monitor_baud} baud` : "-"}</div>
        </td>
        <td>
          <div class="btn-row">
            <button class="btn-secondary" data-device-action="flash" data-device-id="${escapeHtml(device.id)}" ${canFlash ? "" : "disabled"}>Flash</button>
            <button class="btn-secondary" data-device-action="monitor" data-device-id="${escapeHtml(device.id)}" ${(device.connected && !busy) ? "" : "disabled"}>${device.monitor_open ? "Close" : "Open"} Monitor</button>
            <button class="btn-danger" data-device-action="stop" data-device-id="${escapeHtml(device.id)}" ${busy ? "" : "disabled"}>Stop</button>
          </div>
        </td>
      </tr>
    `;
  }).join("");

  document.querySelectorAll("tr[data-device-id]").forEach(row => {
    row.addEventListener("click", () => {
      state.selectedDeviceId = row.dataset.deviceId;
      render();
    });
  });

  document.querySelectorAll("[data-device-action]").forEach(button => {
    button.addEventListener("click", async event => {
      event.stopPropagation();
      const action = button.dataset.deviceAction;
      const deviceId = button.dataset.deviceId;
      if (!deviceId) return;
      if (action === "flash") await flashDevice(deviceId);
      if (action === "monitor") await toggleMonitor(deviceId);
      if (action === "stop") await stopDevice(deviceId);
    });
  });
}

function renderDeviceDetail() {
  const device = currentDevice();
  if (!sectionChanged("device-detail", [device, state.logs[device?.id], state.package])) return;
  if (!device) {
    els.deviceDetailPane.innerHTML = `<div class="empty">Select a device row to inspect detail and per-device flash logs.</div>`;
    return;
  }

  const deviceLog = (state.logs[device.id] || []).join("\n") || "No device activity log yet.";
  const vidPid = device.vid != null && device.pid != null
    ? `${device.vid.toString(16).padStart(4, "0")}:${device.pid.toString(16).padStart(4, "0")}`
    : "n/a";

  els.deviceDetailPane.innerHTML = `
    <div class="device-head section-gap">
      <div>
        <div class="package-name">${escapeHtml(device.port)} | ${escapeHtml(device.description || "USB serial device")}</div>
        <div class="package-meta">${escapeHtml(device.manufacturer || "Unknown manufacturer")} | VID:PID ${escapeHtml(vidPid)}</div>
      </div>
      <div class="btn-row">
        <button class="btn-primary" id="flashSelectedBtn" ${state.package && device.connected && !device.active && !device.queued ? "" : "disabled"}>Flash Selected</button>
        <button class="btn-secondary" id="toggleSelectedMonitorBtn" ${(device.connected && !device.active && !device.queued) ? "" : "disabled"}>${device.monitor_open ? "Close Monitor" : "Open Monitor"}</button>
        <button class="btn-danger" id="stopSelectedBtn" ${(device.active || device.queued) ? "" : "disabled"}>Stop Job</button>
        <button class="btn-secondary" id="clearDeviceLogBtn">Clear Device Log</button>
      </div>
    </div>
    <div class="detail-grid">
      <div class="detail-card"><div class="detail-key">Chip</div><div class="detail-value">${escapeHtml(device.chip || "Unknown")}</div></div>
      <div class="detail-card"><div class="detail-key">MAC</div><div class="detail-value">${escapeHtml(device.mac || "Unavailable")}</div></div>
      <div class="detail-card"><div class="detail-key">State</div><div class="detail-value"><span class="status ${escapeHtml(device.status || "detected")}">${escapeHtml(device.status || "detected")}</span></div></div>
      <div class="detail-card"><div class="detail-key">Latest Message</div><div class="detail-value">${escapeHtml(device.message || "-")}</div></div>
    </div>
    <div class="log-box" id="deviceLogBox">${escapeHtml(deviceLog)}</div>
  `;

  document.getElementById("flashSelectedBtn").addEventListener("click", () => flashDevice(device.id));
  document.getElementById("toggleSelectedMonitorBtn").addEventListener("click", () => toggleMonitor(device.id));
  document.getElementById("stopSelectedBtn").addEventListener("click", () => stopDevice(device.id));
  document.getElementById("clearDeviceLogBtn").addEventListener("click", () => clearDeviceLog(device.id));
}

function renderMonitor() {
  const device = currentDevice();
  if (!sectionChanged("monitor", [device?.id, device?.port, device?.description, device?.monitor_open, state.monitor_logs[device?.id]])) return;
  if (!device) {
    els.monitorTargetText.textContent = "Select a device row to monitor serial output.";
    setBadge(els.monitorStatusBadge, "No device selected", "neutral");
    els.monitorBox.textContent = "No monitor output yet.";
    return;
  }

  els.monitorTargetText.textContent = `${device.port} | ${device.description || "USB serial device"}`;
  setBadge(els.monitorStatusBadge, device.monitor_open ? `Monitor open on ${device.port}` : `Monitor closed on ${device.port}`, device.monitor_open ? "monitoring" : "neutral");
  const lines = (state.monitor_logs[device.id] || []).join("\n") || "No monitor output yet.";
  els.monitorBox.textContent = lines;
  if (els.monitorAutoscroll.checked) {
    els.monitorBox.scrollTop = els.monitorBox.scrollHeight;
  }
}

function renderActivity() {
  if (!sectionChanged("activity", state.activity)) return;
  const events = [...state.activity].slice(-120).reverse();
  if (!events.length) {
    els.activityList.innerHTML = `<div class="empty">No activity events yet.</div>`;
    return;
  }

  els.activityList.innerHTML = events.map(event => `
    <div class="activity-item">
      <div class="activity-meta">
        <div>${escapeHtml(event.category || "event")} | ${escapeHtml(event.level || "info")}</div>
        <div>${escapeHtml(formatTs(event.timestamp))}</div>
      </div>
      <div class="activity-message">${escapeHtml(event.message || "")}</div>
      <div class="small-text">${escapeHtml(event.port || "")}${event.device_id ? ` | ${escapeHtml(event.device_id)}` : ""}</div>
    </div>
  `).join("");
}

function handleMessage(payload) {
  if (!payload || !payload.type) return;
  switch (payload.type) {
    case "snapshot":
      applySnapshot(payload.data);
      break;
    case "device":
      updateDevice(payload.data);
      render();
      break;
    case "devices_removed":
      removeDevices(payload.data.device_ids);
      render();
      break;
    case "log":
      state.logs[payload.data.device_id] = payload.data.lines || [];
      if (state.selectedDeviceId === payload.data.device_id) render();
      break;
    case "monitor":
      state.monitor_logs[payload.data.device_id] = payload.data.lines || [];
      if (state.selectedDeviceId === payload.data.device_id) renderMonitor();
      break;
    case "activity":
      state.activity.push(payload.data);
      state.activity = state.activity.slice(-600);
      renderActivity();
      break;
    case "activity_reset":
      state.activity = [];
      renderActivity();
      break;
    case "package":
      state.package = payload.data;
      render();
      break;
    case "package_catalog":
      state.package_catalog = payload.data || [];
      renderPackages();
      break;
    case "settings":
      state.settings = payload.data || state.settings;
      syncControls();
      break;
    case "watcher":
      state.watcher_running = Boolean(payload.data.running);
      renderHeader();
      break;
    case "health":
      state.health = payload.data || state.health;
      renderHeader();
      break;
    case "branding":
      state.branding = payload.data || state.branding;
      syncControls();
      break;
    default:
      break;
  }
}

async function loadInitialState() {
  const snapshot = await fetchJSON("/api/state");
  applySnapshot(snapshot);
}

function connectWebSocket() {
  const protocol = location.protocol === "https:" ? "wss" : "ws";
  const ws = new WebSocket(`${protocol}://${location.host}/ws`);
  state.ws = ws;
  setBadge(els.wsBadge, "WebSocket: connecting", "warning");

  ws.addEventListener("open", () => {
    setBadge(els.wsBadge, "WebSocket: live", "healthy");
  });

  ws.addEventListener("message", event => {
    try {
      handleMessage(JSON.parse(event.data));
    } catch (error) {
      console.error("Invalid websocket payload", error);
    }
  });

  ws.addEventListener("close", () => {
    setBadge(els.wsBadge, "WebSocket: reconnecting", "warning");
    window.setTimeout(connectWebSocket, 1500);
  });

  ws.addEventListener("error", () => {
    ws.close();
  });
}

async function selectPackage(path) {
  if (!path) return;
  const result = await fetchJSON("/api/package/select", {
    method: "POST",
    body: JSON.stringify({ path }),
  });
  state.package = result.package;
  render();
  showToast(`Selected package: ${result.package.name}`);
}

async function validatePackage(path) {
  const result = await fetchJSON("/api/packages/validate", {
    method: "POST",
    body: JSON.stringify({ path }),
  });
  const details = result.validation;
  showToast(details.ok ? `Package is valid: ${shortPath(details.manifest_path)}` : (details.errors[0] || "Package validation failed"));
}

async function scanPackages() {
  const scan_dir = els.scanDir.value.trim();
  const result = await fetchJSON("/api/packages/scan", {
    method: "POST",
    body: JSON.stringify({ scan_dir }),
  });
  state.package_catalog = result.packages || [];
  renderPackages();
  showToast(`Found ${state.package_catalog.length} package(s)`);
}

async function createPlatformioPackage() {
  const payload = {
    project_dir: els.createProjectDir.value.trim(),
    environment: els.createEnvironment.value.trim(),
    chip: els.createChip.value,
    name: els.createName.value.trim(),
    version: els.createVersion.value.trim() || null,
    output_dir: els.createOutputDir.value.trim(),
  };
  if (!payload.project_dir || !payload.name) {
    showToast("Project directory and package name are required");
    return;
  }
  const result = await fetchJSON("/api/packages/create-platformio", {
    method: "POST",
    body: JSON.stringify(payload),
  });
  showToast(`Created package: ${shortPath(result.manifest_path)}`);
  await selectPackage(result.manifest_path);
  await scanPackages();
}

async function saveSettings() {
  const payload = {
    auto_flash: els.autoFlash.checked,
    max_parallel: Number(els.maxParallel.value || 4),
    poll_interval: Number(els.pollInterval.value || 1),
    baud_override: els.baudOverride.value ? Number(els.baudOverride.value) : null,
    default_monitor_baud: Number(els.defaultMonitorBaud.value || 115200),
    logo_path: els.logoPath.value.trim() || null,
    reopen_monitor_after_flash: els.reopenMonitorAfterFlash.checked,
    package_scan_dir: els.scanDir.value.trim() || state.settings.package_scan_dir || "",
  };
  const response = await fetchJSON("/api/settings", {
    method: "POST",
    body: JSON.stringify(payload),
  });
  state.settings = response.settings || state.settings;
  syncControls();
  showToast("Settings saved");
}

async function postAction(url) {
  const response = await fetchJSON(url, { method: "POST" });
  showToast(response.detail);
  return response;
}

async function flashDevice(deviceId) {
  const response = await fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/flash`, { method: "POST" });
  showToast(response.detail);
}

async function stopDevice(deviceId) {
  const response = await fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/stop`, { method: "POST" });
  showToast(response.detail);
}

async function clearDeviceLog(deviceId) {
  const response = await fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/logs/clear`, { method: "POST" });
  showToast(response.detail);
}

async function toggleMonitor(deviceId) {
  const device = state.devices.find(item => item.id === deviceId);
  if (!device) return;
  if (device.monitor_open) {
    const response = await fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/monitor/close`, { method: "POST" });
    showToast(response.detail);
    return;
  }
  const response = await fetchJSON(`/api/devices/${encodeURIComponent(deviceId)}/monitor/open`, {
    method: "POST",
    body: JSON.stringify({ baud_rate: Number(els.monitorBaud.value) }),
  });
  showToast(response.detail);
}

async function clearMonitor() {
  const device = currentDevice();
  if (!device) {
    showToast("Select a device first");
    return;
  }
  const response = await fetchJSON(`/api/devices/${encodeURIComponent(device.id)}/monitor/clear`, { method: "POST" });
  showToast(response.detail);
}

els.scanPackagesBtn.addEventListener("click", () => scanPackages().catch(error => showToast(error.message)));
els.createPackageBtn.addEventListener("click", () => createPlatformioPackage().catch(error => showToast(error.message)));
els.saveSettingsBtn.addEventListener("click", () => saveSettings().catch(error => showToast(error.message)));
els.flashAllBtn.addEventListener("click", () => postAction("/api/devices/flash-all").catch(error => showToast(error.message)));
els.retryFailedBtn.addEventListener("click", () => postAction("/api/devices/retry-failed").catch(error => showToast(error.message)));
els.refreshUsbBtn.addEventListener("click", () => postAction("/api/devices/refresh").catch(error => showToast(error.message)));
els.clearCompletedBtn.addEventListener("click", () => postAction("/api/devices/clear-completed").catch(error => showToast(error.message)));
els.removeDisconnectedBtn.addEventListener("click", () => postAction("/api/devices/remove-disconnected").catch(error => showToast(error.message)));
els.clearAllBtn.addEventListener("click", () => postAction("/api/devices/clear-all").catch(error => showToast(error.message)));
els.startWatcherBtn.addEventListener("click", () => postAction("/api/watcher/start").catch(error => showToast(error.message)));
els.stopWatcherBtn.addEventListener("click", () => postAction("/api/watcher/stop").catch(error => showToast(error.message)));
els.openMonitorBtn.addEventListener("click", () => {
  const device = currentDevice();
  if (!device) return showToast("Select a device first");
  fetchJSON(`/api/devices/${encodeURIComponent(device.id)}/monitor/open`, {
    method: "POST",
    body: JSON.stringify({ baud_rate: Number(els.monitorBaud.value) }),
  }).then(response => showToast(response.detail)).catch(error => showToast(error.message));
});
els.closeMonitorBtn.addEventListener("click", () => {
  const device = currentDevice();
  if (!device) return showToast("Select a device first");
  fetchJSON(`/api/devices/${encodeURIComponent(device.id)}/monitor/close`, { method: "POST" }).then(response => showToast(response.detail)).catch(error => showToast(error.message));
});
els.clearMonitorBtn.addEventListener("click", () => clearMonitor().catch(error => showToast(error.message)));

window.addEventListener("DOMContentLoaded", async () => {
  try {
    initializeTabs();
    await loadInitialState();
    connectWebSocket();
  } catch (error) {
    showToast(error.message || "Unable to load initial state");
  }
});
