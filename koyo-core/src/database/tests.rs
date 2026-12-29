use super::{CancelState, OperationState, QueryGuard, should_pin, should_release_pinned};
use crate::common::{TableMeta, quote_identifier};
use crate::models::{
    ColumnInfo, ConnectionProfile, Engine, FilterConnector, FilterKind, FilterOperator, SslMode,
    TableFilter, TableSort,
};
use crate::postgres::{
    build_delete, build_insert, build_table_page_query, build_table_page_query_with_cursor,
    build_update, cast_placeholder, page_column_expression, valid_type_name,
};
use uuid::Uuid;

#[test]
fn query_guard_tracks_and_respects_pre_start_cancellation() {
    let state = std::sync::Mutex::new(OperationState::default());
    let id = uuid::Uuid::new_v4();

    let guard = QueryGuard::try_begin(&state, id, CancelState::Oracle).expect("begin");
    assert!(state.lock().expect("lock").active.contains_key(&id));
    drop(guard);
    assert!(state.lock().expect("lock").active.is_empty());

    let cancelled_id = uuid::Uuid::new_v4();
    state.lock().expect("lock").cancelled.insert(cancelled_id);
    assert!(QueryGuard::try_begin(&state, cancelled_id, CancelState::Oracle).is_err());
    assert!(state.lock().expect("lock").active.is_empty());
}

#[test]
fn pool_pins_only_active_transactions() {
    assert!(!should_pin(Some((false, false)), false, false));
    assert!(!should_pin(Some((false, false)), true, false));
    assert!(should_pin(Some((false, true)), false, false));
    assert!(should_pin(Some((false, true)), true, false));
    assert!(should_pin(Some((true, false)), true, false));
    assert!(!should_pin(Some((true, false)), false, false));
    assert!(!should_pin(Some((false, true)), false, true));
}

#[test]
fn pool_releases_only_closed_or_committed_transactions() {
    assert!(should_release_pinned(Some((true, false)), true, false));
    assert!(!should_release_pinned(Some((true, false)), false, false));
    assert!(!should_release_pinned(Some((false, false)), true, false));
    assert!(!should_release_pinned(Some((true, true)), true, false));
    assert!(should_release_pinned(Some((true, true)), false, true));
}

fn column(name: &str, data_type: &str, filter_kind: FilterKind, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.to_string(),
        data_type: data_type.to_string(),
        filter_type: data_type.to_string(),
        filter_kind,
        sortable: true,
        nullable: true,
        primary_key,
        generated: false,
        identity: false,
    }
}

fn table_meta(columns: Vec<ColumnInfo>, relation_kind: &str) -> TableMeta {
    TableMeta::new(columns, Some(relation_kind.to_string()))
}

#[test]
fn quotes_embedded_identifier_quotes() {
    assert_eq!(quote_identifier("odd\"table"), "\"odd\"\"table\"");
}

#[test]
fn validates_catalog_type_names() {
    assert!(valid_type_name("timestamp with time zone"));
    assert!(valid_type_name("character varying"));
    assert!(valid_type_name("public.\"odd type\"[]"));
    assert!(valid_type_name("public.\"order-status\""));
    assert!(valid_type_name("public.\"price$\""));
    assert!(!valid_type_name("character varying(32)"));
    assert!(!valid_type_name("text OR pg_sleep(10) IS NULL"));
    assert!(!valid_type_name("text UNION SELECT current_user"));
    assert!(!valid_type_name("integer) AND EXISTS(SELECT 1"));
    assert!(!valid_type_name("text); SELECT pg_sleep(1); --"));
    assert!(!valid_type_name("\"unterminated"));
    assert!(!valid_type_name(""));
}

#[test]
fn casts_unbounded_bpchar_and_bit_and_prefixes_bytea_hex() {
    let mut char_col = column("code", "character(10)", FilterKind::Text, true);
    char_col.filter_type = "character".into();
    assert_eq!(cast_placeholder(1, &char_col), "$1::text::bpchar");

    let mut bit_col = column("flags", "bit(8)", FilterKind::Other, false);
    bit_col.filter_type = "bit".into();
    assert_eq!(cast_placeholder(2, &bit_col), "$2::text::bit varying");

    let bytea_col = column("payload", "bytea", FilterKind::Other, true);
    let expr = page_column_expression(&bytea_col);
    assert!(expr.contains("E'\\x' || encode("));
    assert!(expr.contains("32767"));
}

