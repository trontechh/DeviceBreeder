package com.devicebreeder.otg;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;

final class FirmwarePackage {
    static final String MANIFEST = "devicebreeder-package.json";
    private static final String[] PART_KEYS = {"parts", "images", "flash_files", "flash_images", "segments"};
    private static final long MAX_FLASH = 64L * 1024 * 1024;

    enum Chip {
        ESP32(0, 1, "ESP32"),
        ESP32S3(9, 4, "ESP32-S3");

        final int imageId;
        final int loaderId;
        final String label;

        Chip(int imageId, int loaderId, String label) {
            this.imageId = imageId;
            this.loaderId = loaderId;
            this.label = label;
        }
    }

    static final class Part {
        final File file;
        final long address;
        final long size;
        final long endSector;
        final Chip imageChip;

        Part(File file, long address, boolean merged) throws IOException {
            this.file = file;
            this.address = address;
            size = file.length();
            if (size == 0 || size > MAX_FLASH || address + size > MAX_FLASH) {
                throw new IOException("Invalid size or flash address for " + file.getName() + ".");
            }
            endSector = (address + size + 4095) & ~4095L;
            try (RandomAccessFile input = new RandomAccessFile(file, "r")) {
                Chip chip = readImageChip(input, 0, file.getName());
                if (chip == null && merged && address == 0 && size >= 0x1000 + 24) {
                    input.seek(0);
                    if (input.read() == 0xff) {
                        chip = readImageChip(input, 0x1000, file.getName());
                    }
                }
                imageChip = chip;
            }
        }

        private static Chip readImageChip(RandomAccessFile input, long offset, String name) throws IOException {
            if (input.length() - offset < 24) return null;
            input.seek(offset);
            if (input.readUnsignedByte() != 0xe9) return null;
            int segments = input.readUnsignedByte();
            if (segments < 1 || segments > 16) return null;
            input.seek(offset + 12);
            int id = input.readUnsignedByte() | (input.readUnsignedByte() << 8);
            for (Chip chip : Chip.values()) {
                if (chip.imageId == id) return chip;
            }
            throw new IOException(name + " contains an unsupported ESP image (chip ID " + id + ").");
        }
    }

    final String name;
    final String folderName;
    final String version;
    final Chip chip;
    final int baud;
    final boolean resetBefore;
    final boolean resetAfter;
    final long declaredCapacity;
    final List<Part> parts;

    private FirmwarePackage(String name, String folderName, String version, Chip chip, int baud, boolean resetBefore,
                            boolean resetAfter, long declaredCapacity, List<Part> parts) {
        this.name = name;
        this.folderName = folderName;
        this.version = version;
        this.chip = chip;
        this.baud = baud;
        this.resetBefore = resetBefore;
        this.resetAfter = resetAfter;
        this.declaredCapacity = declaredCapacity;
        this.parts = parts;
    }

    static FirmwarePackage read(File directory, Chip selectedChip) throws IOException {
        File manifest = resolve(directory, MANIFEST);
        if (manifest.length() > 1024 * 1024) throw new IOException("Firmware manifest is too large.");
        try {
            JSONObject json = new JSONObject(new String(Files.readAllBytes(manifest.toPath()), StandardCharsets.UTF_8));
            validateOptions(json);
            List<Part> parts = new ArrayList<>();
            Object merged = first(json, "merged_file", "merged");
            if (merged != null) {
                if (!(merged instanceof JSONObject)) throw new IOException("Invalid merged firmware entry.");
                parts.add(readPart(directory, merged, true));
            } else {
                Object entries = first(json, PART_KEYS);
                if (entries instanceof JSONArray) {
                    JSONArray list = (JSONArray) entries;
                    for (int i = 0; i < list.length(); i++) parts.add(readPart(directory, list.get(i), false));
                } else if (entries instanceof JSONObject) {
                    JSONObject map = (JSONObject) entries;
                    Iterator<String> addresses = map.keys();
                    while (addresses.hasNext()) {
                        String address = addresses.next();
                        parts.add(new Part(resolve(directory, map.getString(address)), parseAddress(address), false));
                    }
                }
            }
            if (parts.isEmpty()) throw new IOException("The manifest needs at least one flash part.");
            parts.sort(Comparator.comparingLong(part -> part.address));
            Chip chip = readChip(first(json, "chip"));
            if (chip == null) chip = selectedChip;
            long previousEnd = 0;
            for (Part part : parts) {
                if ((part.address & ~4095L) < previousEnd) {
                    throw new IOException("Flash parts share an erase sector at " + hex(part.address) + ".");
                }
                previousEnd = part.endSector;
                if (part.imageChip != null) {
                    if (chip != null && chip != part.imageChip) {
                        throw new IOException("Image chip mismatch in " + part.file.getName() + ".");
                    }
                    chip = part.imageChip;
                }
            }
            Object size = first(json, "flashSize", "flash_size");
            long capacity = size == null ? 0 : parseCapacity(size);
            if (capacity > 0 && previousEnd > capacity) {
                throw new IOException("A flash part exceeds the package's declared flash size.");
            }
            Object baudValue = first(json, "baud_rate", "baud");
            int baud = baudValue == null ? 115200 : Integer.parseInt(baudValue.toString().trim());
            if (baud < 115200 || baud > 3000000) throw new IOException("Unsupported flash baud rate.");
            return new FirmwarePackage(json.optString("name", directory.getName()).trim(),
                    directory.getName(), json.optString("version", "").trim(), chip, baud,
                    resetOption(json, "before", "reset_before", "default-reset"),
                    resetOption(json, "after", "reset_after", "hard-reset"),
                    capacity, parts);
        } catch (JSONException | NumberFormatException error) {
            throw new IOException("Invalid firmware manifest.", error);
        }
    }

