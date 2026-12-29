use super::{SessionManager, connect, disconnect, ping, run_sql};
use crate::models::{ConnectionProfile, Engine, SslMode};
use uuid::Uuid;

#[tokio::test]
async fn ping_reports_an_open_session() {
    let path = std::env::temp_dir().join(format!("koyo-ping-{}.db", Uuid::new_v4()));
    let manager = SessionManager::default();
    let profile = ConnectionProfile {
        id: Uuid::new_v4(),
        name: "ping test".into(),
        group: String::new(),
        engine: Engine::Sqlite,
        host: String::new(),
        port: 0,
        database: String::new(),
        username: String::new(),
        ssl_mode: SslMode::Disable,
        sqlite_path: path.display().to_string(),
        color: String::new(),
        read_only: false,
    };
    let connection = connect(&manager, &profile, "")
        .await
        .expect("connect sqlite");
    ping(&manager, connection.session_id)
        .await
        .expect("ping sqlite session");
    disconnect(&manager, connection.session_id)
        .await
        .expect("disconnect");
    assert!(ping(&manager, connection.session_id).await.is_err());
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn disconnect_removes_the_session_entry() {
    let path = std::env::temp_dir().join(format!("koyo-session-{}.db", Uuid::new_v4()));
    let manager = SessionManager::default();
    let profile = ConnectionProfile {
        id: Uuid::new_v4(),
        name: "cleanup test".into(),
        group: String::new(),
        engine: Engine::Sqlite,
        host: String::new(),
        port: 0,
        database: String::new(),
        username: String::new(),
        ssl_mode: SslMode::Disable,
        sqlite_path: path.display().to_string(),
        color: String::new(),
        read_only: false,
    };
    let connection = connect(&manager, &profile, "")
        .await
        .expect("connect sqlite");
    assert!(
        manager
            .sessions
            .lock()
            .await
            .contains_key(&connection.session_id)
    );

    disconnect(&manager, connection.session_id)
        .await
        .expect("disconnect sqlite");

    assert!(
        !manager
            .sessions
            .lock()
            .await
            .contains_key(&connection.session_id)
    );
    let error = run_sql(
        &manager,
        connection.session_id,
        Uuid::new_v4(),
        "SELECT 1".into(),
        false,
        false,
    )
    .await
    .expect_err("closed session");
    assert_eq!(error, "Session is no longer connected.");
    let _ = std::fs::remove_file(path);
}