#[test]
fn views_skip_unsortable_first_column_in_order_by() {
    let mut payload = column("payload", "json", FilterKind::Other, false);
    payload.sortable = false;
    let label = column("label", "text", FilterKind::Text, false);
    let meta = table_meta(vec![payload, label], "v");
    let (sql, _) =
        build_table_page_query("public", "v", &meta, 0, 10, &[], None).expect("view order by");
    assert!(sql.contains("ORDER BY \"v\".\"label\" ASC"));
    assert!(!sql.contains("ORDER BY \"v\".\"payload\""));
}

#[test]
fn insert_update_delete_builders_validate_keys_and_columns() {
    use std::collections::BTreeMap;
    let meta = table_meta(
        vec![
            column("id", "integer", FilterKind::Number, true),
            column("name", "text", FilterKind::Text, false),
        ],
        "r",
    );
    let (ins, params) =
        build_insert("public", "items", &meta, BTreeMap::new()).expect("default insert");
    assert_eq!(ins, "INSERT INTO \"public\".\"items\" DEFAULT VALUES");
    assert!(params.is_empty());

    let (del, del_params) =
        build_delete("public", "items", &meta, vec![Some("1".into())], "9".into()).expect("delete");
    assert!(del.contains("DELETE FROM \"public\".\"items\" WHERE \"id\" = $1::text::integer AND xmin::text = $2::text"));
    assert_eq!(del_params, vec![Some("1".into()), Some("9".into())]);

    assert!(
        build_update(
            "public",
            "items",
            &meta,
            vec![None],
            "9".into(),
            BTreeMap::from([("name".into(), Some("a".into()))])
        )
        .is_err()
    );
}

#[test]
fn builds_parameterized_filters_and_sorted_order() {
    let meta = table_meta(
        vec![
            column("id", "integer", FilterKind::Number, true),
            column("name", "text", FilterKind::Text, false),
            column("active", "boolean", FilterKind::Boolean, false),
        ],
        "r",
    );
    let filters = vec![
        TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::Contains,
            value: Some("a_b%".into()),
            open_groups: 0,
            close_groups: 0,
        },
        TableFilter {
            connector: FilterConnector::And,
            column: "id".into(),
            operator: FilterOperator::GreaterThan,
            value: Some("2".into()),
            open_groups: 0,
            close_groups: 0,
        },
        TableFilter {
            connector: FilterConnector::And,
            column: "active".into(),
            operator: FilterOperator::IsTrue,
            value: None,
            open_groups: 0,
            close_groups: 0,
        },
    ];
    let sort = TableSort {
        column: "name".into(),
        descending: true,
        additional: Vec::new(),
    };
    let (sql, params) =
        build_table_page_query("public", "items", &meta, 10, 101, &filters, Some(&sort))
            .expect("build page query");

    assert!(sql.contains("strpos(lower(\"name\"::text), lower($1)) > 0"));
    assert!(sql.contains("\"id\" > $2::text::integer"));
    assert!(sql.contains("\"active\" IS TRUE"));
    assert!(sql.contains("ORDER BY \"items\".\"name\" DESC, \"items\".\"id\" ASC"));
    assert!(sql.contains("LIMIT 101 OFFSET 10"));
    assert_eq!(params, vec![Some("a_b%".into()), Some("2".into())]);
}

#[test]
fn keyset_page_query_uses_cursor_and_drops_offset() {
    let mut id = column("id", "integer", FilterKind::Number, true);
    id.nullable = false;
    let mut name = column("name", "text", FilterKind::Text, false);
    name.nullable = false;
    let meta = table_meta(vec![id, name], "r");
    let sort = TableSort {
        column: "name".into(),
        descending: false,
        additional: Vec::new(),
    };
    let cursor = vec![Some("Ada".into()), Some("7".into())];
    let (sql, params) = build_table_page_query_with_cursor(
        "public",
        "items",
        &meta,
        100,
        2,
        &[],
        Some(&sort),
        Some(&cursor),
    )
    .expect("build cursor query");
    assert!(sql.contains("\"name\" > $1::text::text"));
    assert!(sql.contains("\"name\" = $2::text::text"));
    assert!(sql.contains("\"id\" > $3::text::integer"));
    assert!(sql.contains("ORDER BY \"items\".\"name\" ASC, \"items\".\"id\" ASC"));
    assert!(sql.contains("LIMIT 2"));
    assert!(!sql.contains("OFFSET"));
    assert_eq!(
        params,
        vec![
            Some("Ada".to_string()),
            Some("Ada".to_string()),
            Some("7".to_string()),
        ]
    );
}

