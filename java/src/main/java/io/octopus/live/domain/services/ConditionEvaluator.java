package io.octopus.live.domain.services;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.SingleCondition;
import io.octopus.live.domain.models.StepCondition;
import io.octopus.live.domain.models.WorkflowBlueprint;
import io.octopus.live.domain.models.WorkflowStep;

import java.time.DayOfWeek;
import java.time.Duration;
import java.time.Instant;
import java.time.LocalDate;
import java.time.OffsetDateTime;
import java.time.ZoneOffset;
import java.time.format.DateTimeFormatter;
import java.time.format.DateTimeParseException;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.Consumer;
import java.util.regex.Pattern;
import java.util.regex.PatternSyntaxException;

/**
 * Condition evaluation for live blueprints.
 *
 * <p>Live and Temporal blueprints share one condition language (decision D3 in
 * core/conformance/decisions.md): {@code condition} with {@code field}/{@code
 * variable}, {@code operator} and {@code value}; {@code conditions} groups with
 * {@code match: all | any}; and the Temporal engines' operator list, with the
 * short forms such as {@code gt} and {@code eq} as aliases. {@code rule:}
 * strings are expressions with {@code and}, {@code or}, {@code not},
 * parentheses and comparisons (D2); a rule that does not parse is refused when
 * the blueprint loads ({@link #validateBlueprintConditions}).
 *
 * <p>Ported from the Go SDK's condition_evaluator.go, which passes the
 * conformance suite.
 */
public class ConditionEvaluator {

    private static final ObjectMapper JSON = new ObjectMapper();

    public boolean evaluateStep(WorkflowStep step, Map<String, Object> context) {
        if (step == null) return true;
        if (step.getConditions() != null && step.getConditions().getConditions() != null
                && !step.getConditions().getConditions().isEmpty()) {
            boolean matchAny = "any".equalsIgnoreCase(step.getConditions().getMatch());
            for (SingleCondition c : step.getConditions().getConditions()) {
                String f = notBlank(c.getVariable()) ? c.getVariable() : c.getField();
                Object val = getNestedField(context, f);
                boolean res = compareValues(val, c.getOperator(), c.getValue());
                if (matchAny && res) return true;
                if (!matchAny && !res) return false;
            }
            return !matchAny;
        }
        if (step.getCondition() != null) {
            return evaluate(step.getCondition(), context);
        }
        return true;
    }

    public boolean evaluate(StepCondition condition, Map<String, Object> context) {
        if (condition == null) return true;
        if (notBlank(condition.getRule())) {
            return evaluateRuleString(condition.getRule(), context);
        }
        String field = notBlank(condition.getField()) ? condition.getField() : condition.getVariable();
        if (notBlank(field) && notBlank(condition.getOperator())) {
            return compareValues(getNestedField(context, field), condition.getOperator(), condition.getValue());
        }
        return true;
    }

    /**
     * Evaluates a {@code rule:} expression. Blueprints are validated when they
     * load, so a rule that doesn't parse only reaches here from direct
     * callers; it is false.
     */
    private boolean evaluateRuleString(String rule, Map<String, Object> context) {
        Parsed parsed = parsedRule(rule);
        if (parsed.error != null) return false;
        return evalExpr(parsed.expr, context);
    }

    /**
     * Every field path the step's condition names, each once, with its value
     * in {@code context} ({@code null} when missing). It is the input of the
     * step's condition trace (decision D20), so it includes fields that a
     * short-circuited {@code and}/{@code or} never reached.
     */
    public Map<String, Object> conditionFields(WorkflowStep step, Map<String, Object> context) {
        Map<String, Object> out = new LinkedHashMap<>();
        Consumer<String> add = p -> {
            if (notBlank(p)) out.put(p, getNestedField(context, p));
        };
        if (step.getConditions() != null && step.getConditions().getConditions() != null
                && !step.getConditions().getConditions().isEmpty()) {
            for (SingleCondition c : step.getConditions().getConditions()) {
                add.accept(notBlank(c.getVariable()) ? c.getVariable() : c.getField());
            }
        } else if (step.getCondition() != null && notBlank(step.getCondition().getRule())) {
            Parsed parsed = parsedRule(step.getCondition().getRule());
            if (parsed.error == null) exprPaths(parsed.expr, add);
        } else if (step.getCondition() != null && notBlank(step.getCondition().getOperator())) {
            StepCondition c = step.getCondition();
            add.accept(notBlank(c.getField()) ? c.getField() : c.getVariable());
        }
        return out;
    }

