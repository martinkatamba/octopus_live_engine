package io.octopus.live.adapters.outbound;

/**
 * The libraries the SDK uses only when a blueprint asks for them: Temporal, the
 * JDBC drivers and Jedis. The POM marks them optional, so an application gets
 * them only by adding them itself. Each check runs before the class that needs
 * the library is used, so a missing one fails with the Maven coordinates to add
 * instead of a {@link NoClassDefFoundError} mid-request.
 */
public enum OptionalDependency {
    TEMPORAL("io.temporal.client.WorkflowClient", "io.temporal:temporal-sdk", "Temporal (persistence.temporal)"),
    POSTGRES("org.postgresql.ds.PGSimpleDataSource", "org.postgresql:postgresql", "the Postgres store"),
    MYSQL("com.mysql.cj.jdbc.MysqlDataSource", "com.mysql:mysql-connector-j", "the MySQL store"),
    SQLSERVER("com.microsoft.sqlserver.jdbc.SQLServerDataSource", "com.microsoft.sqlserver:mssql-jdbc", "the SQL Server store"),
    JEDIS("redis.clients.jedis.JedisPool", "redis.clients:jedis", "Redis");

    private final String className;
    private final String coordinates;
    private final String feature;

    OptionalDependency(String className, String coordinates, String feature) {
        this.className = className;
        this.coordinates = coordinates;
        this.feature = feature;
    }

    /** The Maven groupId:artifactId to add. */
    public String coordinates() {
        return coordinates;
    }

    /** Whether the library is on the classpath. */
    public boolean isPresent() {
        try {
            Class.forName(className, false, OptionalDependency.class.getClassLoader());
            return true;
        } catch (ClassNotFoundException | LinkageError e) {
            return false;
        }
    }

    /** Throws if the library is missing, naming what to add. */
    public void require() {
        if (!isPresent()) {
            throw new IllegalStateException(missingMessage());
        }
    }

    /** "Redis needs redis.clients:jedis ..." */
    public String missingMessage() {
        return feature + " needs " + coordinates + " on the classpath, and the SDK doesn't bring it:"
            + " add it to your pom.xml or build.gradle.";
    }
}