#[test]
fn casts_use_type_without_typmod() {
    use crate::postgres::build_update;
    use std::collections::BTreeMap;

    let mut code = column("code", "character varying(3)", FilterKind::Text, true);
    code.filter_type = "character varying".into();
    let meta = table_meta(vec![code], "r");
    let filter = TableFilter {
        connector: FilterConnector::And,
        column: "code".into(),
        operator: FilterOperator::Equals,
        value: Some("abcdef".into()),
        open_groups: 0,
        close_groups: 0,
    };
    let (sql, _) = build_table_page_query("public", "items", &meta, 0, 101, &[filter], None)
        .expect("build filter query");
    assert!(sql.contains("\"code\" = $1::text::character varying"));
    assert!(!sql.contains("character varying(3)"));

    let values = BTreeMap::from([("code".to_string(), Some("abcdef".to_string()))]);
    let (update_sql, _) = build_update(
        "public",
        "items",
        &meta,
        vec![Some("a".into())],
        "7".into(),
        values,
    )
    .expect("build update");
    assert!(update_sql.contains("\"code\" = $1::text::character varying"));
    assert!(!update_sql.contains("character varying(3)"));
}

#[test]
fn builds_multi_column_sort_and_parenthesized_filters() {
    let meta = table_meta(
        vec![
            column("id", "integer", FilterKind::Number, true),
            column("name", "text", FilterKind::Text, false),
            column("active", "boolean", FilterKind::Boolean, false),
        ],
        "r",
    );
    let filters = vec![
        TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::Contains,
            value: Some("ann".into()),
            open_groups: 1,
            close_groups: 0,
        },
        TableFilter {
            connector: FilterConnector::Or,
            column: "active".into(),
            operator: FilterOperator::IsTrue,
            value: None,
            open_groups: 0,
            close_groups: 1,
        },
    ];
    let sort = TableSort {
        column: "name".into(),
        descending: true,
        additional: vec![crate::models::TableSortKey {
            column: "id".into(),
            descending: false,
        }],
    };
    let (sql, _) = build_table_page_query("public", "items", &meta, 0, 10, &filters, Some(&sort))
        .expect("build multi sort query");
    assert!(sql.contains("WHERE ("));
    assert!(sql.contains(")"));
    assert!(sql.contains("ORDER BY \"items\".\"name\" DESC, \"items\".\"id\" ASC"));
}

#[test]
fn rejects_sort_on_column_without_btree_order() {
    let mut payload = column("payload", "json", FilterKind::Other, false);
    payload.sortable = false;
    let meta = table_meta(vec![payload], "r");
    let sort = TableSort {
        column: "payload".into(),
        descending: false,
        additional: Vec::new(),
    };
    assert!(build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&sort)).is_err());
}

#[test]
fn views_use_no_xmin_or_ctid() {
    let meta = table_meta(vec![column("label", "text", FilterKind::Text, false)], "v");
    let (sql, _) = build_table_page_query("public", "item_view", &meta, 0, 101, &[], None)
        .expect("build view query");
    assert!(!sql.contains("xmin"));
    assert!(!sql.contains("ctid"));
    assert!(sql.contains("ORDER BY \"item_view\".\"label\" ASC"));
}

#[test]
fn keyless_tables_use_ctid_for_stable_paging() {
    let meta = table_meta(vec![column("label", "text", FilterKind::Text, false)], "r");
    let (default_sql, _) = build_table_page_query("public", "items", &meta, 0, 101, &[], None)
        .expect("build default query");
    assert!(default_sql.contains("ORDER BY ctid"));

    let sort = TableSort {
        column: "label".into(),
        descending: false,
        additional: Vec::new(),
    };
    let (sorted_sql, _) =
        build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&sort))
            .expect("build sorted query");
    assert!(sorted_sql.contains("ORDER BY \"items\".\"label\" ASC, ctid"));

    let partitioned = table_meta(vec![column("label", "text", FilterKind::Text, false)], "p");
    let (partitioned_sql, _) =
        build_table_page_query("public", "items", &partitioned, 0, 101, &[], None)
            .expect("build partitioned query");
    assert!(partitioned_sql.contains("ORDER BY tableoid, ctid"));
}

#[test]
fn rejects_operator_that_does_not_fit_column_type() {
    let meta = table_meta(vec![column("id", "integer", FilterKind::Number, true)], "r");
    let filter = TableFilter {
        connector: FilterConnector::And,
        column: "id".into(),
        operator: FilterOperator::Contains,
        value: Some("1".into()),
        open_groups: 0,
        close_groups: 0,
    };
    assert!(build_table_page_query("public", "items", &meta, 0, 101, &[filter], None).is_err());
}