    private static void exprPaths(Expr expr, Consumer<String> add) {
        switch (expr.kind) {
            case OR, AND -> {
                exprPaths(expr.left, add);
                exprPaths(expr.right, add);
            }
            case NOT -> exprPaths(expr.left, add);
            default -> {
                if (expr.a != null) add.accept(expr.a.path);
                if (expr.b != null) add.accept(expr.b.path);
            }
        }
    }

    /**
     * Checks every {@code rule:} in a blueprint, including branches and
     * declared routes, so a rule that does not parse is refused when the
     * blueprint loads (D2).
     *
     * @throws IllegalArgumentException naming the blueprint, the step and the rule
     */
    public static void validateBlueprintConditions(WorkflowBlueprint bp) {
        java.util.Set<String> flow = new java.util.HashSet<>();
        stepIds(bp.getSteps(), flow);
        validateSteps(bp, bp.getSteps(), flow);
        if (bp.getApi() != null) {
            for (WorkflowBlueprint.ApiEndpointConfig ep : bp.getApi()) {
                java.util.Set<String> epFlow = new java.util.HashSet<>();
                stepIds(ep.getSteps(), epFlow);
                validateSteps(bp, ep.getSteps(), epFlow);
            }
        }
    }

    /**
     * The operators a condition may name (D3): what {@code compareValues}
     * applies, long names and their short forms alike, compared
     * case-insensitively. The core's list, so every engine refuses the same.
     */
    public static final java.util.Set<String> KNOWN_OPERATORS = java.util.Set.of(
        "equals", "eq", "==", "equal",
        "not_equals", "ne", "!=", "neq", "not_equal",
        "greater_than", "gt", ">",
        "greater_than_or_equal", "greater_or_equal", "gte", ">=",
        "less_than", "lt", "<",
        "less_than_or_equal", "less_or_equal", "lte", "<=",
        "in", "not_in", "contains", "starts_with", "ends_with",
        "is_null", "is_none", "null", "none",
        "is_not_null", "is_not_none", "not_null", "not_none", "exists",
        "is_true", "true", "is_false", "false",
        "regex_match", "regex", "matches_regex", "matches", "pattern", "=~",
        "not_matches", "not_regex", "!~",
        "is_business_day", "is_weekday",
        "older_than_days", "days_older_than", "age_greater_than_days");

    /** Whether a condition may name this operator (D3). */
    public static boolean isKnownOperator(String op) {
        return op != null && KNOWN_OPERATORS.contains(op.trim().toLowerCase(java.util.Locale.ROOT));
    }

    private static void stepIds(List<WorkflowStep> steps, java.util.Set<String> out) {
        if (steps == null) return;
        for (WorkflowStep step : steps) {
            if (step == null) continue;
            out.add(step.getId());
            stepIds(step.getThenSteps(), out);
            stepIds(step.getElseSteps(), out);
        }
    }

