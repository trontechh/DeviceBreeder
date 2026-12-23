package com.devicebreeder.otg;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Enumeration;
import java.util.Locale;
import java.util.zip.CRC32;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

final class ZipFirmwareImport {
    private static final long MAX_BYTES = 256L * 1024 * 1024;
    private static final int MAX_ENTRIES = 4096;

    private ZipFirmwareImport() {}

    static File copyTo(FirmwareStore store, InputStream input, String name) throws IOException {
        if (input == null) throw new IOException("Unable to open the selected ZIP.");
        File scratch = store.stage("archive");
        File staged = null;
        boolean complete = false;
        try {
            File archive = new File(scratch, "firmware.zip");
            byte[] buffer = new byte[64 * 1024];
            try (FileOutputStream output = new FileOutputStream(archive)) {
                copy(input, output, buffer, MAX_BYTES, null);
            }
            Path contents = Files.createDirectory(scratch.toPath().resolve("contents"));
            Path packageRoot = extract(archive, contents, buffer);
            String folder = packageRoot.equals(contents) ? archiveName(name) : packageRoot.getFileName().toString();
            staged = store.stage(folder);
            Files.move(packageRoot, staged.toPath(), StandardCopyOption.REPLACE_EXISTING);
            complete = true;
            return staged;
        } finally {
            store.abandon(scratch);
            if (!complete && staged != null) store.abandon(staged);
        }
    }

    private static Path extract(File archive, Path contents, byte[] buffer) throws IOException {
        Path packageRoot = null;
        long remaining = MAX_BYTES;
        try (ZipFile zip = new ZipFile(archive)) {
            if (zip.size() > MAX_ENTRIES) throw new IOException("The firmware ZIP contains too many entries.");
            Enumeration<? extends ZipEntry> entries = zip.entries();
            while (entries.hasMoreElements()) {
                ZipEntry entry = entries.nextElement();
                Path target = entryPath(contents, entry);
                if (entry.isDirectory()) {
                    if (entry.getSize() != 0) throw new IOException("Invalid directory in firmware ZIP.");
                    Files.createDirectories(target);
                    continue;
                }
                if (entry.getSize() > remaining) throw new IOException("The firmware ZIP exceeds 256 MiB.");
                Files.createDirectories(target.getParent());
                Files.createFile(target);
                CRC32 crc = new CRC32();
                try (InputStream input = zip.getInputStream(entry);
                     FileOutputStream output = new FileOutputStream(target.toFile())) {
                    long written = copy(input, output, buffer, remaining, crc);
                    if (written != entry.getSize() || crc.getValue() != entry.getCrc()) {
                        throw new IOException("The firmware ZIP contains a damaged file.");
                    }
                    remaining -= written;
                    output.getFD().sync();
                }
                if (FirmwarePackage.MANIFEST.equals(target.getFileName().toString())) {
                    if (packageRoot != null) throw new IOException("The ZIP contains more than one firmware package.");
                    packageRoot = target.getParent();
                }
            }
        }
        if (packageRoot == null) throw new IOException("Missing " + FirmwarePackage.MANIFEST + " in the ZIP.");
        return packageRoot;
    }

    private static Path entryPath(Path root, ZipEntry entry) throws IOException {
        String name = entry.getName();
        if (entry.isDirectory()) name = name.substring(0, name.length() - 1);
        String[] parts = name.split("/", -1);
        if (parts.length > 64) throw new IOException("The firmware ZIP is nested too deeply.");
        Path target = root;
        for (String part : parts) {
            if (!FirmwareStore.validName(part) || part.indexOf(':') >= 0) {
                throw new IOException("The firmware ZIP contains an invalid path.");
            }
            target = target.resolve(part);
        }
        return target;
    }

    private static long copy(InputStream input, FileOutputStream output, byte[] buffer, long limit, CRC32 crc)
            throws IOException {
        long written = 0;
        int count;
        while ((count = input.read(buffer)) != -1) {
            written += count;
            if (written > limit) throw new IOException("The firmware ZIP exceeds 256 MiB.");
            if (crc != null) crc.update(buffer, 0, count);
            output.write(buffer, 0, count);
        }
        return written;
    }

    private static String archiveName(String name) {
        if (name != null && name.toLowerCase(Locale.ROOT).endsWith(".zip")) {
            name = name.substring(0, name.length() - 4);
        }
        return FirmwareStore.validName(name) ? name : "firmware";
    }
}