#[test]
fn rejects_missing_values_and_unknown_columns() {
    let meta = table_meta(vec![column("name", "text", FilterKind::Text, false)], "r");
    let missing_value = TableFilter {
        connector: FilterConnector::And,
        column: "name".into(),
        operator: FilterOperator::Equals,
        value: None,
        open_groups: 0,
        close_groups: 0,
    };
    assert!(
        build_table_page_query("public", "items", &meta, 0, 101, &[missing_value], None).is_err()
    );
    let empty_string = TableFilter {
        connector: FilterConnector::And,
        column: "name".into(),
        operator: FilterOperator::Equals,
        value: Some(String::new()),
        open_groups: 0,
        close_groups: 0,
    };
    let (sql, params) =
        build_table_page_query("public", "items", &meta, 0, 101, &[empty_string], None)
            .expect("empty string filter");
    assert!(sql.contains("WHERE \"name\" = $1"));
    assert_eq!(params, vec![Some(String::new())]);

    let unknown_column = TableFilter {
        connector: FilterConnector::And,
        column: "missing".into(),
        operator: FilterOperator::IsNull,
        value: None,
        open_groups: 0,
        close_groups: 0,
    };
    assert!(
        build_table_page_query("public", "items", &meta, 0, 101, &[unknown_column], None).is_err()
    );

    let unknown_sort = TableSort {
        column: "missing".into(),
        descending: false,
        additional: Vec::new(),
    };
    assert!(
        build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&unknown_sort)).is_err()
    );
}

#[test]
fn other_columns_only_accept_null_filters() {
    let meta = table_meta(
        vec![column("payload", "jsonb", FilterKind::Other, false)],
        "r",
    );
    let null_filter = TableFilter {
        connector: FilterConnector::And,
        column: "payload".into(),
        operator: FilterOperator::IsNull,
        value: None,
        open_groups: 0,
        close_groups: 0,
    };
    assert!(build_table_page_query("public", "items", &meta, 0, 101, &[null_filter], None).is_ok());

    let equals_filter = TableFilter {
        connector: FilterConnector::And,
        column: "payload".into(),
        operator: FilterOperator::Equals,
        value: Some("{}".into()),
        open_groups: 0,
        close_groups: 0,
    };
    assert!(
        build_table_page_query("public", "items", &meta, 0, 101, &[equals_filter], None).is_err()
    );
}