    /**
     * Refuses, when the blueprint loads: a rule that does not parse (D2), an
     * operator no engine knows, in a condition or a conditions group (D3, the
     * tutorial's 6), and a jump_to that names no step of its flow (the
     * tutorial's 7). Each used to load and be false, or ignored, at run time.
     */
    private static void validateSteps(WorkflowBlueprint bp, List<WorkflowStep> steps, java.util.Set<String> flow) {
        if (steps == null) return;
        for (WorkflowStep step : steps) {
            if (step == null) continue;
            String where = "blueprint \"" + bp.getWorkflowName() + "\", step \"" + step.getId() + "\"";
            if (step.getCondition() != null && notBlank(step.getCondition().getRule())) {
                Parsed parsed = parsedRule(step.getCondition().getRule());
                if (parsed.error != null) {
                    throw new IllegalArgumentException(where
                            + ": invalid rule \"" + step.getCondition().getRule() + "\": " + parsed.error);
                }
            }
            if (step.getCondition() != null && notBlank(step.getCondition().getOperator())
                    && !isKnownOperator(step.getCondition().getOperator())) {
                throw unknownOperator(where, step.getCondition().getOperator());
            }
            if (step.getConditions() != null && step.getConditions().getConditions() != null) {
                for (SingleCondition c : step.getConditions().getConditions()) {
                    if (c != null && notBlank(c.getOperator()) && !isKnownOperator(c.getOperator())) {
                        throw unknownOperator(where, c.getOperator());
                    }
                }
            }
            if (notBlank(step.getJumpTo()) && !flow.contains(step.getJumpTo())) {
                throw new IllegalArgumentException(where + ": jump_to names '" + step.getJumpTo()
                        + "', which is no step of this flow");
            }
            validateSteps(bp, step.getThenSteps(), flow);
            validateSteps(bp, step.getElseSteps(), flow);
        }
    }

    private static IllegalArgumentException unknownOperator(String where, String op) {
        return new IllegalArgumentException(where + ": unknown operator \"" + op
                + "\" (D3); see the operators in the blueprint reference");
    }

    // ---- field paths ---------------------------------------------------------

    /**
     * Reads a path such as {@code applicant.credit_score} or {@code items[0].sku}.
     * A key that holds the whole path (a literal {@code "a.b"}) is read first,
     * and a {@code payload.} or {@code data.} prefix may be left off, as Java
     * blueprints have done since 1.0.0.
     */
    @SuppressWarnings("unchecked")
    public Object getNestedField(Map<String, Object> data, String fieldPath) {
        if (data == null || fieldPath == null || fieldPath.isBlank()) return null;
        if (data.containsKey(fieldPath)) return data.get(fieldPath);

        Object val = resolvePath(data, fieldPath);
        if (val != null) return val;

        if (fieldPath.startsWith("payload.")) {
            val = resolvePath(data, fieldPath.substring(8));
            if (val != null) return val;
        } else if (fieldPath.startsWith("data.")) {
            val = resolvePath(data, fieldPath.substring(5));
            if (val != null) return val;
        }
        if (data.get("payload") instanceof Map<?, ?> pMap) {
            val = resolvePath((Map<String, Object>) pMap, fieldPath);
            if (val != null) return val;
        }
        if (data.get("data") instanceof Map<?, ?> dMap) {
            val = resolvePath((Map<String, Object>) dMap, fieldPath);
            if (val != null) return val;
        }
        return null;
    }

    private static Object resolvePath(Map<String, Object> data, String fieldPath) {
        Object current = data;
        for (String part : fieldPath.split("\\.", -1)) {
            Optional<Indexed> idx = splitIndexes(part);
            if (idx.isEmpty() || !(current instanceof Map<?, ?> m)) return null;
            current = m.get(idx.get().name);
            for (int i : idx.get().indexes) {
                if (!(current instanceof List<?> list) || i >= list.size()) return null;
                current = list.get(i);
            }
        }
        return current;
    }

    private record Indexed(String name, List<Integer> indexes) {}

    private static Optional<Indexed> splitIndexes(String part) {
        int open = part.indexOf('[');
        if (open < 0) return Optional.of(new Indexed(part, List.of()));
        List<Integer> indexes = new ArrayList<>();
        String[] chunks = part.substring(open).split("\\[", -1);
        for (int c = 1; c < chunks.length; c++) {
            String chunk = chunks[c];
            if (!chunk.endsWith("]")) return Optional.empty();
            try {
                int i = Integer.parseInt(chunk.substring(0, chunk.length() - 1).trim());
                if (i < 0) return Optional.empty();
                indexes.add(i);
            } catch (NumberFormatException e) {
                return Optional.empty();
            }
        }
        return Optional.of(new Indexed(part.substring(0, open), indexes));
    }

    // ---- operators -----------------------------------------------------------

    /** Applies a named operator. An unknown operator, or none, is false. */
    public boolean compareValues(Object actual, String op, Object expected) {
        return compareAt(actual, op, expected, Instant.now());
    }

