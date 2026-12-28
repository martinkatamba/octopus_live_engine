package io.octopus.live.uploads;

import java.math.BigDecimal;
import java.math.BigInteger;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * A file a route takes ({@code files:}, decisions D43 and D45), read and
 * checked when the blueprint loads with the same rules and messages as Python
 * and the core.
 */
public final class FileSpec {
    static final long DEFAULT_MAX_SIZE = 10L * 1024 * 1024;
    static final int DEFAULT_MAX_COUNT = 10;
    static final double DEFAULT_KEEP_SECS = 3600;
    /** Room for a body's text fields and its parts' headers, past its files. */
    static final long FORM_ROOM = 1024L * 1024;
    private static final List<String> FILE_KEYS =
            List.of("name", "max_size", "types", "required", "multiple", "max_count", "keep");

    private final String name;
    private long maxSize = DEFAULT_MAX_SIZE;
    private final List<String> types = new ArrayList<>();
    private boolean required = true;
    private boolean multiple;
    private int maxCount = DEFAULT_MAX_COUNT;
    private double keepSecs = DEFAULT_KEEP_SECS;

    private FileSpec(String name) {
        this.name = name;
    }

    /** The form field it arrives in, and its key in the job's data. */
    public String getName() { return name; }
    /** The largest file taken, in bytes. */
    public long getMaxSize() { return maxSize; }
    /** The media types taken (image/png, image/*), lower case; empty takes any. */
    public List<String> getTypes() { return types; }
    public boolean isRequired() { return required; }
    /** Several files under the name: the data holds a list. */
    public boolean isMultiple() { return multiple; }
    /** With {@link #isMultiple()}, how many. */
    public int getMaxCount() { return maxCount; }
    /** How long the bytes are kept, in seconds. */
    public double getKeepSecs() { return keepSecs; }

    /** What the file picker in the API docs says: "Takes image/png or image/jpeg, up to 5 MB." */
    public String describe() {
        String taken;
        int n = types.size();
        if (n == 0) taken = "any type";
        else if (n == 1) taken = types.get(0);
        else taken = String.join(", ", types.subList(0, n - 1)) + " or " + types.get(n - 1);
        String size = readableSize(maxSize);
        return multiple
                ? "Takes up to " + maxCount + " files: " + taken + ", up to " + size + " each."
                : "Takes " + taken + ", up to " + size + ".";
    }

    /** A size as a blueprint would say it: 5 MB, 512 KB, 1500 bytes. */
    public static String readableSize(long n) {
        String[] names = {"GB", "MB", "KB"};
        long[] factors = {1L << 30, 1L << 20, 1L << 10};
        for (int i = 0; i < names.length; i++) {
            if (n >= factors[i] && n % factors[i] == 0) return (n / factors[i]) + " " + names[i];
        }
        return n + " bytes";
    }

    /** What a route's body may hold: each file at its largest, plus 1 MB for the text fields and the parts' headers. */
    public static long bodyCap(List<FileSpec> files) {
        long total = FORM_ROOM;
        for (FileSpec f : files) {
            long n = f.maxSize;
            try {
                if (f.multiple) n = Math.multiplyExact(n, (long) f.maxCount);
                total = Math.addExact(total, n);
            } catch (ArithmeticException e) {
                return Long.MAX_VALUE;
            }
        }
        return total;
    }

    /**
     * The route's request body for the API docs: a multipart/form-data form
     * with a file picker for each file, saying the types and size it takes,
     * and its types in the body's {@code encoding}.
     */
    public static Map<String, Object> openApiRequestBody(List<FileSpec> files) {
        Map<String, Object> properties = new LinkedHashMap<>();
        List<Object> required = new ArrayList<>();
        Map<String, Object> encoding = new LinkedHashMap<>();
        for (FileSpec f : files) {
            Map<String, Object> prop = new LinkedHashMap<>();
            if (f.multiple) {
                prop.put("type", "array");
                prop.put("items", Map.of("type", "string", "format", "binary"));
                prop.put("maxItems", f.maxCount);
            } else {
                prop.put("type", "string");
                prop.put("format", "binary");
            }
            prop.put("description", f.describe());
            properties.put(f.name, prop);
            if (!f.types.isEmpty()) encoding.put(f.name, Map.of("contentType", String.join(", ", f.types)));
            if (f.required) required.add(f.name);
        }
        Map<String, Object> schema = new LinkedHashMap<>();
        schema.put("type", "object");
        schema.put("properties", properties);
        if (!required.isEmpty()) schema.put("required", required);
        Map<String, Object> media = new LinkedHashMap<>();
        media.put("schema", schema);
        if (!encoding.isEmpty()) media.put("encoding", encoding);
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("required", true);
        body.put("content", Map.of("multipart/form-data", media));
        return body;
    }