#[tokio::test]
#[ignore = "requires KOYO_TEST_DATABASE_URL"]
async fn applies_staged_grid_changes_and_rejects_stale_rows() {
    use crate::common::ensure_one_row;
    use crate::models::SchemaObjectKind;
    use crate::postgres::{
        build_delete, build_insert, build_update, list_database_metadata_pg, list_foreign_keys_pg,
        list_indexes_pg, list_schema_objects_pg, load_table_meta, sql_params,
    };
    use std::collections::BTreeMap;
    use tokio_postgres::NoTls;

    let url = std::env::var("KOYO_TEST_DATABASE_URL")
        .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
    let (mut client, connection) = tokio_postgres::connect(&url, NoTls)
        .await
        .expect("connect to test database");
    let connection_task = tokio::spawn(connection);
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let table = format!("koyo_grid_test_{suffix}");
    let keyless = format!("koyo_keyless_test_{suffix}");
    let child = format!("koyo_child_test_{suffix}");

    client
        .batch_execute(&format!(
            "CREATE TABLE public.{table} (
                     id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
                     name text NOT NULL,
                     note text,
                     code varchar(3)
                 );
                 CREATE TABLE public.{keyless} (label text);
                 CREATE TABLE public.{child} (
                     id bigint PRIMARY KEY,
                     parent_id bigint REFERENCES public.{table}(id)
                 );
                 INSERT INTO public.{table} (name, note, code) VALUES ('seed', 'old', 'abc');"
        ))
        .await
        .expect("create fixture tables");

    let objects = list_schema_objects_pg(&client)
        .await
        .expect("list schema objects");
    assert!(objects.iter().any(|object| object.schema == "public"
        && object.name == table
        && object.kind == SchemaObjectKind::Table));

    let keys = list_foreign_keys_pg(&client, "public", &child)
        .await
        .expect("list foreign keys");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].table, child);
    assert_eq!(keys[0].column, "parent_id");
    assert_eq!(keys[0].referenced_schema, "public");
    assert_eq!(keys[0].referenced_table, table);
    assert_eq!(keys[0].referenced_column, "id");
    assert!(!keys[0].constraint_name.is_empty());

    let inbound = list_foreign_keys_pg(&client, "public", &table)
        .await
        .expect("list foreign keys by target");
    assert!(
        inbound
            .iter()
            .any(|key| key.table == child && key.referenced_table == table)
    );
    let indexes = list_indexes_pg(&client, "public", &table)
        .await
        .expect("list indexes");
    assert!(indexes.iter().any(|index| index.primary));

    let groups = list_database_metadata_pg(&client)
        .await
        .expect("list database metadata");
    assert!(groups.iter().any(|group| group.name == "System Info"));
    assert!(groups.iter().any(|group| group.name == "Roles"));
    assert!(!groups.iter().any(|group| group.name == "Schemas"));
    assert!(groups.iter().all(|group| !group.items.is_empty()));
    assert!(
        groups
            .iter()
            .flat_map(|group| group.items.iter())
            .all(|item| !item.name.is_empty())
    );

    let meta = load_table_meta(&client, "public", &table)
        .await
        .expect("read table metadata");
    assert!(meta.editable());
    assert_eq!(meta.columns[0].filter_kind, FilterKind::Number);
    assert_eq!(meta.columns[1].filter_kind, FilterKind::Text);
    assert!(
        !load_table_meta(&client, "public", &keyless)
            .await
            .expect("read keyless metadata")
            .editable()
    );

    let filters = vec![TableFilter {
        connector: FilterConnector::And,
        column: "name".into(),
        operator: FilterOperator::Contains,
        value: Some("see".into()),
        open_groups: 0,
        close_groups: 0,
    }];
    let sort = TableSort {
        column: "name".into(),
        descending: true,
        additional: Vec::new(),
    };
    let (page_sql, page_params) =
        build_table_page_query("public", &table, &meta, 0, 10, &filters, Some(&sort))
            .expect("build filtered page query");
    let page_rows = client
        .query(&page_sql, &sql_params(&page_params))
        .await
        .expect("execute filtered page query");
    assert_eq!(page_rows.len(), 1);
    assert_eq!(
        page_rows[0]
            .try_get::<_, String>(2)
            .expect("read filtered name"),
        "seed"
    );

    let over_length = TableFilter {
        connector: FilterConnector::And,
        column: "code".into(),
        operator: FilterOperator::Equals,
        value: Some("abcdef".into()),
        open_groups: 0,
        close_groups: 0,
    };
    let (code_sql, code_params) =
        build_table_page_query("public", &table, &meta, 0, 10, &[over_length], None)
            .expect("build over-length filter query");
    let code_rows = client
        .query(&code_sql, &sql_params(&code_params))
        .await
        .expect("execute over-length filter query");
    assert!(code_rows.is_empty());

    client
        .batch_execute("BEGIN")
        .await
        .expect("begin user transaction");
    client
        .execute(
            &format!("UPDATE public.{table} SET note = note WHERE false"),
            &[],
        )
        .await
        .expect("assign transaction id");
    assert!(
        crate::postgres::postgres_transaction_assigned(&client)
            .await
            .expect("read transaction state")
    );
    client
        .batch_execute("ROLLBACK")
        .await
        .expect("roll back user transaction");
    assert!(
        !crate::postgres::postgres_transaction_assigned(&client)
            .await
            .expect("read transaction state")
    );

    let row = client
        .query_one(
            &format!("SELECT xmin::text, id::text FROM public.{table}"),
            &[],
        )
        .await
        .expect("read original row");
    let version: String = row.get(0);
    let id: String = row.get(1);
    let key = vec![Some(id)];

    let mut update_values = BTreeMap::new();
    update_values.insert("name".to_string(), Some("changed".to_string()));
    let (sql, params) = build_update(
        "public",
        &table,
        &meta,
        key.clone(),
        version.clone(),
        update_values,
    )
    .expect("build update");
    let transaction = client
        .transaction()
        .await
        .expect("begin update transaction");
    let count = transaction
        .execute(&sql, &sql_params(&params))
        .await
        .expect("execute update");
    ensure_one_row(count).expect("single row updated");
    transaction.commit().await.expect("commit update");

    let updated: String = client
        .query_one(&format!("SELECT name FROM public.{table}"), &[])
        .await
        .expect("read updated row")
        .get(0);
    assert_eq!(updated, "changed");

    let mut stale_values = BTreeMap::new();
    stale_values.insert("name".to_string(), Some("stale".to_string()));
    let (stale_sql, stale_params) = build_update(
        "public",
        &table,
        &meta,
        key.clone(),
        version.clone(),
        stale_values,
    )
    .expect("build stale update");
    let transaction = client.transaction().await.expect("begin stale transaction");
    let count = transaction
        .execute(&stale_sql, &sql_params(&stale_params))
        .await
        .expect("execute stale update");
    assert!(ensure_one_row(count).is_err());
    transaction
        .rollback()
        .await
        .expect("roll back stale update");

    let (delete_sql, delete_params) =
        build_delete("public", &table, &meta, key, version).expect("build stale delete");
    let transaction = client
        .transaction()
        .await
        .expect("begin delete transaction");
    let count = transaction
        .execute(&delete_sql, &sql_params(&delete_params))
        .await
        .expect("execute stale delete");
    assert!(ensure_one_row(count).is_err());
    transaction.rollback().await.expect("roll back delete");

    let mut insert_values = BTreeMap::new();
    insert_values.insert("name".to_string(), Some("new".to_string()));
    insert_values.insert("note".to_string(), None);
    let (insert_sql, insert_params) =
        build_insert("public", &table, &meta, insert_values).expect("build insert");
    let count = client
        .execute(&insert_sql, &sql_params(&insert_params))
        .await
        .expect("execute insert");
    ensure_one_row(count).expect("single row inserted");

    client
        .batch_execute(&format!(
            "DROP TABLE public.{child}; DROP TABLE public.{table}; DROP TABLE public.{keyless};"
        ))
        .await
        .expect("drop fixture tables");
    connection_task.abort();
}