    static boolean compareAt(Object actual, String op, Object expected, Instant now) {
        if (op == null) return false;
        switch (op.trim().toLowerCase()) {
            case "equals", "eq", "==", "equal":
                return valuesEqual(actual, expected);
            case "not_equals", "ne", "!=", "neq", "not_equal":
                return !valuesEqual(actual, expected);
            case "greater_than", "gt", ">": {
                Integer c = ordering(actual, expected);
                return c != null && c > 0;
            }
            case "greater_than_or_equal", "greater_or_equal", "gte", ">=": {
                Integer c = ordering(actual, expected);
                return c != null && c >= 0;
            }
            case "less_than", "lt", "<": {
                Integer c = ordering(actual, expected);
                return c != null && c < 0;
            }
            case "less_than_or_equal", "less_or_equal", "lte", "<=": {
                Integer c = ordering(actual, expected);
                return c != null && c <= 0;
            }
            case "in":
                return isIn(actual, expected);
            case "not_in":
                return !isIn(actual, expected);
            case "contains":
                return contains(actual, expected);
            case "starts_with":
                return actual != null && lossy(actual).startsWith(lossy(expected));
            case "ends_with":
                return actual != null && lossy(actual).endsWith(lossy(expected));
            case "is_null", "is_none", "null", "none":
                return isEmpty(actual);
            case "is_not_null", "is_not_none", "not_null", "not_none", "exists":
                return !isEmpty(actual);
            case "is_true", "true": {
                Boolean b = truthiness(actual);
                return b != null && b;
            }
            case "is_false", "false": {
                Boolean b = truthiness(actual);
                return b != null && !b;
            }
            case "regex_match", "regex", "matches_regex", "matches", "pattern", "=~": {
                if (actual == null) return false;
                Boolean m = regexMatch(lossy(expected), lossy(actual));
                return m != null && m;
            }
            case "not_matches", "not_regex", "!~": {
                if (actual == null) return true;
                Boolean m = regexMatch(lossy(expected), lossy(actual));
                return m == null || !m;
            }
            case "is_business_day", "is_weekday":
                return isBusinessDay(actual, expected, now);
            case "older_than_days", "days_older_than", "age_greater_than_days":
                return olderThanDays(actual, expected, now);
            default:
                return false;
        }
    }

    /** A value's display text: numbers without a trailing .0, null as {@code <nil>}, lists and objects as JSON. */
    static String lossy(Object v) {
        if (v == null) return "<nil>";
        if (v instanceof String s) return s;
        if (v instanceof Double || v instanceof Float) {
            double d = ((Number) v).doubleValue();
            if (d == Math.rint(d) && !Double.isInfinite(d) && Math.abs(d) < 1e15) {
                return Long.toString((long) d);
            }
            return Double.toString(d);
        }
        if (v instanceof Map || v instanceof Collection) {
            try {
                return JSON.writeValueAsString(v);
            } catch (Exception ignored) {
                // Fall through to toString.
            }
        }
        return String.valueOf(v);
    }

    static Double number(Object v) {
        if (v instanceof Number n) return n.doubleValue();
        if (v instanceof String s) {
            try {
                return Double.parseDouble(s.trim());
            } catch (NumberFormatException e) {
                return null;
            }
        }
        return null;
    }

    static boolean valuesEqual(Object actual, Object expected) {
        if (actual == null) return expected == null;
        if (expected == null) return false;
        Double x = number(actual);
        Double y = number(expected);
        if (x != null && y != null) return x.doubleValue() == y.doubleValue();
        return Objects.equals(actual, expected) || lossy(actual).equals(lossy(expected));
    }

    /** Numeric when both sides are numbers, otherwise as text; null when either side is missing. */
    static Integer ordering(Object actual, Object expected) {
        if (actual == null || expected == null) return null;
        Double x = number(actual);
        Double y = number(expected);
        if (x != null && y != null) {
            if (x.isNaN() || y.isNaN()) return null;
            return Double.compare(x, y) < 0 ? -1 : (x.doubleValue() == y.doubleValue() ? 0 : 1);
        }
        int c = lossy(actual).compareTo(lossy(expected));
        return Integer.signum(c);
    }

