//! Parse pasted database URLs into connection dialog fields.
//!
//! Only engines Koyo already ships are accepted. A scheme with no adapter
//! (Snowflake, BigQuery, ...) is rejected instead of being guessed as one of
//! the supported protocols.

use koyo_core::models::Engine;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ConnectionUrl {
    pub(crate) engine: Engine,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) database: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) ssl_disable: bool,
}

pub(crate) fn parse_connection_url(input: &str) -> Result<ConnectionUrl, String> {
    let url =
        url::Url::parse(input.trim()).map_err(|_| "Enter a valid connection URL.".to_string())?;
    let (engine, default_port, plain_http) = match url.scheme() {
        "postgres" | "postgresql" => (Engine::Postgres, 5432, false),
        "mysql" => (Engine::Mysql, 3306, false),
        "mariadb" => (Engine::Mariadb, 3306, false),
        "sqlserver" | "mssql" => (Engine::SqlServer, 1433, false),
        "oracle" => (Engine::Oracle, 1521, false),
        "clickhouse" => (Engine::ClickHouse, 8123, true),
        "clickhouses" => (Engine::ClickHouse, 8443, false),
        "cockroachdb" | "cockroach" | "crdb" => (Engine::CockroachDb, 26257, false),
        scheme => {
            return Err(format!(
                "No engine for \"{scheme}://\". Supported: postgres://, mysql://, mariadb://, sqlserver://, oracle://, clickhouse://, cockroachdb://."
            ));
        }
    };
    let host = match url.host() {
        Some(url::Host::Domain(host)) => host.to_string(),
        Some(url::Host::Ipv4(host)) => host.to_string(),
        Some(url::Host::Ipv6(host)) => host.to_string(),
        None => return Err("The connection URL has no host.".to_string()),
    };
    let query = url.query_pairs().collect::<Vec<_>>();
    let disabled = query.iter().any(|(key, value)| {
        matches!(
            (key.as_ref(), value.to_ascii_lowercase().as_str()),
            ("sslmode", "disable" | "allow" | "prefer")
                | ("ssl", "0" | "false" | "disable")
                | ("encrypt", "false" | "no")
        )
    });
    Ok(ConnectionUrl {
        engine,
        host,
        port: url.port().unwrap_or(default_port),
        database: decode(url.path().trim_start_matches('/')),
        username: decode(url.username()),
        password: url.password().map(decode).unwrap_or_default(),
        ssl_disable: disabled || plain_http,
    })
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high << 4 | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionUrl, parse_connection_url};

    #[test]
    fn parses_postgres_url_and_decodes_credentials() {
        let parsed =
            parse_connection_url("postgresql://ada:p%40ss@db.example.com:6543/app?sslmode=require")
                .expect("postgres url");
        assert_eq!(
            parsed,
            ConnectionUrl {
                engine: koyo_core::models::Engine::Postgres,
                host: "db.example.com".into(),
                port: 6543,
                database: "app".into(),
                username: "ada".into(),
                password: "p@ss".into(),
                ssl_disable: false,
            }
        );
    }

    #[test]
    fn applies_default_ports_and_tls_flags() {
        let mysql = parse_connection_url("mysql://root@localhost/shop?ssl=false").expect("mysql");
        assert_eq!(mysql.port, 3306);
        assert_eq!(mysql.engine, koyo_core::models::Engine::Mysql);
        assert!(mysql.ssl_disable);

        let mssql = parse_connection_url("sqlserver://sa:secret@db:1433/master?encrypt=false")
            .expect("mssql");
        assert_eq!(mssql.engine, koyo_core::models::Engine::SqlServer);
        assert_eq!(mssql.database, "master");
        assert!(mssql.ssl_disable);

        let clickhouse =
            parse_connection_url("clickhouse://analyst:secret@ch:8123/events").expect("clickhouse");
        assert_eq!(clickhouse.engine, koyo_core::models::Engine::ClickHouse);
        assert_eq!(clickhouse.port, 8123);
        assert_eq!(clickhouse.database, "events");
        assert!(clickhouse.ssl_disable);

        let clickhouses =
            parse_connection_url("clickhouses://analyst@ch/events").expect("clickhouses");
        assert_eq!(clickhouses.engine, koyo_core::models::Engine::ClickHouse);
        assert_eq!(clickhouses.port, 8443);
        assert!(!clickhouses.ssl_disable);

        let cockroach =
            parse_connection_url("cockroachdb://root@db:26257/defaultdb").expect("cockroach");
        assert_eq!(cockroach.engine, koyo_core::models::Engine::CockroachDb);
        assert_eq!(cockroach.port, 26257);
        assert_eq!(cockroach.database, "defaultdb");
    }

    #[test]
    fn rejects_unknown_scheme_instead_of_guessing() {
        let error = parse_connection_url("snowflake://user@account/db").expect_err("no adapter");
        assert!(error.contains("snowflake://"));
        assert!(error.contains("postgres://"));
        assert!(parse_connection_url("not a url").is_err());
    }

    #[test]
    fn keeps_ipv6_hosts_unbracketed() {
        let parsed = parse_connection_url("postgres://u@[::1]:5432/db").expect("ipv6");
        assert_eq!(parsed.host, "::1");
    }
}