fn pool_test_profile(
    engine: Engine,
    port: u16,
    database: &str,
    username: &str,
) -> ConnectionProfile {
    ConnectionProfile {
        id: Uuid::new_v4(),
        name: format!("pool test {engine:?}"),
        group: String::new(),
        engine,
        host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
        port,
        database: database.into(),
        username: username.into(),
        ssl_mode: SslMode::Disable,
        sqlite_path: String::new(),
        color: String::new(),
        read_only: false,
    }
}

#[tokio::test]
#[ignore]
async fn pools_mysql_autocommit_queries_and_pins_transactions() {
    use super::{SessionManager, connect, disconnect, ping, run_sql, transaction_open};
    use crate::models::Engine;
    use std::time::Instant;

    let port = std::env::var("KOYO_TEST_MYSQL_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(53306);
    let database = std::env::var("KOYO_TEST_MYSQL_DATABASE").unwrap_or_else(|_| "test".into());
    let profile = pool_test_profile(Engine::Mysql, port, &database, "root");
    let password = std::env::var("KOYO_TEST_MYSQL_PASSWORD").unwrap_or_else(|_| "test".into());
    let manager = SessionManager::default();
    let connection = connect(&manager, &profile, &password)
        .await
        .expect("connect mysql");
    let session_id = connection.session_id;
    ping(&manager, session_id)
        .await
        .expect("ping mysql session");
    assert!(
        !transaction_open(&manager, session_id)
            .await
            .expect("read mysql transaction state"),
        "a fresh MySQL session is not in a transaction"
    );

    let started = Instant::now();
    let (first, second) = tokio::join!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT SLEEP(0.4)".into(),
            false,
            false,
        ),
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT SLEEP(0.4)".into(),
            false,
            false,
        )
    );
    first.expect("first pooled query");
    second.expect("second pooled query");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(750),
        "mysql autocommit queries should not serialize"
    );

    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "BEGIN".into(),
        false,
        true,
    )
    .await
    .expect("begin");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "CREATE TEMPORARY TABLE pool_tx_test (id INT)".into(),
        true,
        true,
    )
    .await
    .expect("create temp table");
    let rows = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SELECT COUNT(*) FROM pool_tx_test".into(),
        true,
        true,
    )
    .await
    .expect("read temp table");
    assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "COMMIT".into(),
        true,
        false,
    )
    .await
    .expect("commit");
    assert!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT COUNT(*) FROM pool_tx_test".into(),
            false,
            false,
        )
        .await
        .is_err(),
        "mysql temp table should not survive pool reuse"
    );
    disconnect(&manager, session_id)
        .await
        .expect("disconnect mysql");
}

