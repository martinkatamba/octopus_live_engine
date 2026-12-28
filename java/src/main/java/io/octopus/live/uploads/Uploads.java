package io.octopus.live.uploads;

import java.io.IOException;
import java.io.ByteArrayOutputStream;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;

/**
 * Taking a request's files for a route with {@code files:} (D43, D45), with
 * the core's rules: the body is checked against the route's files, each file
 * is kept, and what the route can't take is refused before a job starts.
 */
public final class Uploads {
    private Uploads() {}

    /** A request's form, its files kept. */
    public record Upload(Map<String, Object> fields, Map<String, Object> files, List<Map<String, Object>> descriptors) {
        /** The ids of the files, as the data lists them under {@code _uploads} (D44). */
        public List<Object> ids() {
            List<Object> ids = new ArrayList<>();
            for (Map<String, Object> d : descriptors) ids.add(d.get("id"));
            return ids;
        }
    }

    /** An upload a route can't take, answered before a job starts. */
    public record Refusal(int status, String error, String detail) {
        public Map<String, Object> body() {
            Map<String, Object> b = new LinkedHashMap<>();
            b.put("error", error);
            b.put("detail", detail);
            b.put("status_code", status);
            return b;
        }
    }

    /** Either the form or the refusal. */
    public record Taken(Upload upload, Refusal refusal) {}

    /** The refusal of a body over {@link FileSpec#bodyCap}, for a host that checks Content-Length first. */
    public static Refusal tooLargeBody(long cap) {
        return new Refusal(413, "PayloadTooLargeException", "The body is larger than this route's files allow (" + cap + " bytes).");
    }

    private record Part(String name, String filename, String contentType, byte[] data) {}

    private static final class Malformed extends Exception {
        Malformed() { super(null, null, false, false); }
    }

    /** The parameters of a header value, {@code form-data; name="a"; filename="b"}: lower-cased names, values unquoted. */
    private static Map.Entry<String, Map<String, String>> headerParams(String value) {
        Map<String, String> params = new TreeMap<>();
        int firstEnd = value.indexOf(';');
        if (firstEnd < 0) firstEnd = value.length();
        String first = value.substring(0, firstEnd).trim().toLowerCase(Locale.ROOT);
        String rest = value.substring(firstEnd);
        while (rest.startsWith(";")) {
            String r = rest.substring(1).stripLeading();
            int eq = r.indexOf('=');
            if (eq < 0) break;
            String key = r.substring(0, eq).trim().toLowerCase(Locale.ROOT);
            String after = r.substring(eq + 1);
            String val;
            String next;
            if (after.startsWith("\"")) {
                StringBuilder out = new StringBuilder();
                String q = after.substring(1);
                int end = q.length();
                boolean esc = false;
                for (int i = 0; i < q.length(); i++) {
                    char c = q.charAt(i);
                    if (esc) {
                        out.append(c);
                        esc = false;
                    } else if (c == '\\') {
                        esc = true;
                    } else if (c == '"') {
                        end = i;
                        break;
                    } else {
                        out.append(c);
                    }
                }
                String tail = q.substring(Math.min(end + 1, q.length()));
                int semi = tail.indexOf(';');
                next = semi >= 0 ? tail.substring(semi) : "";
                val = out.toString();
            } else {
                int end = after.indexOf(';');
                if (end < 0) end = after.length();
                val = after.substring(0, end).trim();
                next = after.substring(end);
            }
            params.put(key, val);
            rest = next;
        }
        return Map.entry(first, params);
    }

