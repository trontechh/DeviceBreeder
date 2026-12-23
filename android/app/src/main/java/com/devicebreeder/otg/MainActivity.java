package com.devicebreeder.otg;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.PendingIntent;
import android.annotation.SuppressLint;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.res.ColorStateList;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.OpenableColumns;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.Switch;
import android.widget.TextView;

import com.hoho.android.usbserial.driver.UsbSerialDriver;
import com.hoho.android.usbserial.driver.UsbSerialPort;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharsetDecoder;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.text.DateFormat;
import java.util.Date;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

public final class MainActivity extends Activity {
    private static final int USB_SETTLE_MS = 1000;
    private static final int PICK_FOLDER = 1;
    private static final int PICK_ZIP = 2;
    private static final String USB_PERMISSION = "com.devicebreeder.otg.USB_PERMISSION";
    private static final String USB_CALLBACK = "com.devicebreeder.otg.USB_CALLBACK";
    private static final int INK = Color.rgb(20, 36, 32);
    private static final int MUTED = Color.rgb(75, 95, 88);
    private static final int ACCENT = Color.rgb(16, 99, 87);
    private static final int SURFACE = Color.rgb(243, 247, 245);
    private static final int STROKE = Color.rgb(216, 227, 221);
    private static final int CONSOLE_LIMIT = 48_000;
    private static final Integer[] BAUD_RATES = {9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600};

    // All file mutations and USB reads/writes are serialized even across activity recreation.
    private static final ScheduledExecutorService worker = Executors.newSingleThreadScheduledExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Set<String> consumed = new HashSet<>();
    private FirmwareStore store;
    private FirmwareStore.Library library;
    private FlashHistory history;
    private FirmwarePackage firmware;
    private UsbManager usb;
    private UsbPorts ports;
    private List<UsbSerialDriver> attached = Collections.emptyList();
    private UsbRequest request;
    private FlashJob flash;
    private MonitorSession monitor;
    private UsbDevice retryDevice;
    private boolean manualBoot;
    private boolean needsRetryAfterReconnect;
    private boolean resumed;
    private boolean destroyed;
    private boolean importing;
    private boolean pickingFolder;
    private boolean selectingFirmware;
    private boolean clearingHistory;
    private boolean hasHistory;
    private boolean loading = true;
    private boolean showMonitor;
    private int requestId;
    private String observedDevice;
    private long observedAt;
    private long nativeResetUntil;

    private LinearLayout flashPage;
    private LinearLayout monitorPage;
    private LinearLayout firmwareCard;
    private TextView packageName;
    private TextView packageInfo;
    private TextView firmwareArrow;
    private TextView usbStatus;
    private TextView flashStatus;
    private LinearLayout historyRows;
    private Button clearHistory;
    private TextView monitorStatus;
    private TextView console;
    private ScrollView consoleScroll;
    private ProgressBar progress;
    private Switch autoFlash;
    private Button flashOnce;
    private Button monitorButton;
    private Button sendButton;
    private Button flashTab;
    private Button monitorTab;
    private EditText serialInput;
    private Spinner baud;

    private static final class AlreadyLogged extends IOException {}

    private static final class UsbRequest {
        final UsbSerialDriver driver;
        final boolean monitor;
        final boolean automatic;
        final int id;

        UsbRequest(UsbSerialDriver driver, boolean monitor, boolean automatic, int id) {
            this.driver = driver;
            this.monitor = monitor;
            this.automatic = automatic;
            this.id = id;
        }
    }

    private static final class FlashJob {
        UsbDevice device;
        final FirmwarePackage firmware;
        final BootloaderConnection connection = new BootloaderConnection();
        String serial;
        String mac;
        String chip = "Chip not detected";
        volatile boolean disconnected;
        volatile boolean resetting;
        boolean downloadResetIssued;
        boolean writing;
        boolean reconnecting;
        boolean reconnectAttempted;
        String reconnectPermissionDevice;

        FlashJob(UsbDevice device, FirmwarePackage firmware) {
            this.device = device;
            this.firmware = firmware;
        }
    }

    private final class MonitorSession {
        final UsbDevice device;
        volatile boolean stopped;
        UsbSerialPort port;
        final byte[] input = new byte[4096];
        final ByteBuffer pending = ByteBuffer.allocate(input.length + 4);
        final CharBuffer output = CharBuffer.allocate(pending.capacity());
        final CharsetDecoder decoder = StandardCharsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPLACE).onUnmappableCharacter(CodingErrorAction.REPLACE);