    // --- The blueprint ------------------------------------------------------

    private static String shown(Object v) {
        if (v instanceof String s) return "'" + s + "'";
        if (v == null) return "null";
        if (v instanceof Double d && d == Math.rint(d) && !Double.isInfinite(d)) {
            return BigDecimal.valueOf(d).stripTrailingZeros().toPlainString() + ".0";
        }
        return String.valueOf(v);
    }

    /** A YAML or JSON number as a double, or null. */
    private static Double number(Object v) {
        if (v instanceof Integer || v instanceof Long || v instanceof Short || v instanceof Byte) {
            return ((Number) v).doubleValue();
        }
        if (v instanceof BigInteger b) return b.doubleValue();
        if (v instanceof Double || v instanceof Float || v instanceof BigDecimal) return ((Number) v).doubleValue();
        return null;
    }

    private static boolean isWhole(Object v) {
        return v instanceof Integer || v instanceof Long || v instanceof Short || v instanceof Byte || v instanceof BigInteger;
    }

    /** A number and its unit, as {@code 2MB}, {@code 1.5 MB} or {@code 30m} say them; null when it doesn't parse. */
    private static Object[] numberAndUnit(String s) {
        s = s.trim();
        int end = 0;
        while (end < s.length() && (Character.isDigit(s.charAt(end)) && s.charAt(end) < 128 || s.charAt(end) == '.')) end++;
        String num = s.substring(0, end);
        String unit = s.substring(end).trim();
        String[] parts = num.split("\\.", -1);
        if (parts[0].isEmpty() || parts.length > 2 || (parts.length == 2 && parts[1].isEmpty())) return null;
        try {
            return new Object[] {Double.parseDouble(num), unit};
        } catch (NumberFormatException e) {
            return null;
        }
    }

    /** {@code max_size}: bytes, or a number with KB, MB or GB (1024s; KiB, MiB and GiB say the same). */
    public static long parseSize(Object v, String at) {
        IllegalArgumentException bad = new IllegalArgumentException(
                at + ": max_size must be bytes or a size such as 5MB, got " + shown(v));
        Double n = number(v);
        if (v instanceof String s) {
            Object[] nu = numberAndUnit(s);
            if (nu == null) throw bad;
            double factor = switch (((String) nu[1]).toUpperCase(Locale.ROOT).replace("I", "")) {
                case "", "B" -> 1;
                case "KB" -> 1 << 10;
                case "MB" -> 1 << 20;
                case "GB" -> 1 << 30;
                default -> throw bad;
            };
            n = (Double) nu[0] * factor;
        }
        if (n == null) throw bad;
        double whole = Math.floor(n);
        if (whole <= 0) throw new IllegalArgumentException(at + ": max_size must be more than 0, got " + shown(v));
        return whole >= Long.MAX_VALUE ? Long.MAX_VALUE : (long) whole;
    }

    /** {@code keep}: seconds, or a number with s, m or h. */
    public static double parseKeep(Object v, String at) {
        IllegalArgumentException bad = new IllegalArgumentException(
                at + ": keep must be seconds or a time such as 30m, got " + shown(v));
        Double n = number(v);
        if (v instanceof String s) {
            Object[] nu = numberAndUnit(s);
            if (nu == null) throw bad;
            double factor = switch (((String) nu[1]).toLowerCase(Locale.ROOT)) {
                case "", "s" -> 1;
                case "m" -> 60;
                case "h" -> 3600;
                default -> throw bad;
            };
            n = (Double) nu[0] * factor;
        }
        if (n == null) throw bad;
        if (n <= 0) throw new IllegalArgumentException(at + ": keep must be more than 0, got " + shown(v));
        return n;
    }

    private static boolean mediaTypeOk(String t) {
        String[] parts = t.split("/", -1);
        return parts.length == 2 && !parts[0].isEmpty() && !parts[1].isEmpty();
    }