#[tokio::test]
#[ignore]
async fn pools_mssql_autocommit_queries_and_pins_transactions() {
    use super::{SessionManager, connect, disconnect, ping, run_sql, transaction_open};
    use crate::models::Engine;
    use std::time::Instant;

    let port = std::env::var("KOYO_TEST_MSSQL_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(51433);
    let profile = pool_test_profile(Engine::SqlServer, port, "master", "sa");
    let password =
        std::env::var("KOYO_TEST_MSSQL_PASSWORD").unwrap_or_else(|_| "Koyo!Passw0rd".into());
    let manager = SessionManager::default();
    let connection = connect(&manager, &profile, &password)
        .await
        .expect("connect mssql");
    let session_id = connection.session_id;
    ping(&manager, session_id)
        .await
        .expect("ping mssql session");
    assert!(
        !transaction_open(&manager, session_id)
            .await
            .expect("read mssql transaction state"),
        "a fresh SQL Server session is not in a transaction"
    );

    let started = Instant::now();
    let (first, second) = tokio::join!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "WAITFOR DELAY '00:00:00.400'".into(),
            false,
            false,
        ),
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "WAITFOR DELAY '00:00:00.400'".into(),
            false,
            false,
        )
    );
    first.expect("first pooled query");
    second.expect("second pooled query");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(750),
        "mssql autocommit queries should not serialize"
    );

    let _ = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "DROP TABLE dbo.pool_tx_test".into(),
        false,
        false,
    )
    .await;
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "CREATE TABLE dbo.pool_tx_test (id INT)".into(),
        false,
        false,
    )
    .await
    .expect("create table");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "BEGIN TRANSACTION".into(),
        false,
        true,
    )
    .await
    .expect("begin");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "INSERT INTO dbo.pool_tx_test VALUES (1)".into(),
        true,
        true,
    )
    .await
    .expect("insert");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "ROLLBACK TRANSACTION".into(),
        true,
        false,
    )
    .await
    .expect("rollback");
    let rows = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SELECT COUNT(*) FROM dbo.pool_tx_test".into(),
        false,
        false,
    )
    .await
    .expect("read after rollback");
    assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
    let _ = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "DROP TABLE dbo.pool_tx_test".into(),
        false,
        false,
    )
    .await;
    disconnect(&manager, session_id)
        .await
        .expect("disconnect mssql");
}

#[tokio::test]
#[ignore]
async fn pools_oracle_autocommit_queries_and_pins_transactions() {
    use super::{SessionManager, connect, disconnect, ping, run_sql, transaction_open};
    use crate::models::Engine;
    use std::time::Instant;

    let port = std::env::var("KOYO_TEST_ORACLE_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(51521);
    let service = std::env::var("KOYO_TEST_ORACLE_SERVICE").unwrap_or_else(|_| "FREEPDB1".into());
    let profile = pool_test_profile(Engine::Oracle, port, &service, "koyo");
    let password = std::env::var("KOYO_TEST_ORACLE_PASSWORD").unwrap_or_else(|_| "test".into());
    let manager = SessionManager::default();
    let connection = connect(&manager, &profile, &password)
        .await
        .expect("connect oracle");
    let session_id = connection.session_id;
    ping(&manager, session_id)
        .await
        .expect("ping oracle session");
    assert!(
        !transaction_open(&manager, session_id)
            .await
            .expect("read oracle transaction state"),
        "a fresh Oracle session is not in a transaction"
    );

    let started = Instant::now();
    let (first, second) = tokio::join!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "BEGIN DBMS_SESSION.SLEEP(0.4); END;".into(),
            false,
            false,
        ),
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "BEGIN DBMS_SESSION.SLEEP(0.4); END;".into(),
            false,
            false,
        )
    );
    first.expect("first pooled query");
    second.expect("second pooled query");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(750),
        "oracle autocommit queries should not serialize"
    );

    let _ = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "DROP TABLE pool_tx_test".into(),
        false,
        false,
    )
    .await;
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "CREATE TABLE pool_tx_test (id NUMBER)".into(),
        false,
        false,
    )
    .await
    .expect("create table");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "INSERT INTO pool_tx_test VALUES (1)".into(),
        false,
        true,
    )
    .await
    .expect("insert");
    let rows = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SELECT COUNT(*) FROM pool_tx_test".into(),
        true,
        true,
    )
    .await
    .expect("read transaction");
    assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("1"));
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "ROLLBACK".into(),
        true,
        false,
    )
    .await
    .expect("rollback");
    let rows = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SELECT COUNT(*) FROM pool_tx_test".into(),
        false,
        false,
    )
    .await
    .expect("read after rollback");
    assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
    let _ = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "DROP TABLE pool_tx_test".into(),
        false,
        false,
    )
    .await;
    disconnect(&manager, session_id)
        .await
        .expect("disconnect oracle");
}

