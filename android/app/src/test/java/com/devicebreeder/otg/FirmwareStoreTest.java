package com.devicebreeder.otg;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import static org.junit.Assert.*;

public class FirmwareStoreTest {
    @Rule public TemporaryFolder storage = new TemporaryFolder();

    @Test public void freshStorageIsEmptyAndCommittedCopySurvivesRestart() throws Exception {
        File files = storage.newFolder("files");
        File original = storage.newFolder("Original");
        File sourceImage = image(original, "images/app.bin", 9);
        FirmwareStore store = new FirmwareStore(files);
        assertNull(store.active());

        File folder = store.stage(original.getName());
        File savedImage = new File(folder, "images/app.bin");
        Files.createDirectories(savedImage.getParentFile().toPath());
        Files.copy(sourceImage.toPath(), savedImage.toPath());
        byte[] expected = Files.readAllBytes(sourceImage.toPath());
        manifest(folder, "{\"name\":\"First\",\"images\":[{\"file\":\"images/app.bin\",\"address\":\"0x10000\"}]}");
        store.add(folder, null);
        Files.delete(sourceImage.toPath());

        FirmwarePackage saved = new FirmwareStore(files).active();
        assertEquals("First", saved.name);
        assertEquals(FirmwarePackage.Chip.ESP32S3, saved.chip);
        assertTrue(saved.parts.get(0).file.getPath().endsWith("/Original/images/app.bin"));
        assertArrayEquals(expected, Files.readAllBytes(saved.parts.get(0).file.toPath()));
    }

    @Test public void invalidReplacementPreservesPreviousPackage() throws Exception {
        File files = storage.newFolder("files");
        FirmwareStore store = new FirmwareStore(files);
        File first = store.stage("first");
        image(first, "app.bin", 0);
        manifest(first, "{\"chip\":\"esp32\",\"parts\":{\"65536\":\"app.bin\"}}");
        store.add(first, null);

        File replacement = store.stage("replacement");
        manifest(replacement, "{\"chip\":\"esp32s3\",\"parts\":[[0,\"missing.bin\"]]}");
        assertThrows(IOException.class, () -> store.add(replacement, null));
        store.abandon(replacement);

        FirmwarePackage saved = new FirmwareStore(files).active();
        assertEquals("first", saved.name);
        assertEquals(FirmwarePackage.Chip.ESP32, saved.chip);
        assertTrue(saved.parts.get(0).file.isFile());
    }

    @Test public void importsRootAndWrappedZipsAndRejectsTraversalWithoutChangingLibrary() throws Exception {
        File files = storage.newFolder("files");
        FirmwareStore store = new FirmwareStore(files);
        for (String prefix : new String[]{"", "wrapper/"}) {
            try (ByteArrayInputStream zip = firmwareZip(prefix, false)) {
                store.add(ZipFirmwareImport.copyTo(store, zip, "download.ZIP"), null);
            }
        }
        try (ByteArrayInputStream zip = firmwareZip("", true)) {
            assertThrows(IOException.class, () -> ZipFirmwareImport.copyTo(store, zip, "bad.zip"));
        }
        FirmwareStore.Library saved = new FirmwareStore(files).library();
        assertEquals(2, saved.packages.size());
        assertEquals("download", saved.active().folderName);
        assertEquals("wrapper", saved.packages.get(0).firmware.folderName);
        assertTrue(saved.active().parts.get(0).file.getPath().endsWith("/download/images/app.bin"));
        assertEquals(32L, saved.active().parts.get(0).file.length());
        String[] staged = new File(files, "firmware").list((dir, name) -> name.startsWith(".import-"));
        assertNotNull(staged);
        assertEquals(0, staged.length);
    }

    private static ByteArrayInputStream firmwareZip(String prefix, boolean unsafePath) throws IOException {
        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
        try (ZipOutputStream zip = new ZipOutputStream(buffer)) {
            zip.putNextEntry(new ZipEntry(prefix + FirmwarePackage.MANIFEST));
            zip.write("{\"chip\":\"esp32s3\",\"parts\":[[65536,\"images/app.bin\"]]}"
                    .getBytes(StandardCharsets.UTF_8));
            zip.closeEntry();
            zip.putNextEntry(new ZipEntry(prefix + (unsafePath ? "../escape.bin" : "images/app.bin")));
            byte[] image = new byte[32];
            image[0] = (byte) 0xe9;
            image[1] = 1;
            image[12] = 9;
            zip.write(image);
            zip.closeEntry();
        }
        return new ByteArrayInputStream(buffer.toByteArray());
    }