        MonitorSession(UsbDevice device) {
            this.device = device;
        }
    }

    private final BroadcastReceiver usbEvents = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            if (UsbManager.ACTION_USB_DEVICE_DETACHED.equals(intent.getAction())) {
                UsbDevice device = intent.getParcelableExtra(UsbManager.EXTRA_DEVICE);
                if (device != null) detached(device);
            }
            refreshUsb();
        }
    };

    private final BroadcastReceiver permissionResult = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            UsbRequest pending = request;
            if (pending == null || intent.getData() == null
                    || !Integer.toString(pending.id).equals(intent.getData().getLastPathSegment())) return;
            if (!usb.hasPermission(pending.driver.getDevice())) {
                request = null;
                setRequestStatus(pending.monitor, "USB permission was denied. Try again to allow access.");
                refreshUsb();
            } else {
                refreshUsb();
            }
        }
    };

    private final Runnable poll = new Runnable() {
        @Override public void run() {
            List<UsbSerialDriver> current = ports.attached();
            if (request != null || !sameDevices(current, attached)) refreshUsb(current);
            if (resumed) main.postDelayed(this, 500);
        }
    };

    private static boolean sameDevices(List<UsbSerialDriver> first, List<UsbSerialDriver> second) {
        if (first.size() != second.size()) return false;
        for (int index = 0; index < first.size(); index++) {
            if (!first.get(index).getDevice().equals(second.get(index).getDevice())) return false;
        }
        return true;
    }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        usb = getSystemService(UsbManager.class);
        ports = new UsbPorts(usb);
        store = new FirmwareStore(getFilesDir());
        history = new FlashHistory(this);
        buildUi();
        pickingFolder = state != null && state.getBoolean("pickingFolder");
        IntentFilter events = new IntentFilter(UsbManager.ACTION_USB_DEVICE_ATTACHED);
        events.addAction(UsbManager.ACTION_USB_DEVICE_DETACHED);
        IntentFilter permissionFilter = new IntentFilter(USB_PERMISSION);
        permissionFilter.addDataScheme("devicebreeder");
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(usbEvents, events, Context.RECEIVER_EXPORTED);
            registerReceiver(permissionResult, permissionFilter, USB_CALLBACK, null, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(usbEvents, events);
            registerLegacyUsbCallback(permissionFilter);
        }
        worker.execute(() -> {
            loadHistory();
            try {
                FirmwareStore.Library saved = store.library();
                post(() -> {
                    library = saved;
                    firmware = saved.active();
                    loading = false;
                    if (firmware != null && !importing) flashStatus.setText("Firmware ready");
                    render();
                });
            } catch (IOException | RuntimeException error) {
                post(() -> {
                    loading = false;
                    flashStatus.setText(errorMessage(error));
                    render();
                });
            }
        });
    }

    @SuppressLint("UnspecifiedRegisterReceiverFlag") // Android 8–12 use the app's signature permission.
    private void registerLegacyUsbCallback(IntentFilter filter) {
        registerReceiver(permissionResult, filter, USB_CALLBACK, null);
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        state.putBoolean("pickingFolder", pickingFolder);
        super.onSaveInstanceState(state);
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        refreshUsb();
        main.removeCallbacks(poll);
        if (resumed) main.postDelayed(poll, 500);
    }

    @Override protected void onPause() {
        resumed = false;
        main.removeCallbacks(poll);
        super.onPause();
    }

    @Override protected void onStop() {
        if (monitor != null) stopMonitor("Monitor stopped");
        super.onStop();
    }

    @Override protected void onDestroy() {
        destroyed = true;
        main.removeCallbacksAndMessages(null);
        unregisterReceiver(usbEvents);
        unregisterReceiver(permissionResult);
        worker.execute(history::close);
        super.onDestroy();
    }

    private void chooseFirmwareSource() {
        if (busy() || pickingFolder) return;
        selectingFirmware = true;
        render();
        AlertDialog chooser = new AlertDialog.Builder(this)
                .setTitle("Add firmware")
                .setItems(new String[]{"ZIP file", "Folder"}, (dialog, choice) -> {
                    selectingFirmware = false;
                    pickFirmware(choice == 0);
                })
                .setNegativeButton("Cancel", null)
                .create();
        chooser.setOnDismissListener(dialog -> {
            selectingFirmware = false;
            refreshUsb();
        });
        chooser.show();
    }

    private void pickFirmware(boolean archive) {
        if (busy() || pickingFolder) return;
        pickingFolder = true;
        render();
        Intent intent = new Intent(archive ? Intent.ACTION_OPEN_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT_TREE)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        if (archive) {
            intent.addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*")
                    .putExtra(Intent.EXTRA_MIME_TYPES,
                            new String[]{"application/zip", "application/x-zip-compressed", "application/octet-stream"});
        }
        try {
            startActivityForResult(intent, archive ? PICK_ZIP : PICK_FOLDER);
        } catch (RuntimeException failure) {
            pickingFolder = false;
            flashStatus.setText(archive ? "This phone has no file picker." : "This phone has no folder picker.");
            render();
        }
    }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code != PICK_FOLDER && code != PICK_ZIP) return;
        pickingFolder = false;
        if (result != RESULT_OK || data == null || data.getData() == null) {
            render();
            return;
        }
        Uri source = data.getData();
        boolean archive = code == PICK_ZIP;
        importing = true;
        autoFlash.setChecked(false);
        flashStatus.setText(archive ? "Extracting firmware ZIP…" : "Copying firmware folder…");
        render();
        worker.execute(() -> {
            File staged = null;
            try {
                if (archive) {
                    String name = null;
                    try (Cursor cursor = getContentResolver().query(source,
                            new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                        if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
                    }
                    try (InputStream input = getContentResolver().openInputStream(source)) {
                        staged = ZipFirmwareImport.copyTo(store, input, name);
                    }
                } else {
                    staged = new FolderImport(getContentResolver(), source).copyTo(store);
                }
                FirmwarePackage candidate = FirmwarePackage.read(staged, null);
                if (candidate.chip == null) {
                    File folder = staged;
                    post(() -> askChip(folder));
                } else {
                    addFirmware(staged, candidate.chip);
                }
            } catch (IOException | RuntimeException error) {
                if (staged != null) store.abandon(staged);
                importFailed(error);
            }
        });
    }

    private void askChip(File staged) {
        new AlertDialog.Builder(this)
                .setTitle("Choose the package’s target chip")
                .setItems(new String[]{"ESP32", "ESP32-S3"}, (dialog, index) ->
                        worker.execute(() -> addFirmware(staged, FirmwarePackage.Chip.values()[index])))
                .setNegativeButton("Cancel", (dialog, which) -> abandonImport(staged))
                .setOnCancelListener(dialog -> abandonImport(staged))
                .show();
    }

    private void abandonImport(File staged) {
        worker.execute(() -> {
            store.abandon(staged);
            post(() -> {
                importing = false;
                flashStatus.setText("Import canceled");
                render();
            });
        });
    }

    private void addFirmware(File folder, FirmwarePackage.Chip chip) {
        try {
            FirmwareStore.Library saved = store.add(folder, chip);
            post(() -> {
                showLibrary(saved, saved.packages.size() == 1 ? "Firmware copied to this app"
                        : "Firmware added to library");
            });
        } catch (IOException | RuntimeException error) {
            store.abandon(folder);
            importFailed(error);
        }
    }

    private void openFirmwareCard() {
        if (busy() || pickingFolder) return;
        if (library == null || library.packages.isEmpty()) {
            chooseFirmwareSource();
            return;
        }
        selectingFirmware = true;
        render();
        FirmwareStore.Library current = library;
        String[] choices = new String[current.packages.size()];
        for (int i = 0; i < choices.length; i++) {
            FirmwarePackage item = current.packages.get(i).firmware;
            choices[i] = item.name + (item.version.isEmpty() ? "" : " " + item.version) + " · " + item.chip.label
                    + "\n" + item.folderName;
        }
        LinearLayout heading = column();
        heading.setPadding(dp(24), dp(18), dp(24), dp(10));
        heading.addView(label("Firmware library", 20, INK, true));
        add(heading, label("Tap to select. Press and hold to remove.", 14, MUTED, false), 6);
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setCustomTitle(heading)
                .setSingleChoiceItems(choices, current.packages.indexOf(current.selected), (selection, index) -> {
                    FirmwareStore.Saved chosen = current.packages.get(index);
                    if (chosen == current.selected) {
                        selection.dismiss();
                        return;
                    }
                    importing = true;
                    autoFlash.setChecked(false);
                    selection.dismiss();
                    worker.execute(() -> {
                        try {
                            FirmwareStore.Library saved = store.select(current, chosen);
                            post(() -> showLibrary(saved, "Firmware selected. Enable Auto-flash when ready."));
                        } catch (IOException | RuntimeException error) {
                            firmwareOperationFailed("Could not select firmware.", error);
                        }
                    });
                })
                .setPositiveButton("Add firmware", null)
                .create();
        dialog.setOnDismissListener(ignored -> {
            selectingFirmware = false;
            refreshUsb();
        });
        dialog.show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            dialog.setOnDismissListener(null);
            selectingFirmware = false;
            dialog.dismiss();
            chooseFirmwareSource();
        });
        dialog.getListView().setOnItemLongClickListener((list, row, index, id) -> {
            confirmRemove(dialog, current, current.packages.get(index));
            return true;
        });
    }

    private void confirmRemove(AlertDialog libraryDialog, FirmwareStore.Library current, FirmwareStore.Saved saved) {
        String name = saved.firmware.name;
        if (!saved.firmware.version.isEmpty()) name += " " + saved.firmware.version;
        new AlertDialog.Builder(this)
                .setTitle("Remove firmware?")
                .setMessage("Remove " + name + " from this app’s firmware library?")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Remove", (confirmation, which) -> {
                    importing = true;
                    boolean removingSelected = current.selected == saved;
                    if (removingSelected) autoFlash.setChecked(false);
                    libraryDialog.dismiss();
                    worker.execute(() -> {
                        try {
                            FirmwareStore.Library updated = store.remove(current, saved);
                            post(() -> {
                                if (removingSelected) {
                                    showLibrary(updated, updated.packages.isEmpty() ? "Firmware removed"
                                            : "Firmware removed. Choose a package before flashing.");
                                } else {
                                    library = updated;
                                    importing = false;
                                    flashStatus.setText("Firmware removed");
                                    refreshUsb();
                                }
                            });
                        } catch (IOException | RuntimeException error) {
                            firmwareOperationFailed("Could not remove firmware.", error);
                        }
                    });
                })
                .show();
    }

    private void showLibrary(FirmwareStore.Library saved, String status) {
        library = saved;
        firmware = saved.active();
        importing = false;
        manualBoot = false;
        retryDevice = null;
        needsRetryAfterReconnect = false;
        flashStatus.setText(status);
        progress.setProgress(0);
        render();
    }

    private void importFailed(Exception error) {
        firmwareOperationFailed("Import failed.", error);
    }

    private void firmwareOperationFailed(String message, Exception error) {
        post(() -> {
            importing = false;
            flashStatus.setText(message + " " + errorMessage(error));
            refreshUsb();
        });
    }

    private void detached(UsbDevice device) {
        consumed.remove(device.getDeviceName());
        if (device.getDeviceName().equals(observedDevice)) observedDevice = null;
        if (flash != null && device.equals(flash.device) && !flash.resetting) flash.disconnected = true;
        if (monitor != null && device.equals(monitor.device)) stopMonitor("USB disconnected");
        if (request != null && device.equals(request.driver.getDevice())) {
            setRequestStatus(request.monitor, "USB disconnected before permission was granted.");
            request = null;
        }
    }

    private void refreshUsb() {
        refreshUsb(ports.attached());
    }

    private void refreshUsb(List<UsbSerialDriver> detected) {
        if (destroyed) return;
        attached = detected;
        String single = attached.size() == 1 ? attached.get(0).getDevice().getDeviceName() : null;
        if (!TextUtils.equals(observedDevice, single)) {
            observedDevice = single;
            observedAt = SystemClock.elapsedRealtime();
            if (single != null) main.postDelayed(() -> refreshUsb(), USB_SETTLE_MS + 50);
        }
        Set<String> present = new HashSet<>();
        for (UsbSerialDriver driver : attached) present.add(driver.getDevice().getDeviceName());
        consumed.retainAll(present);
        if (flash != null && !flash.resetting && !ports.isAttached(flash.device)) flash.disconnected = true;
        if (monitor != null && !ports.isAttached(monitor.device)) stopMonitor("USB disconnected");
        if (request != null && !ports.isAttached(request.driver.getDevice())) detached(request.driver.getDevice());

        continueRequest();
        resumeNativeFlash();
        render();
        if (!resumed || !autoFlash.isChecked() || showMonitor || !canFlash() || needsRetryAfterReconnect) return;
        UsbSerialDriver driver = attached.get(0);
        if (SystemClock.elapsedRealtime() - observedAt < USB_SETTLE_MS) return;
        if (!consumed.contains(driver.getDevice().getDeviceName())) beginRequest(driver, false, true);
    }

    private static String usbSerial(UsbDevice device) {
        try {
            return device.getSerialNumber();
        } catch (SecurityException unavailable) {
            return null;
        }
    }

    private void beginRequest(UsbSerialDriver driver, boolean forMonitor, boolean automatic) {
        UsbDevice device = driver.getDevice();
        if (!forMonitor && flash == null) consumed.add(device.getDeviceName());
        request = new UsbRequest(driver, forMonitor, automatic, ++requestId);
        if (usb.hasPermission(device)) {
            continueRequest();
        } else {
            Intent result = new Intent(USB_PERMISSION).setPackage(getPackageName())
                    .setData(Uri.parse("devicebreeder://permission/" + request.id));
            PendingIntent callback = PendingIntent.getBroadcast(this, request.id, result,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT);
            setRequestStatus(forMonitor, "Waiting for Android USB permission…");
            try {
                usb.requestPermission(device, callback);
            } catch (RuntimeException error) {
                request = null;
                setRequestStatus(forMonitor, errorMessage(error));
            }
        }
        render();
    }

    private void continueRequest() {
        if (request == null || !resumed || !usb.hasPermission(request.driver.getDevice())) return;
        UsbRequest pending = request;
        request = null;
        if (flash != null && flash.reconnecting) return;
        if (!ports.isAttached(pending.driver.getDevice())) return;
        if (attached.size() != 1) {
            if (pending.automatic) consumed.remove(pending.driver.getDevice().getDeviceName());
            setRequestStatus(pending.monitor, "Leave one supported board connected.");
            return;
        }
        if (pending.monitor && showMonitor) {
            startMonitor(pending.driver);
        } else if (!pending.monitor && !showMonitor && (!pending.automatic || autoFlash.isChecked())) {
            UsbDevice device = pending.driver.getDevice();
            // Some phones hide the native serial after the board restarts. Avoid booting it
            // straight back into download mode when this could be our own reset.
            if (pending.automatic && observedAt < nativeResetUntil && UsbPorts.isNative(device)
                    && FlashHistory.macKey(usbSerial(device)) == null) {
                flashStatus.setText("USB restarted without a MAC after verification. For a new board, tap Flash once.");
                return;
            }
            startFlash(pending.driver);
        }
    }

    private void resumeNativeFlash() {
        FlashJob job = flash;
        if (job == null || !job.reconnecting || !resumed || attached.size() != 1) return;
        UsbSerialDriver driver = attached.get(0);
        UsbDevice device = driver.getDevice();
        // Android can reuse a USB path after the board resets. Match the serial instead.
        if (!UsbPorts.isNative(device) || SystemClock.elapsedRealtime() - observedAt < USB_SETTLE_MS) return;
        if (!usb.hasPermission(device)) {
            if (request == null && !device.getDeviceName().equals(job.reconnectPermissionDevice)) {
                job.reconnectPermissionDevice = device.getDeviceName();
                beginRequest(driver, false, false);
            }
            return;
        }
        if (!BootloaderConnection.sameSerial(job.serial, usbSerial(device))) return;
        job.reconnecting = false;
        job.disconnected = false;
        job.device = device;
        consumed.add(device.getDeviceName());
        runFlash(job, driver, true);
    }

    private void startFlash(UsbSerialDriver driver) {
        UsbDevice device = driver.getDevice();
        FlashJob job = new FlashJob(device, firmware);
        job.serial = usbSerial(device);
        boolean nativeUsb = UsbPorts.isNative(device);
        boolean useManualBoot = manualBoot && retryDevice != null
                && (device.equals(retryDevice) || (nativeUsb && UsbPorts.isNative(retryDevice)));
        stopMonitor("Monitor stopped");
        flash = job;
        needsRetryAfterReconnect = false;
        retryDevice = null;
        manualBoot = false;
        progress.setProgress(0);
        flashStatus.setText("Connecting to bootloader…");
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        render();
        runFlash(job, driver, useManualBoot);
    }

    private void runFlash(FlashJob job, UsbSerialDriver driver, boolean useManualBoot) {
        UsbDevice device = driver.getDevice();
        boolean nativeUsb = UsbPorts.isNative(device);
        worker.execute(() -> {
            String result;
            boolean verified = false;
            boolean bootHelp = false;
            try {
                result = flashIfUnlogged(job, driver, device, nativeUsb, useManualBoot);
                verified = true;
            } catch (AlreadyLogged ignored) {
                post(() -> finishSkipped(job));
                return;
            } catch (IOException | RuntimeException | LinkageError error) {
                result = errorMessage(error);
                if (job.connection.beforeIdentification() && error instanceof IOException
                        && !(error instanceof EspFlasher.BootloaderException)
                        && !(error instanceof NativeUsbReset.ControlTransferException)) {
                    result = "USB connection failed before chip detection. " + result + " Tap Retry.";
                }
                bootHelp = error instanceof EspFlasher.BootloaderException
                        || error instanceof NativeUsbReset.ControlTransferException
                        || (nativeUsb && !job.writing && job.downloadResetIssued
                            && (job.disconnected || !ports.isAttached(device)));
            }
            String message = result;
            boolean success = verified;
            boolean manual = bootHelp;
            if (!success && nativeUsb && job.connection.beforeIdentification() && !job.writing
                    && job.downloadResetIssued && !TextUtils.isEmpty(job.serial)
                    && !job.reconnectAttempted && (job.disconnected || !ports.isAttached(device))) {
                post(() -> waitForNativeFlash(job, message));
            } else {
                recordResult(job, message, success);
                post(() -> finishFlash(job, message, success, manual));
            }
        });
    }

    private String flashIfUnlogged(FlashJob job, UsbSerialDriver driver, UsbDevice device,
                                  boolean nativeUsb, boolean useManualBoot) throws IOException {
        if (nativeUsb) job.mac = FlashHistory.displayMac(job.serial);
        if (history.hasCompleted(job.mac)) throw new AlreadyLogged();
        return job.connection.connect(() -> job.disconnected || !ports.isAttached(device), reopen -> {
            UsbSerialDriver current = driver;
            if (reopen) {
                post(() -> flashStatus.setText("Reopening USB and retrying the bootloader…"));
                SystemClock.sleep(800);
                List<UsbSerialDriver> connected = ports.attached();
                if (job.disconnected || connected.size() != 1) {
                    throw new IOException("USB connection changed. Connect one board.");
                }
                current = connected.get(0);
                UsbDevice next = current.getDevice();
                if (!device.equals(next) || device.getVendorId() != next.getVendorId()
                        || device.getProductId() != next.getProductId() || !usb.hasPermission(next)
                        || (!TextUtils.isEmpty(job.serial)
                            && !BootloaderConnection.sameSerial(job.serial, usbSerial(next)))) {
                    throw new IOException("USB device or permission changed. Check the board.");
                }
            }
            return flashWithPort(job, current, useManualBoot || reopen);
        });
    }

    private String flashWithPort(FlashJob job, UsbSerialDriver driver, boolean useManualBoot) throws IOException {
        if (job.disconnected) throw new IOException("USB connection was interrupted.");
        try (UsbPorts.Link link = ports.open(driver, 115200)) {
            EspFlasher flasher = new EspFlasher(link, useManualBoot, job.reconnectAttempted, job.firmware,
                    // The receiver and poller signal disconnects. USB enumeration here would
                    // make a system service call for every byte of every bootloader reply.
                    () -> job.disconnected,
                    (message, percent) -> {
                        job.writing = true;
                        post(() -> {
                            flashStatus.setText(message);
                            progress.setProgress(percent);
                        });
                    }, (chip, mac) -> {
                        job.connection.identified();
                        if (job.disconnected || !ports.isAttached(job.device)) {
                            throw new IOException("USB disconnected during identification.");
                        }
                        job.chip = chip == 1 ? "ESP32" : chip == 4 ? "ESP32-S3" : "Unsupported ESP chip";
                        String detected = FlashHistory.macKey(mac);
                        if (detected != null) {
                            String descriptor = FlashHistory.macKey(job.mac);
                            if (descriptor != null && !descriptor.equals(detected)) {
                                throw new IOException("USB serial and bootloader MAC disagree. Check the connected board.");
                            }
                            job.mac = mac;
                        }
                        if (job.mac == null) throw new IOException("Could not identify the board's MAC address.");
                        if (history.hasCompleted(job.mac)) throw new AlreadyLogged();
                    }, () -> {
                        job.downloadResetIssued = true;
                        post(() -> flashStatus.setText("Entering ESP32-S3 download mode…"));
                    });
            return flasher.flash(() -> job.resetting = true);
        }
    }

    private void finishSkipped(FlashJob job) {
        flash = null;
        consumed.add(job.device.getDeviceName());
        retryDevice = null;
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        flashStatus.setText(FlashHistory.ALREADY_LOGGED);
        refreshUsb();
    }

    private void waitForNativeFlash(FlashJob job, String message) {
        job.reconnecting = true;
        job.reconnectAttempted = true;
        flashStatus.setText("Waiting for the ESP32-S3 bootloader to reconnect…");
        main.postDelayed(() -> {
            if (flash != job || !job.reconnecting) return;
            job.reconnecting = false;
            request = null;
            worker.execute(() -> {
                recordResult(job, message, false);
                post(() -> finishFlash(job, message, false, true));
            });
        }, 20_000);
        refreshUsb();
    }

    private void recordResult(FlashJob job, String message, boolean success) {
        String packageLabel = job.firmware.name;
        if (!job.firmware.version.isEmpty()) packageLabel += " " + job.firmware.version;
        try {
            history.save(new FlashHistory.Entry(System.currentTimeMillis(), job.mac, job.chip,
                    packageLabel, success, message));
            loadHistory();
        } catch (RuntimeException error) {
            showHistoryError(error);
        }
    }

    private void loadHistory() {
        try {
            List<FlashHistory.Entry> entries = history.recent();
            post(() -> renderHistory(entries));
        } catch (RuntimeException error) {
            showHistoryError(error);
        }
    }

    private void showHistoryError(RuntimeException error) {
        post(() -> {
            historyRows.removeAllViews();
            add(historyRows, label("Could not load or save flash history. " + errorMessage(error),
                    14, MUTED, false), 8);
        });
    }

    private void renderHistory(List<FlashHistory.Entry> entries) {
        hasHistory = !entries.isEmpty();
        clearHistory.setEnabled(hasHistory && !busy());
        historyRows.removeAllViews();
        if (entries.isEmpty()) {
            add(historyRows, label("No flash results yet", 14, MUTED, false), 8);
            return;
        }
        DateFormat dates = DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT);
        for (FlashHistory.Entry entry : entries) {
            String result = entry.completed ? "Completed" : "Failed";
            add(historyRows, label(result + " · " + entry.chip, 15,
                    entry.completed ? ACCENT : Color.rgb(156, 44, 36), true), 12);
            String mac = entry.mac == null ? "MAC unavailable" : entry.mac;
            add(historyRows, label(mac + "\n" + entry.firmware + " · " + dates.format(new Date(entry.time)),
                    14, MUTED, false), 4);
            if (!entry.completed || !entry.detail.equals("Verified")) {
                add(historyRows, label(entry.detail, 14, INK, false), 4);
            }
        }
    }

    private void confirmClearHistory() {
        if (!hasHistory || busy() || pickingFolder) return;
        clearingHistory = true;
        render();
        AlertDialog prompt = new AlertDialog.Builder(this)
                .setTitle("Clear device logs?")
                .setMessage("Clearing the logs allows completed devices to be flashed again.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Clear logs", null)
                .create();
        prompt.setOnDismissListener(dialog -> {
            clearingHistory = false;
            refreshUsb();
        });
        prompt.show();
        prompt.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            prompt.setOnDismissListener(null);
            autoFlash.setChecked(false);
            prompt.dismiss();
            worker.execute(() -> {
                try {
                    history.clear();
                    post(() -> {
                        clearingHistory = false;
                        consumed.clear();
                        nativeResetUntil = 0;
                        needsRetryAfterReconnect = false;
                        retryDevice = null;
                        manualBoot = false;
                        renderHistory(Collections.emptyList());
                        progress.setProgress(0);
                        flashStatus.setText("Logs cleared. Tap Flash once or enable Auto-flash.");
                        refreshUsb();
                    });
                } catch (RuntimeException error) {
                    post(() -> {
                        clearingHistory = false;
                        flashStatus.setText("Could not clear logs. " + errorMessage(error));
                        render();
                    });
                }
            });
        });
    }

    private void finishFlash(FlashJob job, String message, boolean success, boolean bootHelp) {
        flash = null;
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (success) {
            if (job.resetting && UsbPorts.isNative(job.device)) {
                nativeResetUntil = SystemClock.elapsedRealtime() + 4000;
            }
            progress.setProgress(100);
            flashStatus.setText(message);
        } else if (job.disconnected || !ports.isAttached(job.device)) {
            needsRetryAfterReconnect = true;
            retryDevice = job.device;
            manualBoot = bootHelp;
            flashStatus.setText(bootHelp
                    ? "Hold BOOT, tap EN/RESET, release BOOT, then tap Retry."
                    : "USB interrupted. Reconnect the board and tap Retry.");
        } else {
            // An I/O error can arrive before Android broadcasts the detach.
            if (job.writing) needsRetryAfterReconnect = true;
            retryDevice = job.device;
            manualBoot = bootHelp;
            flashStatus.setText(message);
        }
        refreshUsb();
    }

    private void startMonitor(UsbSerialDriver driver) {
        MonitorSession session = new MonitorSession(driver.getDevice());
        monitor = session;
        int baudRate = (Integer) baud.getSelectedItem();
        monitorStatus.setText("Opening serial port…");
        render();
        worker.execute(() -> {
            try {
                if (session.stopped) return;
                session.port = ports.open(driver, baudRate).port;
                if (UsbPorts.isNative(session.device)) session.port.setDTR(true);
                post(() -> {
                    if (monitor == session) monitorStatus.setText("Connected · " + baudRate + " baud");
                });
                readMonitor(session);
            } catch (IOException | RuntimeException error) {
                monitorFailed(session, error);
            }
        });
    }

    private void readMonitor(MonitorSession session) {
        if (session.stopped) return;
        try {
            int count = session.port.read(session.input, 100);
            if (count > 0) {
                session.pending.put(session.input, 0, count).flip();
                session.decoder.decode(session.pending, session.output, false);
                session.pending.compact();
                session.output.flip();
                String received = session.output.toString();
                session.output.clear();
                if (!received.isEmpty()) post(() -> {
                    if (monitor == session) appendConsole(received);
                });
            }
        } catch (IOException | RuntimeException error) {
            monitorFailed(session, error);
            return;
        }
        worker.schedule(() -> readMonitor(session), 4, TimeUnit.MILLISECONDS);
    }

    private void monitorFailed(MonitorSession session, Exception error) {
        UsbPorts.close(session.port);
        post(() -> {
            if (monitor == session) stopMonitor(errorMessage(error));
        });
    }

    private void stopMonitor(String status) {
        if (monitor == null) return;
        MonitorSession old = monitor;
        monitor = null;
        old.stopped = true;
        monitorStatus.setText(status);
        worker.execute(() -> UsbPorts.close(old.port));
        render();
    }

    private void sendSerial() {
        MonitorSession session = monitor;
        String text = serialInput.getText().toString();
        if (session == null || text.isEmpty()) return;
        serialInput.setText("");
        byte[] bytes = (text + "\n").getBytes(StandardCharsets.UTF_8);
        worker.execute(() -> {
            if (session.stopped || session.port == null) return;
            try {
                session.port.write(bytes, 1500);
            } catch (IOException | RuntimeException error) {
                monitorFailed(session, error);
            }
        });
    }

    private void appendConsole(String received) {
        console.append(received);
        CharSequence current = console.getText();
        if (current.length() > CONSOLE_LIMIT) {
            console.setText(current.subSequence(current.length() - CONSOLE_LIMIT, current.length()));
        }
        consoleScroll.post(() -> consoleScroll.fullScroll(View.FOCUS_DOWN));
    }

    private void setRequestStatus(boolean forMonitor, String status) {
        (forMonitor ? monitorStatus : flashStatus).setText(status);
    }

    private boolean busy() {
        return flash != null || importing || selectingFirmware || clearingHistory || request != null || loading;
    }

    private boolean canFlash() {
        return !busy() && !pickingFolder && firmware != null && attached.size() == 1;
    }

    private void render() {
        boolean hasPackages = library != null && !library.packages.isEmpty();
        display(packageName, firmware != null ? firmware.name : hasPackages ? "Select firmware" : "Add firmware");
        display(packageInfo, firmware == null ? (hasPackages ? "Choose a package from the library"
                : "Choose a firmware ZIP or folder")
                : firmware.chip.label + (firmware.version.isEmpty() ? "" : "  ·  " + firmware.version)
                + "  ·  " + firmware.parts.size() + (firmware.parts.size() == 1 ? " image" : " images")
                + "\nSaved on this phone");
        display(firmwareArrow, hasPackages ? "›" : "+");
        firmwareCard.setEnabled(!busy() && !pickingFolder);
        String cardDescription = "Firmware. " + packageName.getText() + ". " + packageInfo.getText()
                + (hasPackages ? ". Open firmware library." : ".");
        if (!TextUtils.equals(firmwareCard.getContentDescription(), cardDescription)) {
            firmwareCard.setContentDescription(cardDescription);
        }
        String connection = "Connect a board with a USB OTG data cable.";
        if (attached.size() > 1) {
            connection = "Multiple USB boards connected. Leave one connected.";
        } else if (attached.size() == 1) {
            connection = UsbPorts.isNative(attached.get(0).getDevice()) ? "Native USB Serial/JTAG connected"
                    : "USB-to-UART connected";
        }
        display(usbStatus, connection);
        clearHistory.setEnabled(hasHistory && !busy() && !pickingFolder);
        flashOnce.setEnabled(canFlash());
        display(flashOnce, needsRetryAfterReconnect || retryDevice != null ? "Retry" : "Flash once");
        autoFlash.setEnabled(firmware != null && !busy() && !pickingFolder);
        boolean canMonitor = !busy() && !pickingFolder && attached.size() == 1;
        monitorButton.setEnabled(monitor != null || canMonitor);
        display(monitorButton, monitor == null ? "Connect" : "Disconnect");
        sendButton.setEnabled(monitor != null);
        baud.setEnabled(monitor == null);
    }

    private static void display(TextView view, String text) {
        if (!TextUtils.equals(view.getText(), text)) view.setText(text);
    }

    private void post(Runnable work) {
        main.post(() -> {
            if (!destroyed) work.run();
        });
    }

    private static String errorMessage(Throwable error) {
        String message = error.getMessage();
        return message == null || message.trim().isEmpty() ? error.getClass().getSimpleName() : message;
    }

    private void showPage(boolean serial) {
        showMonitor = serial;
        flashPage.setVisibility(serial ? View.GONE : View.VISIBLE);
        monitorPage.setVisibility(serial ? View.VISIBLE : View.GONE);
        styleTab(flashTab, !serial);
        styleTab(monitorTab, serial);
        if (!serial) stopMonitor("Monitor stopped");
        refreshUsb();
    }

    private void buildUi() {
        LinearLayout root = column();
        root.setBackgroundColor(SURFACE);
        root.setPadding(dp(20), dp(14), dp(20), dp(12));
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets safe = insets.getInsets(WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                view.setPadding(dp(20) + safe.left, dp(14) + safe.top,
                        dp(20) + safe.right, dp(12) + safe.bottom);
            }
            return insets;
        });
        if (Build.VERSION.SDK_INT >= 35) getWindow().setDecorFitsSystemWindows(false);
        setContentView(root);

        TextView title = label("DeviceBreeder OTG", 26, INK, true);
        root.addView(title);
        LinearLayout tabs = row();
        flashTab = button("Flash", () -> showPage(false));
        monitorTab = button("Serial Monitor", () -> showPage(true));
        tabs.addView(flashTab, weighted());
        tabs.addView(monitorTab, weighted());
        add(root, tabs, 12);
        styleTab(flashTab, true);
        styleTab(monitorTab, false);

        ScrollView flashScroll = new ScrollView(this);
        flashScroll.setFillViewport(true);
        LinearLayout flashShell = column();
        flashPage = flashShell;
        flashPage.addView(flashScroll, new LinearLayout.LayoutParams(-1, 0, 1));
        root.addView(flashPage, new LinearLayout.LayoutParams(-1, 0, 1));
        LinearLayout body = column();
        flashScroll.addView(body);

        firmwareCard = card();
        firmwareCard.setFocusable(true);
        firmwareCard.setOnClickListener(view -> openFirmwareCard());
        android.util.TypedValue touchFeedback = new android.util.TypedValue();
        getTheme().resolveAttribute(android.R.attr.selectableItemBackground, touchFeedback, true);
        firmwareCard.setForeground(getDrawable(touchFeedback.resourceId));
        LinearLayout firmwareHeading = row();
        firmwareHeading.addView(label("Firmware", 14, ACCENT, true), weighted());
        firmwareArrow = label("", 24, ACCENT, false);
        firmwareArrow.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        firmwareHeading.addView(firmwareArrow);
        firmwareCard.addView(firmwareHeading);
        packageName = label("", 20, INK, true);
        add(firmwareCard, packageName, 6);
        packageInfo = label("", 14, MUTED, false);
        add(firmwareCard, packageInfo, 6);
        add(body, firmwareCard, 12);

        LinearLayout flashCard = card();
        flashCard.addView(label("USB connection", 14, ACCENT, true));
        usbStatus = label("", 15, MUTED, false);
        add(flashCard, usbStatus, 8);
        autoFlash = new Switch(this);
        autoFlash.setText("Auto-flash");
        autoFlash.setTextColor(INK);
        autoFlash.setTextSize(16);
        autoFlash.setMinHeight(dp(48));
        autoFlash.setOnCheckedChangeListener((button, enabled) -> {
            if (enabled) {
                needsRetryAfterReconnect = false;
                flashStatus.setText("Auto-flash ready. Plug in the next board.");
            }
            refreshUsb();
        });
        add(flashCard, autoFlash, 4);
        flashOnce = button("Flash once", () -> {
            if (canFlash()) beginRequest(attached.get(0), false, false);
        });
        add(flashCard, flashOnce, 4);
        progress = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progress.setMax(100);
        progress.setProgressTintList(ColorStateList.valueOf(ACCENT));
        add(flashCard, progress, 12);
        flashStatus = label("Waiting for firmware", 15, INK, false);
        flashStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        add(flashCard, flashStatus, 8);
        add(body, flashCard, 12);

        LinearLayout historyCard = card();
        LinearLayout historyHeading = row();
        historyHeading.addView(label("Device history", 14, ACCENT, true), weighted());
        clearHistory = button("Clear logs", this::confirmClearHistory);
        historyHeading.addView(clearHistory);
        historyCard.addView(historyHeading);
        historyRows = column();
        historyCard.addView(historyRows);
        renderHistory(Collections.emptyList());
        add(body, historyCard, 12);

        monitorPage = column();
        root.addView(monitorPage, new LinearLayout.LayoutParams(-1, 0, 1));
        monitorPage.setVisibility(View.GONE);
        LinearLayout monitorControls = row();
        baud = new Spinner(this);
        baud.setContentDescription("Serial baud rate");
        ArrayAdapter<Integer> speeds = new ArrayAdapter<>(this, android.R.layout.simple_spinner_dropdown_item, BAUD_RATES);
        baud.setAdapter(speeds);
        baud.setSelection(4);
        monitorControls.addView(baud, weighted());
        monitorButton = button("Connect", () -> {
            if (monitor != null) {
                stopMonitor("Disconnected");
            } else if (!busy() && attached.size() == 1) {
                beginRequest(attached.get(0), true, false);
            }
        });
        monitorControls.addView(monitorButton);
        monitorControls.addView(button("Clear", () -> console.setText("")));
        add(monitorPage, monitorControls, 10);
        monitorStatus = label("Connect a board to read serial output.", 14, MUTED, false);
        add(monitorPage, monitorStatus, 4);
        consoleScroll = new ScrollView(this);
        consoleScroll.setFillViewport(true);
        consoleScroll.setBackground(background(Color.rgb(17, 33, 29), Color.TRANSPARENT, 12));
        console = label("", 13, Color.rgb(222, 245, 233), false);
        console.setTypeface(Typeface.MONOSPACE);
        console.setPadding(dp(12), dp(12), dp(12), dp(12));
        console.setTextIsSelectable(true);
        consoleScroll.addView(console);
        LinearLayout.LayoutParams consoleLayout = new LinearLayout.LayoutParams(-1, 0, 1);
        consoleLayout.topMargin = dp(10);
        monitorPage.addView(consoleScroll, consoleLayout);
        LinearLayout inputRow = row();
        serialInput = new EditText(this);
        serialInput.setSingleLine(true);
        serialInput.setHint("Text to send");
        inputRow.addView(serialInput, weighted());
        sendButton = button("Send", this::sendSerial);
        inputRow.addView(sendButton);
        add(monitorPage, inputRow, 6);
        render();
    }

    private void styleTab(Button tab, boolean active) {
        tab.setBackgroundTintList(ColorStateList.valueOf(active ? ACCENT : Color.WHITE));
        tab.setTextColor(active ? Color.WHITE : INK);
        tab.setSelected(active);
    }

    private LinearLayout card() {
        LinearLayout card = column();
        card.setPadding(dp(16), dp(14), dp(16), dp(14));
        card.setBackground(background(Color.WHITE, STROKE, 14));
        return card;
    }

    private GradientDrawable background(int color, int stroke, int radius) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(color);
        drawable.setCornerRadius(dp(radius));
        drawable.setStroke(dp(1), stroke);
        return drawable;
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }

    private LinearLayout row() {
        LinearLayout layout = new LinearLayout(this);
        layout.setGravity(Gravity.CENTER_VERTICAL);
        return layout;
    }

    private void add(LinearLayout parent, View view, int top) {
        LinearLayout.LayoutParams layout = new LinearLayout.LayoutParams(-1, -2);
        layout.topMargin = dp(top);
        parent.addView(view, layout);
    }

    private LinearLayout.LayoutParams weighted() {
        return new LinearLayout.LayoutParams(0, -2, 1);
    }

    private Button button(String text, Runnable action) {
        Button button = new Button(this);
        button.setAllCaps(false);
        button.setText(text);
        button.setOnClickListener(view -> action.run());
        return button;
    }

    private TextView label(String text, int size, int color, boolean bold) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(size);
        view.setTextColor(color);
        if (bold) view.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        return view;
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
