package com.devicebreeder.otg;

import android.os.SystemClock;

import com.hoho.android.usbserial.driver.SerialTimeoutException;
import com.hoho.android.usbserial.driver.UsbSerialPort;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Locale;
import java.util.function.BooleanSupplier;

final class EspFlasher {
    interface Progress {
        void update(String message, int percent);
    }

    interface Identity {
        void update(int chip, String mac) throws IOException;
    }

    static final class BootloaderException extends IOException {
        BootloaderException(String message) {
            super(message);
        }
    }

    static {
        System.loadLibrary("devicebreeder_flasher");
    }

    private final UsbSerialPort port;
    private final NativeUsbReset.ControlLines nativeLines;
    private final boolean manualBoot;
    private final boolean reconnected;
    private final FirmwarePackage firmware;
    private final BooleanSupplier disconnected;
    private final Progress progress;
    private final Identity identity;
    private final Runnable enteringDownloadMode;
    private boolean romIdentified;
    private boolean resetForConnection;
    private boolean enteredWithoutReset;
    private int nativeHoldMillis;
    private final byte[] input = new byte[4096];
    private int inputStart;
    private int inputEnd;
    private long sent;
    private long total;
    private int lastPercent = -1;

    EspFlasher(UsbPorts.Link link, boolean manualBoot, boolean reconnected, FirmwarePackage firmware,
               BooleanSupplier disconnected, Progress progress, Identity identity, Runnable enteringDownloadMode) {
        this.port = link.port;
        this.nativeLines = link.nativeLines;
        this.manualBoot = manualBoot;
        this.reconnected = reconnected;
        this.firmware = firmware;
        this.disconnected = disconnected;
        this.progress = progress;
        this.identity = identity;
        this.enteringDownloadMode = enteringDownloadMode;
    }

    String flash(Runnable beforeReset) throws IOException {
        int count = firmware.parts.size();
        byte[][] paths = new byte[count][];
        int[] addresses = new int[count];
        int[] sizes = new int[count];
        for (int i = 0; i < count; i++) {
            FirmwarePackage.Part part = firmware.parts.get(i);
            byte[] path = part.file.getAbsolutePath().getBytes(StandardCharsets.UTF_8);
            paths[i] = Arrays.copyOf(path, path.length + 1);
            addresses[i] = (int) part.address;
            sizes[i] = (int) part.size;
            total += part.size;
        }
        boolean nativeUsb = nativeLines != null;
        if (reconnected) {
            connectAndWrite(paths, addresses, sizes, 115200, false, 14);
        } else if (nativeUsb && firmware.resetBefore) {
            connectNative(paths, addresses, sizes);
        } else {
            connectAndWrite(paths, addresses, sizes, nativeUsb ? 115200 : firmware.baud,
                    !manualBoot && firmware.resetBefore, 10);
        }
        if (firmware.resetAfter && (!nativeUsb || !enteredWithoutReset || reconnected)) {
            beforeReset.run();
            try {
                if (nativeUsb) {
                    NativeUsbReset.bootFromFlash(nativeLines, SystemClock::sleep);
                } else {
                    port.setDTR(false);
                    port.setRTS(true);
                    SystemClock.sleep(100);
                    port.setRTS(false);
                }
                return "Verified";
            } catch (IOException | RuntimeException error) {
                return "Verified. Tap EN/RESET to run.";
            }
        }
        return firmware.resetAfter ? "Verified. Tap EN/RESET to run." : "Verified. Board left in bootloader mode.";
    }

    private void connectNative(byte[][] paths, int[] addresses, int[] sizes) throws IOException {
        if (manualBoot) {
            try {
                connectAndWrite(paths, addresses, sizes, 115200, false, 3);
                return;
            } catch (BootloaderException | SerialTimeoutException error) {
                if (romIdentified) throw error;
                checkConnection();
            }
        }

        nativeHoldMillis = 100;
        try {
            connectAndWrite(paths, addresses, sizes, 115200, true, 10);
        } catch (BootloaderException | SerialTimeoutException | NativeUsbReset.ControlTransferException error) {
            if (romIdentified) throw error;
            checkConnection();
            nativeHoldMillis = 200;
            connectAndWrite(paths, addresses, sizes, 115200, true, 14);
        }
    }

    private void connectAndWrite(byte[][] paths, int[] addresses, int[] sizes, int baud, boolean reset, int trials)
            throws IOException {
        resetForConnection = reset;
        enteredWithoutReset = !reset;
        inputStart = inputEnd = 0;
        runLoader(paths, addresses, sizes, firmware.chip.loaderId, baud, trials);
    }

    private native void runLoader(byte[][] paths, int[] addresses, int[] sizes, int chip, int baud, int trials)
            throws IOException;

    private void enterBootloader() throws IOException {
        if (!resetForConnection) return;
        if (nativeLines != null) {
            NativeUsbReset.enter(nativeLines, SystemClock::sleep, enteringDownloadMode, nativeHoldMillis);
        } else {
            port.setDTR(false);
            port.setRTS(true);
            SystemClock.sleep(100);
            port.setDTR(true);
            port.setRTS(false);
            SystemClock.sleep(50);
            port.setDTR(false);
        }
    }

    private void detected(int chip, byte[] address) throws IOException {
        romIdentified = true;
        String mac = null;
        if (address != null) {
            mac = String.format(Locale.ROOT, "%02X:%02X:%02X:%02X:%02X:%02X",
                    address[0] & 255, address[1] & 255, address[2] & 255,
                    address[3] & 255, address[4] & 255, address[5] & 255);
        }
        identity.update(chip, mac);
    }

    private void setBaud(int baud) throws IOException {
        port.setParameters(baud, 8, UsbSerialPort.STOPBITS_1, UsbSerialPort.PARITY_NONE);
    }

    private boolean read(byte[] target, int length, int timeout) throws IOException {
        long deadline = SystemClock.elapsedRealtime() + timeout;
        int copied = 0;
        while (copied < length) {
            checkConnection();
            if (inputStart == inputEnd) {
                long remaining = deadline - SystemClock.elapsedRealtime();
                if (remaining <= 0) return false;
                inputEnd = port.read(input, (int) Math.min(remaining, 200));
                inputStart = 0;
                if (inputEnd == 0) continue;
            }
            int count = Math.min(length - copied, inputEnd - inputStart);
            System.arraycopy(input, inputStart, target, copied, count);
            inputStart += count;
            copied += count;
        }
        return true;
    }

    private void write(byte[] source, int length, int timeout) throws IOException {
        checkConnection();
        port.write(source, length, Math.max(1, timeout));
    }

    private void checkConnection() throws IOException {
        if (disconnected.getAsBoolean()) throw new IOException("USB connection was interrupted.");
    }

    private void checkTarget(int chip, long capacity) throws IOException {
        checkConnection();
        firmware.checkTarget(chip, capacity);
    }

    private void writing(int index, int bytes) throws IOException {
        checkConnection();
        sent += bytes;
        int percent = (int) (sent * 100 / total);
        if (bytes == 0 || lastPercent != percent) {
            lastPercent = percent;
            FirmwarePackage.Part part = firmware.parts.get(index);
            progress.update("Writing " + part.file.getName() + " at " + FirmwarePackage.hex(part.address), percent);
        }
    }

    private void verifying(int index) {
        progress.update("Verifying " + firmware.parts.get(index).file.getName(), lastPercent);
    }
}