#[tokio::test]
#[ignore = "requires KOYO_TEST_DATABASE_URL"]
async fn pools_autocommit_queries_and_pins_transactions() {
    use super::{SessionManager, connect, disconnect, run_sql};
    use crate::models::{ConnectionProfile, Engine, SslMode};
    use std::str::FromStr;
    use std::time::Instant;

    let url = std::env::var("KOYO_TEST_DATABASE_URL")
        .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
    let config = tokio_postgres::Config::from_str(&url).expect("parse test database URL");
    let host = match config.get_hosts().first() {
        Some(tokio_postgres::config::Host::Tcp(host)) => host.clone(),
        _ => panic!("test database URL must use a TCP host"),
    };
    let profile = ConnectionProfile {
        id: Uuid::new_v4(),
        name: "pool test".into(),
        group: String::new(),
        engine: Engine::Postgres,
        host,
        port: config.get_ports().first().copied().unwrap_or(5432),
        database: config.get_dbname().unwrap_or("postgres").into(),
        username: config.get_user().unwrap_or("postgres").into(),
        ssl_mode: SslMode::Disable,
        sqlite_path: String::new(),
        color: String::new(),
        read_only: false,
    };
    use uuid::Uuid;
    let password = config
        .get_password()
        .map(|password| String::from_utf8_lossy(password).into_owned())
        .unwrap_or_default();
    let manager = SessionManager::default();
    let connection = connect(&manager, &profile, &password)
        .await
        .expect("connect pool test database");
    let session_id = connection.session_id;

    let started = Instant::now();
    let (first, second) = tokio::join!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT pg_sleep(0.4)".into(),
            false,
            false,
        ),
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT pg_sleep(0.4)".into(),
            false,
            false,
        )
    );
    first.expect("first pooled query");
    second.expect("second pooled query");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(750),
        "autocommit queries should not serialize"
    );

    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SET application_name = 'pool_leak'".into(),
        false,
        false,
    )
    .await
    .expect("set session value");
    let name = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SHOW application_name".into(),
        false,
        false,
    )
    .await
    .expect("read session value");
    assert_ne!(
        name.result_sets[0].rows[0][0].as_deref(),
        Some("pool_leak"),
        "autocommit session state must not leak between pooled queries"
    );

    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "BEGIN".into(),
        false,
        true,
    )
    .await
    .expect("begin");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "CREATE TEMP TABLE pool_tx_test (id int)".into(),
        true,
        true,
    )
    .await
    .expect("create temp table");
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "INSERT INTO pool_tx_test VALUES (1)".into(),
        true,
        true,
    )
    .await
    .expect("insert");
    let rows = run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "SELECT count(*) FROM pool_tx_test".into(),
        true,
        true,
    )
    .await
    .expect("read temp table");
    assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("1"));
    run_sql(
        &manager,
        session_id,
        Uuid::new_v4(),
        "COMMIT".into(),
        true,
        false,
    )
    .await
    .expect("commit");
    assert!(
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT count(*) FROM pool_tx_test".into(),
            false,
            false,
        )
        .await
        .is_err(),
        "committed session should be reset before pooling"
    );

    disconnect(&manager, session_id).await.expect("disconnect");
}

#[tokio::test]
#[ignore = "requires KOYO_TEST_DATABASE_URL"]
async fn cancels_a_running_statement() {
    use super::collect_query;
    use tokio_postgres::NoTls;

    let url = std::env::var("KOYO_TEST_DATABASE_URL")
        .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
    let (client, connection) = tokio_postgres::connect(&url, NoTls)
        .await
        .expect("connect to test database");
    let connection_task = tokio::spawn(connection);
    let cancel = client.cancel_token();
    let query =
        tokio::spawn(async move { collect_query(&client, "SELECT pg_sleep(10)", None).await });

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    cancel.cancel_query(NoTls).await.expect("send cancellation");
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), query)
        .await
        .expect("cancelled query returns promptly")
        .expect("query task completes");
    assert!(result.is_err(), "cancelled query should fail");
    connection_task.abort();
}

#[tokio::test]
#[ignore = "requires KOYO_TEST_DATABASE_URL"]
async fn caps_result_bytes_and_stops_after_row_cap() {
    use super::{CancelState, collect_query};
    use crate::models::SslMode;
    use tokio_postgres::NoTls;

    let url = std::env::var("KOYO_TEST_DATABASE_URL")
        .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
    let (client, connection) = tokio_postgres::connect(&url, NoTls)
        .await
        .expect("connect to test database");
    let connection_task = tokio::spawn(connection);
    let cancel = CancelState::Postgres {
        token: client.cancel_token(),
        ssl_mode: SslMode::Disable,
    };

    let output = collect_query(&client, "SELECT repeat('x', 1000000)", Some(&cancel))
        .await
        .expect("large select");
    assert!(output.truncated);
    let cell = output.result_sets[0].rows[0][0].as_deref().expect("cell");
    assert!(cell.ends_with(" [truncated]"));
    assert!(cell.len() <= crate::common::MAX_CELL_CHARS + " [truncated]".len());

    let started = std::time::Instant::now();
    let output = collect_query(&client, "SELECT generate_series(1, 5000)", Some(&cancel))
        .await
        .expect("row-capped select");
    assert!(output.truncated);
    assert!(output.result_sets[0].rows.len() <= crate::common::QUERY_ROW_LIMIT);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "cancellation should stop the oversized result promptly"
    );
    connection_task.abort();
}
