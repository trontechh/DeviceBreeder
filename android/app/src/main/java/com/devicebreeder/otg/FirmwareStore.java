package com.devicebreeder.otg;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.UUID;

final class FirmwareStore {
    static final class Saved {
        final String id;
        final FirmwarePackage firmware;

        Saved(String id, FirmwarePackage firmware) {
            this.id = id;
            this.firmware = firmware;
        }
    }

    static final class Library {
        final List<Saved> packages;
        final Saved selected;

        Library(List<Saved> packages, Saved selected) {
            this.packages = Collections.unmodifiableList(packages);
            this.selected = selected;
        }

        FirmwarePackage active() {
            return selected == null ? null : selected.firmware;
        }
    }

    private final File root;
    private final File catalog;

    FirmwareStore(File filesDir) {
        root = new File(filesDir, "firmware");
        catalog = new File(root, "library");
    }

    FirmwarePackage active() throws IOException {
        return library().active();
    }

    Library library() throws IOException {
        if (!catalog.exists()) {
            File legacy = new File(root, "active");
            if (!legacy.exists()) return new Library(new ArrayList<>(), null);
            List<String> record = Files.readAllLines(legacy.toPath(), StandardCharsets.UTF_8);
            if (record.size() != 2) throw new IOException("Invalid saved firmware selection.");
            Saved saved = open(record.get(0), record.get(1));
            return new Library(new ArrayList<>(Collections.singletonList(saved)), saved);
        }

        List<String> record = Files.readAllLines(catalog.toPath(), StandardCharsets.UTF_8);
        if (record.isEmpty()) throw new IOException("Invalid firmware library.");
        String selectedId = record.get(0);
        List<Saved> packages = new ArrayList<>();
        Saved selected = null;
        for (int index = 1; index < record.size(); index++) {
            String[] fields = record.get(index).split(" ", 2);
            if (fields.length != 2) throw new IOException("Invalid saved firmware entry.");
            Saved saved = open(fields[0], fields[1]);
            packages.add(saved);
            if (selectedId.equals(saved.id)) selected = saved;
        }
        if (selected == null && !selectedId.isEmpty()) throw new IOException("Invalid saved firmware selection.");
        return new Library(packages, selected);
    }

    private Saved open(String id, String target) throws IOException {
        if (!id.matches("package-[0-9a-f-]{36}")) throw new IOException("Invalid saved firmware folder.");
        File[] folders = new File(root, id).listFiles(File::isDirectory);
        if (folders == null || folders.length != 1) throw new IOException("The saved firmware folder is missing.");
        try {
            return new Saved(id, FirmwarePackage.read(folders[0], FirmwarePackage.Chip.valueOf(target)));
        } catch (IllegalArgumentException error) {
            throw new IOException("Invalid saved firmware chip.", error);
        }
    }

    File stage(String name) throws IOException {
        if (!validName(name)) throw new IOException("Invalid folder name.");
        Files.createDirectories(root.toPath());
        File staging = Files.createTempDirectory(root.toPath(), ".import-").toFile();
        try {
            return Files.createDirectory(new File(staging, name).toPath()).toFile();
        } catch (IOException failure) {
            discard(staging);
            throw failure;
        }
    }

    Library add(File stagedFolder, FirmwarePackage.Chip chip) throws IOException {
        FirmwarePackage validated = FirmwarePackage.read(stagedFolder, chip);
        if (validated.chip == null) throw new IOException("Choose the target chip.");
        Library existing = library();
        File generation = new File(root, "package-" + UUID.randomUUID());
        Files.move(stagedFolder.getParentFile().toPath(), generation.toPath(), StandardCopyOption.ATOMIC_MOVE);
        boolean committed = false;
        try {
            Saved saved = open(generation.getName(), validated.chip.name());
            List<Saved> packages = new ArrayList<>(existing.packages);
            packages.add(0, saved);
            Library updated = new Library(packages, existing.packages.isEmpty() ? saved : existing.selected);
            write(updated);
            committed = true;
            return updated;
        } finally {
            if (!committed) discard(generation);
        }
    }

    Library select(Library existing, Saved saved) throws IOException {
        if (!existing.packages.contains(saved)) throw new IOException("Firmware is no longer in the library.");
        Library selected = new Library(new ArrayList<>(existing.packages), saved);
        write(selected);
        return selected;
    }

    Library remove(Library existing, Saved saved) throws IOException {
        List<Saved> packages = new ArrayList<>(existing.packages);
        if (!packages.remove(saved)) throw new IOException("Firmware is no longer in the library.");
        Library updated = new Library(packages, existing.selected == saved ? null : existing.selected);
        write(updated);
        discard(new File(root, saved.id));
        return updated;
    }

    private void write(Library library) throws IOException {
        File next = File.createTempFile(".library-", ".tmp", root);
        try {
            StringBuilder record = new StringBuilder(library.selected == null ? "" : library.selected.id).append('\n');
            for (Saved saved : library.packages) {
                record.append(saved.id).append(' ').append(saved.firmware.chip.name()).append('\n');
            }
            try (FileOutputStream output = new FileOutputStream(next)) {
                output.write(record.toString().getBytes(StandardCharsets.UTF_8));
                output.getFD().sync();
            }
            Files.move(next.toPath(), catalog.toPath(), StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING);
        } finally {
            discard(next);
        }
    }

    void abandon(File stagedFolder) {
        discard(stagedFolder.getParentFile());
    }

    static boolean validName(String name) {
        return name != null && !name.isEmpty() && !name.equals(".") && !name.equals("..")
                && !name.contains("/") && !name.contains("\\") && !name.contains("\u0000");
    }

    private static void discard(File file) {
        File[] children = file.listFiles();
        if (children != null) {
            for (File child : children) discard(child);
        }
        if (file.exists()) file.delete();
    }
}
