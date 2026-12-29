use super::{
    SqlRisk, sql_has_transaction_control, sql_is_read_only, sql_is_transaction_control,
    sql_may_change_schema, sql_risk, transaction_state_after,
};
use koyo_core::models::Engine;

#[test]
fn detects_schema_changing_statements() {
    assert!(sql_may_change_schema(
        "CREATE TABLE t (id int)",
        Engine::Postgres
    ));
    assert!(sql_may_change_schema(
        "select 1; ALTER TABLE t ADD COLUMN x int;",
        Engine::Postgres
    ));
    assert!(sql_may_change_schema(
        "/* note */ DROP VIEW v",
        Engine::Mysql
    ));
    assert!(sql_may_change_schema(
        "SET NOCOUNT ON\nCREATE TABLE t (id int)",
        Engine::SqlServer
    ));
    assert!(sql_may_change_schema(
        "GRANT SELECT ON t TO u",
        Engine::Postgres
    ));
    assert!(sql_may_change_schema("CALL rotate_schema()", Engine::Mysql));
    assert!(sql_may_change_schema(
        "RENAME TABLE a TO b",
        Engine::Mariadb
    ));
    assert!(sql_may_change_schema(
        "ATTACH DATABASE 'x.db' AS x",
        Engine::Sqlite
    ));
    assert!(!sql_may_change_schema("SELECT 1", Engine::Postgres));
    assert!(!sql_may_change_schema(
        "INSERT INTO t VALUES (1)",
        Engine::Postgres
    ));
    assert!(!sql_may_change_schema(
        "SELECT 'DROP TABLE t' AS note",
        Engine::Postgres
    ));
    assert!(!sql_may_change_schema(
        "SELECT comment FROM posts",
        Engine::Postgres
    ));
}