    @Test public void retainsLegacyPackageAndRemembersExplicitSelectionAcrossRestarts() throws Exception {
        File files = storage.newFolder("files");
        File firmwareRoot = new File(files, "firmware");
        String legacyId = "package-12345678-1234-1234-1234-123456789abc";
        File first = new File(new File(firmwareRoot, legacyId), "older");
        image(first, "app.bin", 0);
        manifest(first, "{\"parts\":[[65536,\"app.bin\"]]}");
        Files.write(new File(firmwareRoot, "active").toPath(),
                (legacyId + "\nESP32\n").getBytes(StandardCharsets.UTF_8));
        FirmwareStore store = new FirmwareStore(files);
        assertEquals("older", store.library().active().name);

        File next = store.stage("newer");
        image(next, "app.bin", 9);
        manifest(next, "{\"parts\":[[65536,\"app.bin\"]]}");
        FirmwareStore.Library library = store.add(next, null);
        assertEquals(2, library.packages.size());
        assertEquals("older", library.active().name);
        store.select(library, library.packages.get(0));

        FirmwareStore.Library afterRestart = new FirmwareStore(files).library();
        assertEquals("newer", afterRestart.active().name);
        assertEquals(2, afterRestart.packages.size());
        assertTrue(new File(first, "app.bin").isFile());
    }

    @Test public void detectsChipAndCapacityMismatchBeforeWrite() throws Exception {
        File folder = storage.newFolder("s3");
        image(folder, "app.bin", 9);
        manifest(folder, "{\"chip\":\"ESP32-S3 (QFN56)\",\"flashSize\":\"8MB\","
                + "\"segments\":[{\"offset\":65536,\"path\":\"app.bin\"}]}");
        FirmwarePackage firmware = FirmwarePackage.read(folder, null);
        assertEquals(FirmwarePackage.Chip.ESP32S3, firmware.chip);
        assertThrows(IOException.class, () -> firmware.checkTarget(1, 8 * 1024 * 1024));
        assertThrows(IOException.class, () -> firmware.checkTarget(4, 4 * 1024 * 1024));
        firmware.checkTarget(4, 8 * 1024 * 1024);
    }

    @Test public void removesOnlyTheChosenCopyAndKeepsTheLibraryUsableAcrossRestarts() throws Exception {
        File files = storage.newFolder("files");
        FirmwareStore store = new FirmwareStore(files);
        File first = store.stage("first");
        image(first, "app.bin", 0);
        manifest(first, "{\"parts\":[[65536,\"app.bin\"]]}");
        store.add(first, null);
        File second = store.stage("second");
        image(second, "app.bin", 9);
        manifest(second, "{\"parts\":[[65536,\"app.bin\"]]}");
        FirmwareStore.Library library = store.add(second, null);
        FirmwareStore.Saved firstSaved = library.selected;
        FirmwareStore.Saved secondSaved = library.packages.get(0);

        store.remove(library, firstSaved);
        assertFalse(firstSaved.firmware.parts.get(0).file.exists());
        assertTrue(secondSaved.firmware.parts.get(0).file.isFile());
        FirmwareStore.Library remaining = new FirmwareStore(files).library();
        assertNull(remaining.selected);
        assertEquals(1, remaining.packages.size());
        remaining = store.select(remaining, remaining.packages.get(0));
        store.remove(remaining, remaining.selected);

        FirmwareStore.Library empty = new FirmwareStore(files).library();
        assertTrue(empty.packages.isEmpty());
        assertNull(empty.active());
    }

    @Test public void rejectsTraversalUnsafeOptionsAndSharedEraseSectors() throws Exception {
        File folder = storage.newFolder("bad");
        image(folder, "a.bin", 9);
        image(folder, "b.bin", 9);
        manifest(folder, "{\"parts\":[[0,\"../escape.bin\"]]}");
        assertThrows(IOException.class, () -> FirmwarePackage.read(folder, null));
        manifest(folder, "{\"parts\":[[0,\"a.bin\"],[256,\"b.bin\"]]}");
        assertThrows(IOException.class, () -> FirmwarePackage.read(folder, null));
        manifest(folder, "{\"erase_all\":true,\"parts\":[[0,\"a.bin\"]]}");
        assertThrows(IOException.class, () -> FirmwarePackage.read(folder, null));
    }

    @Test public void mergedImageTakesPrecedenceOverIndividualParts() throws Exception {
        File folder = storage.newFolder("merged");
        image(folder, "merged.bin", 9);
        manifest(folder, "{\"merged_file\":{\"address\":0,\"file\":\"merged.bin\"},"
                + "\"parts\":[[0,\"missing.bin\"]]}");
        FirmwarePackage firmware = FirmwarePackage.read(folder, null);
        assertEquals(FirmwarePackage.Chip.ESP32S3, firmware.chip);
        assertEquals(1, firmware.parts.size());
        assertEquals("merged.bin", firmware.parts.get(0).file.getName());
    }

    private static File image(File root, String relative, int chip) throws IOException {
        File target = new File(root, relative);
        Files.createDirectories(target.getParentFile().toPath());
        byte[] header = new byte[32];
        header[0] = (byte) 0xe9;
        header[1] = 1;
        header[12] = (byte) chip;
        Files.write(target.toPath(), header);
        return target;
    }

    private static void manifest(File root, String contents) throws IOException {
        Files.write(new File(root, FirmwarePackage.MANIFEST).toPath(), contents.getBytes(StandardCharsets.UTF_8));
    }
}
