use super::is_connection_lost;

#[test]
fn distinguishes_lost_connections_from_sql_errors() {
    assert!(is_connection_lost("connection closed"));
    assert!(is_connection_lost(
        "SQLSTATE 08006: server closed the connection unexpectedly"
    ));
    assert!(is_connection_lost(
        "ORA-03113: end-of-file on communication channel"
    ));
    assert!(is_connection_lost("Session is no longer connected."));
    assert!(!is_connection_lost(
        "SQLSTATE 42P01: relation \"missing\" does not exist"
    ));
    assert!(!is_connection_lost("database is locked"));
    assert!(!is_connection_lost(
        "SQLSTATE 22P02: invalid input syntax for type integer: \"socket error\""
    ));
    assert!(!is_connection_lost(
        "ERROR 1064 (42000): You have an error near 'connection closed'"
    ));
    assert!(is_connection_lost(
        "ERROR 2006 (HY000): MySQL server has gone away"
    ));
    assert!(is_connection_lost(
        "Query exceeded 1,000 rows and did not stop after cancellation."
    ));
    assert!(is_connection_lost(
        "Query exceeded 1,000 rows and cancellation timed out."
    ));
}