#[test]
fn detects_plain_delete() {
    assert_eq!(
        sql_risk("DELETE FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("delete from users", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("SELECT 1; DELETE FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("WITH x AS (SELECT 1) DELETE FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("DELETE FROM users RETURNING *;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("DELETE users;", Engine::SqlServer),
        Some(SqlRisk::UnfilteredDelete)
    );
}

#[test]
fn detects_cte_and_executable_comment_deletes() {
    assert_eq!(
        sql_risk(
            "WITH x AS (DELETE FROM users RETURNING *) SELECT * FROM x;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("/*!40101 DELETE FROM users */", Engine::Mysql),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("DELETE /*!40101 FROM users */", Engine::Mysql),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk(
            "WITH a AS (DELETE FROM users RETURNING *), b AS (SELECT 1 FROM t WHERE true) SELECT * FROM a;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
}

#[test]
fn detects_destructive_statements_inside_ctes() {
    assert_eq!(
        sql_risk(
            "WITH moved AS (DELETE FROM users RETURNING *) SELECT * FROM moved;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk(
            "WITH bumped AS (UPDATE users SET active = false RETURNING *) SELECT * FROM bumped;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredUpdate)
    );
    assert_eq!(
        sql_risk(
            "WITH bumped AS (UPDATE users SET active = false WHERE id = 1 RETURNING *) SELECT * FROM bumped;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk("DELETE FROM t;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("GRANT SELECT, DELETE ON users TO bob;", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk(
            "INSERT INTO users(id) VALUES (1) ON CONFLICT (id) DO UPDATE SET id = 1;",
            Engine::Postgres
        ),
        None
    );
}

#[test]
fn dollar_quoted_bodies_do_not_leak_keywords() {
    assert_eq!(
        sql_risk(
            "CREATE FUNCTION wipe() RETURNS void AS $$ BEGIN DELETE FROM users; END $$ LANGUAGE plpgsql;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "CREATE FUNCTION wipe() RETURNS void AS $body$ BEGIN DELETE FROM users; END $body$ LANGUAGE plpgsql;",
            Engine::Postgres
        ),
        None
    );
}

#[test]
fn detects_unfiltered_update_and_ddl() {
    assert_eq!(
        sql_risk("UPDATE users SET active = false;", Engine::Postgres),
        Some(SqlRisk::UnfilteredUpdate)
    );
    assert_eq!(
        sql_risk(
            "UPDATE users SET active = false WHERE id = 1;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk("TRUNCATE TABLE users;", Engine::Postgres),
        Some(SqlRisk::DestructiveDdl)
    );
    assert_eq!(
        sql_risk("DROP TABLE users;", Engine::Postgres),
        Some(SqlRisk::DestructiveDdl)
    );
    assert_eq!(
        sql_risk("EXEC('DELETE FROM users')", Engine::SqlServer),
        Some(SqlRisk::DynamicSql)
    );
    assert_eq!(
        sql_risk("DO $$ BEGIN DELETE FROM users; END $$;", Engine::Postgres),
        Some(SqlRisk::DynamicSql)
    );
    assert_eq!(
        sql_risk(
            "INSERT INTO a VALUES (1)\nUPDATE users SET active = 0",
            Engine::SqlServer
        ),
        Some(SqlRisk::UnfilteredUpdate)
    );
}

#[test]
fn rejects_dialect_comment_and_escape_bypasses() {
    // Backslash is not an escape in PostgreSQL standard strings.
    assert_eq!(
        sql_risk("SELECT '\\'; DELETE FROM users; --'", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    // `#` is not a line comment in PostgreSQL.
    assert_eq!(
        sql_risk("SELECT 1 # 2; DELETE FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    // Non-nested block comments in MySQL close on the first `*/`.
    assert_eq!(
        sql_risk("/* /* */ DELETE FROM users;", Engine::Mysql),
        Some(SqlRisk::UnfilteredDelete)
    );
    // MySQL requires whitespace after `--`; otherwise the dashes are operators.
    assert_eq!(
        sql_risk("SELECT 1--1; DELETE FROM users;", Engine::Mysql),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("SELECT 1-- DELETE FROM users;", Engine::Mysql),
        None
    );
    // MySQL backslash escapes depend on sql_mode, so ambiguous quoting is
    // treated as risky instead of trusting either interpretation.
    assert_eq!(
        sql_risk("SELECT 'x\\'; DELETE FROM users;", Engine::Mysql),
        Some(SqlRisk::ModeDependentSql)
    );
    assert_eq!(
        sql_risk("SELECT \"a\\\" \"; DELETE FROM users; -- \"", Engine::Mysql),
        Some(SqlRisk::ModeDependentSql)
    );
    assert_eq!(
        sql_risk("/*M!100100 DELETE FROM users */", Engine::Mariadb),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("SELECT arr[1]; DELETE FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk(
            "SELECT foo$tag$bar FROM t; DELETE FROM users; SELECT $tag$abc$tag$;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("SELECT $$DELETE FROM users$$", Engine::Postgres),
        None
    );
    // PostgreSQL E'...' strings do honor backslash escapes.
    assert_eq!(
        sql_risk("SELECT E'\\'; DELETE FROM users;'", Engine::Postgres),
        None
    );
}

#[test]
fn mysql_escapes_and_oracle_q_quotes_do_not_leak_keywords() {
    assert_eq!(
        sql_risk("SELECT 'it\\'s a drop table'", Engine::Mysql),
        Some(SqlRisk::ModeDependentSql)
    );
    assert_eq!(
        sql_risk("SELECT q'[it's a drop table]' FROM dual", Engine::Oracle),
        None
    );
    assert_eq!(
        sql_risk("DROP TABLE users;", Engine::Mysql),
        Some(SqlRisk::DestructiveDdl)
    );
    assert_eq!(
        sql_risk("DROP TABLE users;", Engine::Oracle),
        Some(SqlRisk::DestructiveDdl)
    );
}

#[test]
fn ignores_filtered_deletes_and_non_commands() {
    assert_eq!(
        sql_risk("DELETE FROM users WHERE id = 1;", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk(
            "DELETE FROM users WHERE id IN (SELECT id FROM x);",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "INSERT INTO users(id) VALUES (1) ON CONFLICT DO NOTHING;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "INSERT INTO users(id) VALUES (1) ON CONFLICT (id) DO UPDATE SET id = 1;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "WITH u AS (INSERT INTO users(id) VALUES (1) ON CONFLICT (id) DO UPDATE SET id = 1 RETURNING *) SELECT * FROM u;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "INSERT INTO users(id) VALUES (1) ON DUPLICATE KEY UPDATE id = 1;",
            Engine::Mysql
        ),
        None
    );
    assert_eq!(
        sql_risk(
            "ALTER TABLE c ADD FOREIGN KEY (u) REFERENCES users(id) ON DELETE CASCADE ON UPDATE CASCADE;",
            Engine::Postgres
        ),
        None
    );
    assert_eq!(
        sql_risk("SELECT * FROM users FOR UPDATE;", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk("GRANT SELECT, DELETE ON users TO bob;", Engine::Postgres),
        None
    );
}

#[test]
fn ignores_keywords_in_strings_comments_and_identifiers() {
    assert_eq!(sql_risk("-- DELETE FROM users", Engine::Postgres), None);
    assert_eq!(
        sql_risk("/* DELETE FROM users */ SELECT 1", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk("SELECT 'DELETE FROM users'", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk("SELECT \"delete\" FROM users", Engine::Postgres),
        None
    );
    assert_eq!(
        sql_risk("SELECT [delete] FROM users", Engine::SqlServer),
        None
    );
}

#[test]
fn comments_cannot_hide_a_missing_where() {
    assert_eq!(
        sql_risk("DELETE FROM users -- WHERE id = 1", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("DELETE /* WHERE id = 1 */ FROM users;", Engine::Postgres),
        Some(SqlRisk::UnfilteredDelete)
    );
}

#[test]
fn where_inside_using_subquery_does_not_count() {
    assert_eq!(
        sql_risk(
            "DELETE FROM users USING (SELECT id FROM admins WHERE active) a;",
            Engine::Postgres
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
}

#[test]
fn tracks_transaction_boundaries() {
    assert!(transaction_state_after(false, "BEGIN;", Engine::Postgres));
    assert!(transaction_state_after(
        false,
        "START TRANSACTION;",
        Engine::Mysql
    ));
    assert!(!transaction_state_after(true, "COMMIT;", Engine::Postgres));
    assert!(!transaction_state_after(
        true,
        "ROLLBACK;",
        Engine::Postgres
    ));
    assert!(transaction_state_after(
        true,
        "ROLLBACK TO SAVEPOINT s1;",
        Engine::Postgres
    ));
    assert!(!transaction_state_after(true, "END;", Engine::Postgres));
    assert!(transaction_state_after(true, "SELECT 1;", Engine::Postgres));
    assert!(transaction_state_after(
        false,
        "SET autocommit=0;",
        Engine::Mysql
    ));
    assert!(!transaction_state_after(
        true,
        "SET autocommit = 1;",
        Engine::Mysql
    ));
    assert!(transaction_state_after(
        false,
        "SET SESSION autocommit\n=\tOFF;",
        Engine::Mysql
    ));
    assert!(!transaction_state_after(
        true,
        "SET autocommit = ON;",
        Engine::Mysql
    ));
}

#[test]
fn tracks_oracle_implicit_transactions() {
    assert!(transaction_state_after(
        false,
        "INSERT INTO users VALUES (1);",
        Engine::Oracle
    ));
    assert!(transaction_state_after(
        true,
        "UPDATE users SET active = 1;",
        Engine::Oracle
    ));
    assert!(transaction_state_after(
        true,
        "SELECT 1 FROM dual;",
        Engine::Oracle
    ));
    assert!(!transaction_state_after(true, "COMMIT;", Engine::Oracle));
    assert!(!transaction_state_after(
        true,
        "CREATE TABLE t (id NUMBER);",
        Engine::Oracle
    ));
    assert!(transaction_state_after(
        false,
        "SET TRANSACTION READ ONLY;",
        Engine::Oracle
    ));
}

#[test]
fn other_statements_are_ignored() {
    assert_eq!(sql_risk("SELECT 1;", Engine::Postgres), None);
    assert_eq!(sql_risk("", Engine::Postgres), None);
}

#[test]
fn read_only_screen_accepts_selects_and_rejects_writes() {
    assert!(sql_is_read_only("SELECT 1", Engine::Postgres));
    assert!(sql_is_read_only(
        "WITH active AS (SELECT id FROM users) SELECT * FROM active;",
        Engine::Postgres
    ));
    assert!(sql_is_read_only(
        "SELECT replace(name, 'a', 'b') FROM users",
        Engine::Postgres
    ));
    assert!(sql_is_read_only(
        "SELECT 'DELETE FROM users' AS note",
        Engine::Postgres
    ));
    assert!(sql_is_read_only("VALUES (1), (2)", Engine::Sqlite));
    assert!(sql_is_read_only("SHOW TABLES", Engine::Mysql));

    assert!(!sql_is_read_only("", Engine::Postgres));
    assert!(!sql_is_read_only("DELETE FROM users", Engine::Postgres));
    assert!(!sql_is_read_only(
        "SELECT 1; DROP TABLE users",
        Engine::Postgres
    ));
    assert!(!sql_is_read_only(
        "WITH gone AS (DELETE FROM users RETURNING *) SELECT * FROM gone",
        Engine::Postgres
    ));
    assert!(!sql_is_read_only(
        "WITH cte AS (SELECT 1) UPDATE users SET active = false",
        Engine::SqlServer
    ));
    assert!(!sql_is_read_only(
        "SELECT * FROM users FOR UPDATE",
        Engine::Postgres
    ));
    assert!(!sql_is_read_only(
        "SELECT * INTO copy FROM users",
        Engine::SqlServer
    ));
    assert!(!sql_is_read_only(
        "REPLACE INTO users(id) VALUES (1)",
        Engine::Mysql
    ));
    assert!(!sql_is_read_only(
        "WITH x AS (SELECT 1) REPLACE INTO users(id) VALUES (1)",
        Engine::Mysql
    ));
    assert!(!sql_is_read_only("SELECT nextval('ids')", Engine::Postgres));
}

#[test]
fn detects_transaction_control_statements() {
    assert!(sql_has_transaction_control("BEGIN;", Engine::Postgres));
    assert!(sql_has_transaction_control(
        "START TRANSACTION",
        Engine::Mysql
    ));
    assert!(sql_has_transaction_control("COMMIT", Engine::Postgres));
    assert!(sql_has_transaction_control(
        "ROLLBACK TO SAVEPOINT s1",
        Engine::Postgres
    ));
    assert!(sql_has_transaction_control(
        "SET autocommit = 0",
        Engine::Mysql
    ));
    assert!(sql_has_transaction_control(
        "SET SESSION TRANSACTION READ ONLY",
        Engine::Oracle
    ));
    assert!(!sql_has_transaction_control(
        "UPDATE users SET active = false WHERE id = 1",
        Engine::Postgres
    ));
    assert!(!sql_has_transaction_control(
        "SELECT * FROM users",
        Engine::Postgres
    ));
    assert!(sql_has_transaction_control(
        "UPDATE t SET a = 1 WHERE id = 1\nBEGIN TRANSACTION",
        Engine::SqlServer
    ));
}

#[test]
fn detects_batch_unfiltered_dml_and_replace() {
    assert_eq!(
        sql_risk(
            "DELETE FROM users\nUPDATE t SET a = 1 WHERE id = 1",
            Engine::SqlServer
        ),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk(
            "UPDATE t SET a = 1\nDELETE FROM users WHERE id = 1",
            Engine::SqlServer
        ),
        Some(SqlRisk::UnfilteredUpdate)
    );
    assert_eq!(
        sql_risk(
            "REPLACE INTO users(id, name) VALUES (1, 'x')",
            Engine::Mysql
        ),
        Some(SqlRisk::ReplaceOverwrite)
    );
    assert_eq!(
        sql_risk(
            "INSERT OR REPLACE INTO users(id, name) VALUES (1, 'x')",
            Engine::Sqlite
        ),
        Some(SqlRisk::ReplaceOverwrite)
    );
    assert!(!sql_is_read_only("SELECT 1\nROLLBACK", Engine::SqlServer));
    assert!(sql_is_transaction_control("COMMIT", Engine::Postgres));
    assert!(sql_is_transaction_control(
        "BEGIN TRANSACTION",
        Engine::SqlServer
    ));
    assert!(!sql_is_transaction_control("SELECT 1", Engine::Postgres));
    assert!(!sql_is_transaction_control(
        "BEGIN DELETE FROM users",
        Engine::Postgres
    ));
    assert!(!sql_is_transaction_control(
        "COMMIT; DELETE FROM users",
        Engine::Postgres
    ));
}

#[test]
fn handles_clickhouse_and_cockroach_quoting() {
    assert_eq!(
        sql_risk("DELETE FROM users", Engine::CockroachDb),
        Some(SqlRisk::UnfilteredDelete)
    );
    assert_eq!(
        sql_risk("SELECT $$DELETE FROM users$$", Engine::CockroachDb),
        None
    );
    assert_eq!(
        sql_risk("SELECT E'\\'; DELETE FROM users;'", Engine::CockroachDb),
        None
    );
    assert_eq!(
        sql_risk("SELECT 'it\\'s; DELETE FROM users;'", Engine::ClickHouse),
        None
    );
    assert_eq!(
        sql_risk("SELECT `delete` FROM users", Engine::ClickHouse),
        None
    );
    assert!(!transaction_state_after(false, "BEGIN", Engine::ClickHouse));
    assert!(transaction_state_after(false, "BEGIN", Engine::CockroachDb));
}