    static boolean isIn(Object actual, Object expected) {
        if (expected == null) return false;
        if (expected instanceof Collection<?> items) {
            for (Object item : items) {
                if (valuesEqual(actual, item)) return true;
            }
            return false;
        }
        if (expected instanceof String s && s.contains(",")) {
            String a = actual == null ? "" : lossy(actual);
            for (String p : s.split(",")) {
                if (p.trim().equals(a)) return true;
            }
            return false;
        }
        return valuesEqual(actual, expected);
    }

    static boolean contains(Object actual, Object expected) {
        if (actual == null || expected == null) return false;
        if (actual instanceof Collection<?> items) {
            for (Object item : items) {
                if (valuesEqual(item, expected)) return true;
            }
            return false;
        }
        return lossy(actual).contains(lossy(expected));
    }

    static boolean isEmpty(Object actual) {
        return actual == null || (actual instanceof String s && s.isEmpty());
    }

    /** True or false for a boolean, or for text such as "yes" and "0"; null otherwise. */
    static Boolean truthiness(Object actual) {
        if (actual == null) return null;
        if (actual instanceof Boolean b) return b;
        switch (lossy(actual).toLowerCase()) {
            case "true", "1", "yes":
                return true;
            case "false", "0", "no":
                return false;
            default:
                return null;
        }
    }

