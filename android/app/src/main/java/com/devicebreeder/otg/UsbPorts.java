package com.devicebreeder.otg;

import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;

import com.hoho.android.usbserial.driver.CdcAcmSerialDriver;
import com.hoho.android.usbserial.driver.Ch34xSerialDriver;
import com.hoho.android.usbserial.driver.Cp21xxSerialDriver;
import com.hoho.android.usbserial.driver.FtdiSerialDriver;
import com.hoho.android.usbserial.driver.UsbSerialDriver;
import com.hoho.android.usbserial.driver.UsbSerialPort;
import com.hoho.android.usbserial.driver.UsbSerialProber;

import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

final class UsbPorts {
    static final class Link implements AutoCloseable {
        final UsbSerialPort port;
        final NativeUsbReset.ControlLines nativeLines;

        Link(UsbSerialPort port, NativeUsbReset.ControlLines nativeLines) {
            this.port = port;
            this.nativeLines = nativeLines;
        }

        @Override public void close() {
            UsbPorts.close(port);
        }
    }

    private final UsbManager usb;

    UsbPorts(UsbManager usb) {
        this.usb = usb;
    }

    static boolean isNative(UsbDevice device) {
        return device.getVendorId() == 0x303a && device.getProductId() == 0x1001;
    }

    List<UsbSerialDriver> attached() {
        List<UsbSerialDriver> drivers = new ArrayList<>();
        for (UsbDevice device : usb.getDeviceList().values()) {
            if (isNative(device)) {
                drivers.add(new CdcAcmSerialDriver(device));
                continue;
            }
            UsbSerialDriver driver = UsbSerialProber.getDefaultProber().probeDevice(device);
            if (driver instanceof Cp21xxSerialDriver || driver instanceof Ch34xSerialDriver
                    || driver instanceof FtdiSerialDriver) {
                drivers.add(driver);
            }
        }
        return drivers;
    }

    boolean isAttached(UsbDevice device) {
        return device.equals(usb.getDeviceList().get(device.getDeviceName()));
    }

    Link open(UsbSerialDriver driver, int baud) throws IOException {
        if (driver.getPorts().isEmpty()) throw new IOException("The USB device has no serial port.");
        UsbDeviceConnection connection = usb.openDevice(driver.getDevice());
        if (connection == null) throw new IOException("Android could not open the USB device.");
        UsbSerialPort port = driver.getPorts().get(0);
        try {
            port.open(connection);
            port.setParameters(baud, 8, UsbSerialPort.STOPBITS_1, UsbSerialPort.PARITY_NONE);
            NativeUsbReset.ControlLines nativeLines = isNative(driver.getDevice())
                    ? nativeControlLines(driver.getDevice(), connection) : null;
            return new Link(port, nativeLines);
        } catch (IOException | RuntimeException error) {
            close(port);
            connection.close();
            throw error;
        }
    }

    private static NativeUsbReset.ControlLines nativeControlLines(UsbDevice device,
            UsbDeviceConnection connection) throws IOException {
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface intf = device.getInterface(i);
            if (intf.getInterfaceClass() != UsbConstants.USB_CLASS_COMM
                    || intf.getInterfaceSubclass() != CdcAcmSerialDriver.USB_SUBCLASS_ACM) continue;
            int controlIndex = intf.getId();
            return state -> {
                // Class/interface request SET_CONTROL_LINE_STATE, with DTR and RTS in wValue.
                if (connection.controlTransfer(0x21, 0x22, state, controlIndex, null, 0, 800) != 0) {
                    throw new NativeUsbReset.ControlTransferException();
                }
            };
        }
        throw new IOException("ESP32-S3 USB Serial/JTAG control interface is missing.");
    }

    static void close(UsbSerialPort port) {
        if (port == null) return;
        try {
            if (port.isOpen()) port.close();
        } catch (IOException ignored) {
            // USB may already have gone away.
        }
    }
}
