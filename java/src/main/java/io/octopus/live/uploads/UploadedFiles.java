package io.octopus.live.uploads;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.PosixFilePermissions;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/**
 * The files routes with {@code files:} took (D43, D45). The job's data holds
 * each file's descriptor ({@code id}, {@code filename}, {@code content_type},
 * {@code size}, {@code sha256}), never its bytes; an activity reads them with
 * {@link #fileBytes(Object)}, or opens {@link #filePath(Object)}. The bytes
 * are kept in a private temporary directory in this process for the file's
 * {@code keep} (an hour by default), until {@link #discardFile(Object)}, or
 * until the engine that took them closes.
 */
public final class UploadedFiles {
    private UploadedFiles() {}

    private record Entry(Path path, String owner, String sha256, long expiresNanos) {}

    private static final SecureRandom RANDOM = new SecureRandom();
    private static final Map<String, Entry> ENTRIES = new ConcurrentHashMap<>();
    private static Path dir;

    static String randomHex(int bytes) {
        byte[] b = new byte[bytes];
        RANDOM.nextBytes(b);
        return HexFormat.of().formatHex(b);
    }

    private static synchronized void sweep() {
        long now = System.nanoTime();
        ENTRIES.entrySet().removeIf(e -> {
            if (now - e.getValue().expiresNanos() >= 0) {
                deleteQuietly(e.getValue().path());
                return true;
            }
            return false;
        });
    }

    private static void deleteQuietly(Path p) {
        try {
            Files.deleteIfExists(p);
        } catch (IOException ignored) {
            // Gone already, or the directory is: nothing to keep.
        }
    }

    /** The private directory, made on first use: only this user can list it. */
    private static synchronized Path directory() throws IOException {
        if (dir != null && Files.isDirectory(dir)) return dir;
        Path made;
        try {
            made = Files.createTempDirectory("octopus-uploads-",
                    PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")));
        } catch (UnsupportedOperationException notPosix) {
            made = Files.createTempDirectory("octopus-uploads-");
        }
        dir = made;
        return made;
    }

    /** Keeps a file's bytes for {@code keepSecs} and returns its descriptor. */
    static Map<String, Object> save(String owner, byte[] data, String filename, String contentType, double keepSecs)
            throws IOException {
        String id = randomHex(16);
        sweep();
        Path path = directory().resolve(id);
        try {
            try {
                Files.createFile(path, PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rw-------")));
            } catch (UnsupportedOperationException notPosix) {
                Files.createFile(path);
            }
            Files.write(path, data, StandardOpenOption.WRITE, StandardOpenOption.TRUNCATE_EXISTING);
        } catch (FileAlreadyExistsException e) {
            throw new IOException("can't keep the upload: " + e.getMessage(), e);
        } catch (IOException e) {
            deleteQuietly(path);
            throw new IOException("can't keep the upload: " + e.getMessage(), e);
        }
        String sha = sha256Hex(data);
        long keepNanos = keepSecs > 0 && keepSecs < 365L * 24 * 3600 ? (long) (keepSecs * 1e9) : 365L * 24 * 3600 * 1_000_000_000L;
        ENTRIES.put(id, new Entry(path, owner, sha, System.nanoTime() + keepNanos));
        Map<String, Object> d = new LinkedHashMap<>();
        d.put("id", id);
        d.put("filename", filename);
        d.put("content_type", contentType);
        d.put("size", data.length);
        d.put("sha256", sha);
        return d;
    }

    static String sha256Hex(byte[] data) {
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(data));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String field(Object descriptor, String key) {
        if (descriptor instanceof Map<?, ?> m && m.get(key) instanceof String s) return s;
        return "";
    }

    private static boolean isId(String id) {
        return id.length() == 32 && id.chars().allMatch(c -> (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'));
    }

    /**
     * Where the file a descriptor names is kept. The descriptor must carry
     * the file's {@code sha256} as well as its {@code id}, so one made up from
     * an id alone reads nothing.
     *
     * @throws UploadGone once the file isn't kept (a 410, not retried)
     */
    public static Path filePath(Object descriptor) {
        String id = field(descriptor, "id");
        String sha = field(descriptor, "sha256");
        sweep();
        Entry e = ENTRIES.get(id);
        if (e == null || !isId(id) || sha.isEmpty()
                || !MessageDigest.isEqual(sha.getBytes(StandardCharsets.UTF_8), e.sha256().getBytes(StandardCharsets.UTF_8))) {
            throw new UploadGone(field(descriptor, "filename"));
        }
        return e.path();
    }

    /**
     * The bytes of the file a descriptor names (see {@link #filePath(Object)}).
     *
     * @throws UploadGone once the file isn't kept
     */
    public static byte[] fileBytes(Object descriptor) {
        Path p = filePath(descriptor);
        try {
            return Files.readAllBytes(p);
        } catch (IOException e) {
            throw new UploadGone(field(descriptor, "filename"));
        }
    }

    /** Lets go of a file now, instead of when its keep runs out. A file that's gone already is no error. */
    public static void discardFile(Object descriptor) {
        Entry e = ENTRIES.remove(field(descriptor, "id"));
        if (e != null) deleteQuietly(e.path());
    }

    /** Lets go of every file {@code owner} (an engine) took. */
    public static void discardOwner(String owner) {
        ENTRIES.entrySet().removeIf(e -> {
            if (e.getValue().owner().equals(owner)) {
                deleteQuietly(e.getValue().path());
                return true;
            }
            return false;
        });
    }

    /** How many files are kept, for tests. */
    public static int kept() {
        return ENTRIES.size();
    }
}