    /** Reads YYYY-MM-DD or RFC 3339 (fractional seconds allowed). */
    static Instant parseTimestamp(String s) {
        String t = s.trim();
        try {
            return OffsetDateTime.parse(t).toInstant();
        } catch (DateTimeParseException ignored) {
            // Next layout.
        }
        try {
            return OffsetDateTime.parse(t, DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ssXXX")).toInstant();
        } catch (DateTimeParseException ignored) {
            // Next layout.
        }
        try {
            return LocalDate.parse(t).atStartOfDay(ZoneOffset.UTC).toInstant();
        } catch (DateTimeParseException ignored) {
            return null;
        }
    }

    static boolean isBusinessDay(Object actual, Object expected, Instant now) {
        Instant t = now;
        if (actual != null) {
            String s = lossy(actual);
            if (!s.isEmpty() && !s.equals("now") && !s.equals("today")) {
                t = parseTimestamp(s);
                if (t == null) return false;
            }
        }
        DayOfWeek wd = t.atZone(ZoneOffset.UTC).getDayOfWeek();
        boolean isWeekday = wd != DayOfWeek.SATURDAY && wd != DayOfWeek.SUNDAY;
        boolean want = true;
        if (expected != null) {
            Boolean b = truthiness(expected);
            if (b != null && !b) want = false;
        }
        return isWeekday == want;
    }

    static boolean olderThanDays(Object actual, Object expected, Instant now) {
        Double days = number(expected);
        if (actual == null || days == null) return false;
        Instant t = parseTimestamp(lossy(actual));
        return t != null && Duration.between(t, now).toMillis() / 86_400_000.0 >= days;
    }

    private static final int MAX_CACHED_PATTERNS = 256;
    private static final Map<String, Optional<Pattern>> PATTERNS = new ConcurrentHashMap<>();

    /** Caches compiled patterns; null for an invalid pattern. Like Go's, a match anywhere counts. */
    static Boolean regexMatch(String pattern, String text) {
        if (PATTERNS.size() >= MAX_CACHED_PATTERNS) PATTERNS.clear();
        Optional<Pattern> p = PATTERNS.computeIfAbsent(pattern, k -> {
            try {
                return Optional.of(Pattern.compile(k));
            } catch (PatternSyntaxException e) {
                return Optional.empty();
            }
        });
        return p.map(value -> value.matcher(text).find()).orElse(null);
    }

    // ---- rule expressions ----------------------------------------------------

    private enum Kind { OR, AND, NOT, COMPARE, TRUTHY }

    /** A field path, or a literal when path is null. */
    private record Operand(String path, Object literal) {}

    private static final class Expr {
        Kind kind;
        Expr left;
        Expr right;
        String op;
        Operand a;
        Operand b;

        Expr(Kind kind) {
            this.kind = kind;
        }
    }

    private boolean evalExpr(Expr expr, Map<String, Object> context) {
        return switch (expr.kind) {
            case OR -> evalExpr(expr.left, context) || evalExpr(expr.right, context);
            case AND -> evalExpr(expr.left, context) && evalExpr(expr.right, context);
            case NOT -> !evalExpr(expr.left, context);
            case COMPARE -> compareValues(operand(expr.a, context), expr.op, operand(expr.b, context));
            case TRUTHY -> {
                Boolean b = truthiness(operand(expr.a, context));
                yield b != null && b;
            }
        };
    }

    private Object operand(Operand o, Map<String, Object> context) {
        return o.path != null ? getNestedField(context, o.path) : o.literal;
    }

    private record Parsed(Expr expr, String error) {}

    private static final int MAX_CACHED_RULES = 1024;
    private static final Map<String, Parsed> RULES = new ConcurrentHashMap<>();

    /** The parsed rule, shared by every evaluation of the same rule text. */
    private static Parsed parsedRule(String rule) {
        if (RULES.size() >= MAX_CACHED_RULES) RULES.clear();
        return RULES.computeIfAbsent(rule, k -> {
            try {
                return new Parsed(parseRule(k), null);
            } catch (RuleSyntaxException e) {
                return new Parsed(null, e.getMessage());
            }
        });
    }

    private static final class RuleSyntaxException extends Exception {
        RuleSyntaxException(String message) {
            super(message);
        }
    }

    private enum Tok { IDENT, STR, NUM, OP, LPAREN, RPAREN }

    private record Token(Tok kind, String text, Object num) {}

    private static Expr parseRule(String rule) throws RuleSyntaxException {
        List<Token> tokens = tokenize(rule);
        if (tokens.isEmpty()) throw new RuleSyntaxException("empty rule");
        RuleParser p = new RuleParser(tokens);
        Expr expr = p.orExpr();
        if (p.pos < tokens.size()) {
            throw new RuleSyntaxException("unexpected \"" + tokens.get(p.pos).text + "\"");
        }
        return expr;
    }

    private static List<Token> tokenize(String src) throws RuleSyntaxException {
        List<Token> out = new ArrayList<>();
        int[] chars = src.codePoints().toArray();
        int i = 0;
        while (i < chars.length) {
            int c = chars[i];
            if (Character.isWhitespace(c)) {
                i++;
            } else if (c == '(') {
                out.add(new Token(Tok.LPAREN, "(", null));
                i++;
            } else if (c == ')') {
                out.add(new Token(Tok.RPAREN, ")", null));
                i++;
            } else if (c == '"' || c == '\'') {
                StringBuilder sb = new StringBuilder();
                i++;
                while (true) {
                    if (i >= chars.length) throw new RuleSyntaxException("unterminated string");
                    if (chars[i] == '\\' && i + 1 < chars.length) {
                        sb.appendCodePoint(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if (chars[i] == c) {
                        i++;
                        break;
                    }
                    sb.appendCodePoint(chars[i]);
                    i++;
                }
                out.add(new Token(Tok.STR, sb.toString(), null));
            } else if (Character.isDigit(c) || (c == '-' && i + 1 < chars.length && Character.isDigit(chars[i + 1]))) {
                int start = i;
                i++;
                while (i < chars.length && (Character.isDigit(chars[i]) || chars[i] == '.')) i++;
                String text = new String(chars, start, i - start);
                Object num;
                try {
                    num = text.contains(".") ? (Object) Double.parseDouble(text) : (Object) Long.parseLong(text);
                } catch (NumberFormatException e) {
                    throw new RuleSyntaxException("bad number \"" + text + "\"");
                }
                out.add(new Token(Tok.NUM, text, num));
            } else if (Character.isLetter(c) || c == '_') {
                int start = i;
                while (i < chars.length && (Character.isLetterOrDigit(chars[i]) || "_.[]".indexOf(chars[i]) >= 0)) i++;
                out.add(new Token(Tok.IDENT, new String(chars, start, i - start), null));
            } else {
                String two = new String(chars, i, Math.min(2, chars.length - i));
                String op;
                int n = 2;
                switch (two) {
                    case "==", "!=", "<=", ">=" -> op = two;
                    case "&&" -> op = "and";
                    case "||" -> op = "or";
                    default -> {
                        n = 1;
                        if (c == '<' || c == '>') {
                            op = new String(Character.toChars(c));
                        } else if (c == '!') {
                            op = "not";
                        } else {
                            throw new RuleSyntaxException("unexpected character '" + new String(Character.toChars(c)) + "'");
                        }
                    }
                }
                i += n;
                out.add(new Token(Tok.OP, op, null));
            }
        }
        return out;
    }

    private static final class RuleParser {
        final List<Token> tokens;
        int pos;

        RuleParser(List<Token> tokens) {
            this.tokens = tokens;
        }

        boolean keyword(String word) {
            if (pos >= tokens.size()) return false;
            Token t = tokens.get(pos);
            return (t.kind == Tok.IDENT && t.text.equalsIgnoreCase(word)) || (t.kind == Tok.OP && t.text.equals(word));
        }

        Expr orExpr() throws RuleSyntaxException {
            Expr left = andExpr();
            while (keyword("or")) {
                pos++;
                Expr e = new Expr(Kind.OR);
                e.left = left;
                e.right = andExpr();
                left = e;
            }
            return left;
        }

        Expr andExpr() throws RuleSyntaxException {
            Expr left = notExpr();
            while (keyword("and")) {
                pos++;
                Expr e = new Expr(Kind.AND);
                e.left = left;
                e.right = notExpr();
                left = e;
            }
            return left;
        }

        Expr notExpr() throws RuleSyntaxException {
            if (keyword("not")) {
                pos++;
                Expr e = new Expr(Kind.NOT);
                e.left = notExpr();
                return e;
            }
            return primary();
        }

        Expr primary() throws RuleSyntaxException {
            if (pos < tokens.size() && tokens.get(pos).kind == Tok.LPAREN) {
                pos++;
                Expr e = orExpr();
                if (pos >= tokens.size() || tokens.get(pos).kind != Tok.RPAREN) {
                    throw new RuleSyntaxException("missing ')'");
                }
                pos++;
                return e;
            }
            Operand left = operand();
            if (pos >= tokens.size() || tokens.get(pos).kind != Tok.OP) {
                Expr e = new Expr(Kind.TRUTHY);
                e.a = left;
                return e;
            }
            String op = tokens.get(pos).text;
            switch (op) {
                case "==", "!=", "<", "<=", ">", ">=" -> { }
                default -> {
                    Expr e = new Expr(Kind.TRUTHY);
                    e.a = left;
                    return e;
                }
            }
            pos++;
            Expr e = new Expr(Kind.COMPARE);
            e.op = op;
            e.a = left;
            e.b = operand();
            return e;
        }

        Operand operand() throws RuleSyntaxException {
            if (pos >= tokens.size()) {
                throw new RuleSyntaxException("expected a value, found the end of the rule");
            }
            Token t = tokens.get(pos);
            Operand o;
            switch (t.kind) {
                case STR -> o = new Operand(null, t.text);
                case NUM -> o = new Operand(null, t.num);
                case IDENT -> {
                    switch (t.text.toLowerCase()) {
                        case "true" -> o = new Operand(null, true);
                        case "false" -> o = new Operand(null, false);
                        case "null", "none", "nil" -> o = new Operand(null, null);
                        case "and", "or", "not" -> throw new RuleSyntaxException("expected a value, found \"" + t.text + "\"");
                        default -> {
                            for (String seg : t.text.split("\\.", -1)) {
                                if (seg.isEmpty() || splitIndexes(seg).isEmpty()) {
                                    throw new RuleSyntaxException("bad field path \"" + t.text + "\"");
                                }
                            }
                            o = new Operand(t.text, null);
                        }
                    }
                }
                default -> throw new RuleSyntaxException("expected a value, found \"" + t.text + "\"");
            }
            pos++;
            return o;
        }
    }

    private static boolean notBlank(String s) {
        return s != null && !s.isBlank();
    }
}
