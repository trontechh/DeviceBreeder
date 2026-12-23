package com.devicebreeder.otg;

import android.os.SystemClock;

import androidx.test.platform.app.InstrumentationRegistry;

import com.hoho.android.usbserial.driver.UsbSerialPort;

import org.junit.Test;

import java.io.IOException;
import java.lang.reflect.Proxy;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import static org.junit.Assert.*;

public class BootloaderTransportTest {
    // Run the real JNI loader against a delayed ROM. Stop at the wrong-chip guard, before any erasure.
    @Test public void slowSyncIdentifiesS3AndRejectsEsp32Package() throws Exception {
        Path dir = Files.createTempDirectory(InstrumentationRegistry.getInstrumentation()
                .getTargetContext().getCacheDir().toPath(), "rom-test");
        Path manifest = dir.resolve(FirmwarePackage.MANIFEST);
        Path image = dir.resolve("test.bin");
        try {
            Files.write(manifest, "{\"chip\":\"esp32\",\"parts\":{\"0x1000\":\"test.bin\"}}".getBytes());
            Files.write(image, new byte[]{1});
            FirmwarePackage firmware = FirmwarePackage.read(dir.toFile(), null);
            FakeRom rom = new FakeRom();
            List<String> identities = new ArrayList<>();
            List<Integer> lines = new ArrayList<>();
            EspFlasher flasher = new EspFlasher(new UsbPorts.Link(rom.port(), lines::add),
                    false, false, firmware, () -> false, (message, percent) -> fail("Unexpected write"),
                    (chip, mac) -> identities.add(chip + " " + mac), () -> {});
            try {
                flasher.flash(() -> fail("Unexpected reboot"));
                fail("Wrong chip was accepted");
            } catch (IOException error) {
                assertTrue(error.toString(), error.getMessage().contains("Wrong chip"));
            }
            assertEquals(Arrays.asList("4 90:DA:72:00:00:01"), identities);
            assertEquals(Arrays.asList(0, 1, 3, 2, 0), lines);
            assertEquals(1, rom.syncs);
        } finally {
            Files.deleteIfExists(image);
            Files.deleteIfExists(manifest);
            Files.deleteIfExists(dir);
        }
    }

    private static final class FakeRom {
        int syncs;
        int command;
        int value;

        UsbSerialPort port() {
            return (UsbSerialPort) Proxy.newProxyInstance(UsbSerialPort.class.getClassLoader(),
                    new Class<?>[]{UsbSerialPort.class}, (proxy, method, args) -> {
                        byte[] data = (byte[]) args[0];
                        if (method.getName().equals("write")) {
                            int size = (int) args[1];
                            assertEquals(0xc0, data[0] & 255);
                            assertEquals(0xc0, data[size - 1] & 255);
                            command = data[2] & 255;
                            value = 0;
                            if (command == 8) {
                                syncs++;
                            } else if (command == 10) {
                                int address = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN).getInt(9);
                                if (address == 0x40001000) value = 9;
                                else if (address == 0x60007044) value = 0x72000001;
                                else if (address == 0x60007048) value = 0x90da;
                                else fail("Unexpected register " + address);
                            } else if (command != 0x14) {
                                fail("Unexpected command " + command);
                            }
                            return null;
                        }
                        assertEquals("read", method.getName());
                        if (command == 8) {
                            assertTrue((int) args[1] > 300);
                            SystemClock.sleep(300);
                        }
                        ByteBuffer reply = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
                        for (int i = 0; i < (command == 8 ? 8 : 1); i++) {
                            // Reject GET_SECURITY_INFO to exercise register-based detection.
                            reply.put((byte) 0xc0).put((byte) 1).put((byte) command).putShort((short) 2)
                                    .putInt(value).putShort((short) (command == 0x14 ? 1 : 0)).put((byte) 0xc0);
                        }
                        return reply.position();
                    });
        }
    }
}