    /**
     * A route's {@code files:}. A mistake is refused, never ignored: an
     * ignored limit would take any file. {@code method} is the route's, upper
     * case (POST when the blueprint leaves it out).
     *
     * @throws IllegalArgumentException with Python's and the core's message
     */
    public static List<FileSpec> parse(Object raw, String at, String method) {
        List<FileSpec> specs = new ArrayList<>();
        if (raw == null) return specs;
        if (!(raw instanceof List<?> items)) {
            throw new IllegalArgumentException(at + ": files must be a list of the files the route takes");
        }
        if (!items.isEmpty() && !List.of("POST", "PUT", "PATCH").contains(method)) {
            throw new IllegalArgumentException(at + ": only a POST, PUT or PATCH route takes files");
        }
        for (Object item : items) {
            Map<?, ?> m;
            if (item instanceof String s) m = Map.of("name", s);
            else if (item instanceof Map<?, ?> given) m = given;
            else throw new IllegalArgumentException(at + ": each file is a name, or a map with `name`");
            for (Object k : m.keySet()) {
                if (!FILE_KEYS.contains(String.valueOf(k))) {
                    throw new IllegalArgumentException(at + ": unknown key '" + k + "' on a file; a file takes "
                            + String.join(", ", FILE_KEYS));
                }
            }
            if (!(m.get("name") instanceof String name) || name.isBlank()) {
                throw new IllegalArgumentException(at + ": each file needs a `name`, the form field it arrives in");
            }
            String fileAt = at + ", file '" + name + "'";
            if (name.startsWith("_") || List.of("job_id", "client_ip", "client_host").contains(name)) {
                throw new IllegalArgumentException(fileAt + ": the engine sets that name in the job's data; name the file another way");
            }
            for (FileSpec s : specs) {
                if (s.name.equals(name)) {
                    throw new IllegalArgumentException(fileAt + ": a route takes each file name once; use `multiple: true` for several");
                }
            }
            FileSpec spec = new FileSpec(name);
            Object rawTypes = m.get("types");
            List<?> types = rawTypes == null ? List.of()
                    : rawTypes instanceof String t ? List.of(t)
                    : rawTypes instanceof List<?> l ? l
                    : java.util.Collections.singletonList(null);
            for (Object t : types) {
                if (!(t instanceof String s) || !mediaTypeOk(s)) {
                    throw new IllegalArgumentException(fileAt + ": types must be media types such as image/png or image/*");
                }
                spec.types.add(s.trim().toLowerCase(Locale.ROOT));
            }
            for (String key : List.of("required", "multiple")) {
                if (m.containsKey(key) && !(m.get(key) instanceof Boolean)) {
                    throw new IllegalArgumentException(fileAt + ": " + key + " must be true or false");
                }
            }
            if (m.get("required") instanceof Boolean r) spec.required = r;
            if (m.get("multiple") instanceof Boolean mu) spec.multiple = mu;
            if (m.containsKey("max_count")) {
                if (!spec.multiple) throw new IllegalArgumentException(fileAt + ": max_count needs `multiple: true`");
                Object c = m.get("max_count");
                Double n = isWhole(c) ? number(c) : null;
                if (n == null || n < 1 || n > 4294967295.0) {
                    throw new IllegalArgumentException(fileAt + ": max_count must be a whole number, 1 or more");
                }
                spec.maxCount = (int) Math.min(n, Integer.MAX_VALUE);
            }
            if (m.containsKey("max_size")) spec.maxSize = parseSize(m.get("max_size"), fileAt);
            if (m.containsKey("keep")) spec.keepSecs = parseKeep(m.get("keep"), fileAt);
            specs.add(spec);
        }
        return specs;
    }

    /** Whether a part's declared type is one of {@code types} (image/png, or image/*). The bytes aren't checked. */
    public static boolean typeAllowed(String contentType, List<String> types) {
        if (types.isEmpty()) return true;
        String ct = contentType.split(";", 2)[0].trim().toLowerCase(Locale.ROOT);
        for (String t : types) {
            t = t.trim().toLowerCase(Locale.ROOT);
            if (t.equals(ct) || t.equals("*/*") || (t.endsWith("/*") && ct.startsWith(t.substring(0, t.length() - 1)))) {
                return true;
            }
        }
        return false;
    }
}