    void checkTarget(int detectedChip, long capacity) throws IOException {
        if (chip == null || detectedChip != chip.loaderId) {
            throw new IOException("Wrong chip. The package requires " + (chip == null ? "a selected chip" : chip.label) + ".");
        }
        if (capacity <= 0 || declaredCapacity > capacity || parts.get(parts.size() - 1).endSector > capacity) {
            throw new IOException("The package exceeds the board's detected flash capacity.");
        }
    }

    private static Part readPart(File directory, Object entry, boolean merged) throws IOException, JSONException {
        Object address;
        Object file;
        if (entry instanceof JSONObject) {
            JSONObject item = (JSONObject) entry;
            address = first(item, "address", "offset");
            file = first(item, "file", "path", "image");
        } else if (entry instanceof JSONArray && ((JSONArray) entry).length() == 2) {
            JSONArray pair = (JSONArray) entry;
            address = pair.get(0);
            file = pair.get(1);
        } else {
            throw new IOException("Invalid flash part in the manifest.");
        }
        if (address == null || !(file instanceof String)) throw new IOException("Each flash part needs an address and file.");
        return new Part(resolve(directory, (String) file), parseAddress(address), merged);
    }

    private static File resolve(File directory, String relative) throws IOException {
        if (relative.isEmpty() || relative.contains("\\") || relative.contains(":") || relative.startsWith("/")) {
            throw new IOException("Invalid package path " + relative);
        }
        for (String part : relative.split("/", -1)) {
            if (part.isEmpty() || part.equals(".") || part.equals("..")) {
                throw new IOException("Invalid package path " + relative);
            }
        }
        File file = new File(directory, relative).getCanonicalFile();
        if (!file.toPath().startsWith(directory.getCanonicalFile().toPath()) || !file.isFile()) {
            throw new IOException("Missing package file " + relative);
        }
        return file;
    }

    private static long parseAddress(Object address) throws IOException {
        String value = address.toString().trim().toLowerCase(Locale.ROOT);
        long result = value.startsWith("0x") ? Long.parseLong(value.substring(2), 16) : Long.parseLong(value);
        if (result < 0 || result >= MAX_FLASH || result % 4 != 0) {
            throw new IOException("Invalid or unaligned flash address " + value);
        }
        return result;
    }

    private static Chip readChip(Object field) throws IOException {
        if (field == null) return null;
        String name = field.toString().split("\\(", 2)[0].toLowerCase(Locale.ROOT).replaceAll("[\\s_-]", "");
        switch (name) {
            case "":
            case "auto": return null;
            case "esp32": return Chip.ESP32;
            case "esp32s3": return Chip.ESP32S3;
            default: throw new IOException("Unsupported target chip " + field);
        }
    }

    private static long parseCapacity(Object field) throws IOException {
        String value = field.toString().trim().toLowerCase(Locale.ROOT).replace(" ", "");
        if (value.equals("keep") || value.equals("detect")) return 0;
        long multiplier = 1;
        if (value.endsWith("mb") || value.endsWith("kb")) {
            multiplier = value.endsWith("mb") ? 1024L * 1024 : 1024;
            value = value.substring(0, value.length() - 2);
        }
        long size = Long.parseLong(value);
        if (size <= 0 || size > MAX_FLASH / multiplier) throw new IOException("Invalid declared flash size.");
        return size * multiplier;
    }

    private static void validateOptions(JSONObject json) throws IOException, JSONException {
        for (String option : new String[]{"erase_all", "erase", "encrypt", "force", "skip_flashed", "skip"}) {
            if (json.has(option) && !json.isNull(option) && json.getBoolean(option)) {
                throw new IOException("This app does not support the package option " + option + ".");
            }
        }
        for (String field : new String[]{"flash_mode", "flash_freq", "flashMode", "flashFreq"}) {
            if (!json.isNull(field) && !"keep".equalsIgnoreCase(json.getString(field))) {
                throw new IOException("Build the image with the intended flash settings before importing (" + field + ").");
            }
        }
        Object options = first(json, "extra_esptool_args", "extra_args");
        if (options == null) return;
        if (!(options instanceof JSONArray)) throw new IOException("Invalid esptool arguments.");
        JSONArray list = (JSONArray) options;
        for (int i = 0; i < list.length(); i++) {
            String flag = list.getString(i);
            if (flag.equals("--no-compress") || flag.equals("-u")) continue;
            if ((flag.equals("--flash-mode") || flag.equals("--flash-size") || flag.equals("--flash-freq"))
                    && i + 1 < list.length() && list.getString(i + 1).equalsIgnoreCase("keep")) {
                i++;
                continue;
            }
            throw new IOException("Unsupported esptool option " + flag + ". Use a preconfigured firmware image.");
        }
    }

    private static boolean resetOption(JSONObject json, String key, String alias, String automatic) throws IOException {
        Object raw = first(json, key, alias);
        if (raw == null) return true;
        String option = raw.toString().replace('_', '-');
        if (option.equals(automatic) || (key.equals("before") && option.equals("usb-reset"))) return true;
        if (option.equals("no-reset")) return false;
        throw new IOException("Unsupported " + key + " reset option " + option + ".");
    }

    private static Object first(JSONObject json, String... keys) {
        for (String key : keys) {
            if (!json.isNull(key)) return json.opt(key);
        }
        return null;
    }

    static String hex(long value) {
        return String.format(Locale.ROOT, "0x%X", value);
    }
}
