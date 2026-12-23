package com.devicebreeder.otg;

import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

final class FolderImport {
    private static final String[] COLUMNS = {
            Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE
    };

    private final ContentResolver resolver;
    private final Uri tree;

    FolderImport(ContentResolver resolver, Uri tree) {
        this.resolver = resolver;
        this.tree = tree;
    }

    File copyTo(FirmwareStore store) throws IOException {
        String id = DocumentsContract.getTreeDocumentId(tree);
        Uri selected = DocumentsContract.buildDocumentUriUsingTree(tree, id);
        String name;
        try (Cursor cursor = resolver.query(selected, COLUMNS, null, null, null)) {
            if (cursor == null || !cursor.moveToFirst() || !Document.MIME_TYPE_DIR.equals(cursor.getString(2))) {
                throw new IOException("Unable to open the selected folder.");
            }
            name = cursor.getString(1);
        }
        File destination = store.stage(name);
        boolean complete = false;
        try {
            copyChildren(id, destination, new HashSet<>(), 0);
            complete = true;
            return destination;
        } finally {
            if (!complete) store.abandon(destination);
        }
    }

    private void copyChildren(String parent, File destination, Set<String> ancestors, int depth) throws IOException {
        if (depth > 64 || !ancestors.add(parent)) throw new IOException("The selected folder has an invalid directory tree.");
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent);
        List<String[]> entries = new ArrayList<>();
        try (Cursor cursor = resolver.query(children, COLUMNS, null, null, null)) {
            if (cursor == null) throw new IOException("Unable to list " + destination.getName() + ".");
            while (cursor.moveToNext()) {
                entries.add(new String[]{cursor.getString(0), cursor.getString(1), cursor.getString(2)});
            }
        }
        for (String[] entry : entries) {
            if (!FirmwareStore.validName(entry[1])) throw new IOException("The folder contains an invalid filename.");
            File target = new File(destination, entry[1]);
            if (Document.MIME_TYPE_DIR.equals(entry[2])) {
                Files.createDirectory(target.toPath());
                copyChildren(entry[0], target, ancestors, depth + 1);
            } else {
                copyFile(entry[0], target);
            }
        }
        ancestors.remove(parent);
    }

    private void copyFile(String id, File target) throws IOException {
        Uri document = DocumentsContract.buildDocumentUriUsingTree(tree, id);
        Files.createFile(target.toPath());
        try (InputStream input = resolver.openInputStream(document);
             FileOutputStream output = new FileOutputStream(target)) {
            if (input == null) throw new IOException("Unable to read " + target.getName() + ".");
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) output.write(buffer, 0, count);
            output.getFD().sync();
        }
    }
}