    private static String percentDecode(String s) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] b = s.getBytes(StandardCharsets.UTF_8);
        for (int i = 0; i < b.length; i++) {
            if (b[i] == '%' && i + 2 < b.length) {
                int hi = Character.digit(b[i + 1], 16);
                int lo = Character.digit(b[i + 2], 16);
                if (hi >= 0 && lo >= 0) {
                    out.write(hi * 16 + lo);
                    i += 2;
                    continue;
                }
            }
            out.write(b[i]);
        }
        return out.toString(StandardCharsets.UTF_8);
    }

    /** The boundary a multipart/form-data content type names, or null. */
    static String boundary(String contentType) {
        Map.Entry<String, Map<String, String>> h = headerParams(contentType);
        if (!h.getKey().equals("multipart/form-data")) return null;
        String b = h.getValue().get("boundary");
        return b == null || b.isEmpty() || b.length() > 200 ? null : b;
    }

    private static int find(byte[] hay, byte[] needle, int from) {
        outer:
        for (int i = Math.max(from, 0); i + needle.length <= hay.length; i++) {
            for (int j = 0; j < needle.length; j++) {
                if (hay[i + j] != needle[j]) continue outer;
            }
            return i;
        }
        return -1;
    }

    private static boolean startsWith(byte[] hay, int at, byte[] prefix) {
        if (at + prefix.length > hay.length) return false;
        for (int j = 0; j < prefix.length; j++) if (hay[at + j] != prefix[j]) return false;
        return true;
    }

    private static String utf8Strict(byte[] b, int from, int to) throws Malformed {
        try {
            return StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(b, from, to - from)).toString();
        } catch (java.nio.charset.CharacterCodingException e) {
            throw new Malformed();
        }
    }

    /** The parts of a multipart/form-data body, as the core reads them. */
    private static List<Part> parseMultipart(byte[] body, String boundary) throws Malformed {
        byte[] delim = ("--" + boundary).getBytes(StandardCharsets.UTF_8);
        byte[] nextDelim = ("\r\n--" + boundary).getBytes(StandardCharsets.UTF_8);
        int pos;
        if (startsWith(body, 0, delim)) {
            pos = 0;
        } else {
            int at = find(body, nextDelim, 0);
            if (at < 0) throw new Malformed();
            pos = at + 2;
        }
        List<Part> parts = new ArrayList<>();
        byte[] crlf = {'\r', '\n'};
        byte[] headEndMark = {'\r', '\n', '\r', '\n'};
        while (true) {
            pos += delim.length;
            if (startsWith(body, pos, new byte[] {'-', '-'})) return parts;
            while (pos < body.length && (body[pos] == ' ' || body[pos] == '\t')) pos++;
            if (!startsWith(body, pos, crlf)) throw new Malformed();
            pos += 2;
            int headEnd = find(body, headEndMark, pos);
            if (headEnd < 0) throw new Malformed();
            String head = utf8Strict(body, pos, headEnd);
            int dataStart = headEnd + 4;
            int dataEnd = find(body, nextDelim, headEnd + 2);
            if (dataEnd < 0) throw new Malformed();
            byte[] data = dataEnd >= dataStart ? java.util.Arrays.copyOfRange(body, dataStart, dataEnd) : new byte[0];
            String name = null;
            String filename = null;
            String contentType = null;
            for (String line : head.split("\r\n", -1)) {
                int colon = line.indexOf(':');
                if (colon < 0) throw new Malformed();
                String k = line.substring(0, colon).trim().toLowerCase(Locale.ROOT);
                String v = line.substring(colon + 1);
                if (k.equals("content-disposition")) {
                    Map.Entry<String, Map<String, String>> h = headerParams(v);
                    if (!h.getKey().equals("form-data")) throw new Malformed();
                    name = h.getValue().get("name");
                    String star = h.getValue().get("filename*");
                    int enc = star != null ? star.indexOf("''") : -1;
                    filename = enc >= 0 ? percentDecode(star.substring(enc + 2)) : h.getValue().get("filename");
                } else if (k.equals("content-type")) {
                    contentType = v.trim();
                }
            }
            if (name == null) throw new Malformed();
            parts.add(new Part(name, filename, contentType, data));
            pos = dataEnd + 2;
        }
    }

    private static FileSpec spec(List<FileSpec> files, String name) {
        for (FileSpec f : files) if (f.getName().equals(name)) return f;
        return null;
    }

    /**
     * Takes a request's files: checks the body against the route's files,
     * keeps each file for {@code owner} (an engine) and returns the form. A
     * refusal keeps nothing.
     */
    public static Taken take(List<FileSpec> files, String owner, String contentType, byte[] body) {
        String ct = contentType == null ? "" : contentType.trim().toLowerCase(Locale.ROOT);
        if (!ct.startsWith("multipart/form-data")) {
            return new Taken(null, new Refusal(415, "UnsupportedMediaTypeException", "This route takes multipart/form-data."));
        }
        long cap = FileSpec.bodyCap(files);
        if (body.length > cap) return new Taken(null, tooLargeBody(cap));
        Refusal malformed = new Refusal(400, "BadRequestException", "Malformed multipart/form-data body.");
        String b = boundary(contentType);
        if (b == null) return new Taken(null, malformed);
        List<Part> parts;
        try {
            parts = parseMultipart(body, b);
        } catch (Malformed e) {
            return new Taken(null, malformed);
        }

        Map<String, Object> fields = new LinkedHashMap<>();
        Map<String, List<Part>> byName = new LinkedHashMap<>();
        for (Part p : parts) {
            FileSpec s = spec(files, p.name());
            if (p.filename() != null && s == null) {
                return new Taken(null, new Refusal(400, "BadRequestException", "This route takes no file named '" + p.name() + "'."));
            } else if (p.filename() != null) {
                byName.computeIfAbsent(s.getName(), k -> new ArrayList<>()).add(p);
            } else if (s != null) {
                return new Taken(null, new Refusal(400, "BadRequestException", "'" + p.name() + "' must be a file."));
            } else {
                fields.put(p.name(), new String(p.data(), StandardCharsets.UTF_8));
            }
        }

        Map<String, Object> taken = new LinkedHashMap<>();
        List<Map<String, Object>> descriptors = new ArrayList<>();
        Refusal refusal = null;
        outer:
        for (FileSpec s : files) {
            List<Part> got = byName.getOrDefault(s.getName(), List.of());
            if (got.isEmpty()) {
                if (s.isRequired()) {
                    refusal = new Refusal(400, "MissingFileException", "Missing required file '" + s.getName() + "'.");
                    break;
                }
                taken.put(s.getName(), s.isMultiple() ? new ArrayList<>() : null);
                continue;
            }
            int limit = s.isMultiple() ? s.getMaxCount() : 1;
            if (got.size() > limit) {
                refusal = new Refusal(400, "BadRequestException", "Too many files named '" + s.getName() + "': at most " + limit + ".");
                break;
            }
            List<Object> kept = new ArrayList<>();
            for (Part p : got) {
                String partType = p.contentType() == null || p.contentType().isEmpty() ? "application/octet-stream" : p.contentType();
                if (!FileSpec.typeAllowed(partType, s.getTypes())) {
                    refusal = new Refusal(415, "UnsupportedMediaTypeException", "File '" + s.getName() + "' is " + partType
                            + "; this route takes " + String.join(", ", s.getTypes()) + ".");
                    break outer;
                }
                if (p.data().length > s.getMaxSize()) {
                    refusal = new Refusal(413, "PayloadTooLargeException", "File '" + s.getName() + "' is larger than " + s.getMaxSize() + " bytes.");
                    break outer;
                }
                try {
                    Map<String, Object> d = UploadedFiles.save(owner, p.data(), p.filename(), partType, s.getKeepSecs());
                    descriptors.add(d);
                    kept.add(d);
                } catch (IOException e) {
                    refusal = new Refusal(500, "InternalServerError", e.getMessage());
                    break outer;
                }
            }
            taken.put(s.getName(), s.isMultiple() ? kept : kept.get(kept.size() - 1));
        }
        if (refusal != null) {
            for (Map<String, Object> d : descriptors) UploadedFiles.discardFile(d);
            return new Taken(null, refusal);
        }
        return new Taken(new Upload(fields, taken, descriptors), null);
    }
}
