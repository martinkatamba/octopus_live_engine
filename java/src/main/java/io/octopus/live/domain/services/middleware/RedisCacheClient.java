package io.octopus.live.domain.services.middleware;

import redis.clients.jedis.Jedis;
import redis.clients.jedis.JedisPool;
import redis.clients.jedis.JedisPoolConfig;

/**
 * The only class {@link RedisCacheMiddleware} reaches Jedis through. Jedis is an
 * optional dependency, so the middleware creates one of these only after
 * checking that Jedis is on the classpath, and otherwise caches in memory.
 */
final class RedisCacheClient {

    private final JedisPool pool;

    private RedisCacheClient(JedisPool pool) {
        this.pool = pool;
    }

    /** Connects and pings; throws if Redis can't be reached. */
    static RedisCacheClient connect(String host, int port) {
        JedisPoolConfig poolConfig = new JedisPoolConfig();
        poolConfig.setMaxTotal(32);
        poolConfig.setMaxIdle(8);
        JedisPool pool = new JedisPool(poolConfig, host, port, 2000);
        try (Jedis j = pool.getResource()) {
            j.ping();
        } catch (RuntimeException e) {
            pool.close();
            throw e;
        }
        return new RedisCacheClient(pool);
    }

    /** The cached value, or null. */
    String get(String key) {
        try (Jedis jedis = pool.getResource()) {
            return jedis.get(key);
        }
    }

    /** Seconds left before {@code key} expires. */
    long ttl(String key) {
        try (Jedis jedis = pool.getResource()) {
            return jedis.ttl(key);
        }
    }

    void setex(String key, int ttlSeconds, String value) {
        try (Jedis jedis = pool.getResource()) {
            jedis.setex(key, ttlSeconds, value);
        }
    }
}
