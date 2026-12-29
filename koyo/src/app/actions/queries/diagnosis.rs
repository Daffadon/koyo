use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::prelude::*;
use koyo_core::SessionManager;
use koyo_core::database;
use koyo_core::models::Engine;
use uuid::Uuid;

use super::super::connections::run_with_cancel;
use crate::app::*;

const PROBE_TIMEOUT_MESSAGE: &str = "Probe timed out after 5 seconds.";

impl KoyoApp {
    pub(crate) fn reset_query_diagnosis(&mut self, tab_id: u64) -> bool {
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return false;
        };
        let changed = query.clear_diagnosis();
        changed
    }

    pub(crate) fn start_empty_result_diagnosis(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        if self.session_transaction_open(connection.session_id) {
            return;
        }
        let catalog = Arc::clone(&self.workspace.tabs[index].catalog);
        let engine = connection.profile.engine;
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        if query.running {
            return;
        }
        let Some(sql) = query.last_sql.clone() else {
            return;
        };
        let Some(output) = query.output.as_ref() else {
            return;
        };
        if output.result_sets.len() != 1 {
            return;
        }
        let Some(result) = output.result_sets.first() else {
            return;
        };
        if !result.rows.is_empty() {
            return;
        }
        let plan = match plan_empty_result_diagnosis(&sql, engine, &catalog.columns) {
            Ok(plan) => plan,
            Err(error) => {
                if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
                    query.clear_diagnosis();
                    query.diagnosis = Some(QueryDiagnosis::Failed(error));
                }
                cx.notify();
                return;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let generation = {
            let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
                return;
            };
            query.clear_diagnosis();
            query.diagnosis_stop = Some(Arc::clone(&stop));
            query.diagnosis = Some(QueryDiagnosis::Running);
            query.diagnosis_generation
        };
        cx.notify();

        let manager = self.manager.clone();
        let session_id = connection.session_id;
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = run_diagnosis_probes(manager, session_id, engine, plan, stop).await;
            let _ = result_tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("Diagnosis was stopped.".to_string()));
            let _ = this.update(cx, |app, cx| {
                let Some(index) = app.tab_index(tab_id) else {
                    return;
                };
                let TabBody::Query(query) = &mut app.workspace.tabs[index].body else {
                    return;
                };
                if query.diagnosis_generation != generation {
                    return;
                }
                query.diagnosis_stop = None;
                query.diagnosis = Some(match result {
                    Ok(report) => QueryDiagnosis::Ready(report),
                    Err(error) => QueryDiagnosis::Failed(error),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

async fn execute_probe(
    manager: &Arc<SessionManager>,
    session_id: Uuid,
    engine: Engine,
    probe: DiagnosisProbe,
) -> DiagnosisProbeResult {
    let operation_id = Uuid::new_v4();
    let run_manager = Arc::clone(manager);
    let sql = probe.sql.clone();
    let outcome = match run_with_cancel(
        DIAGNOSIS_PROBE_TIMEOUT,
        PROBE_TIMEOUT_MESSAGE,
        manager.as_ref(),
        session_id,
        operation_id,
        engine,
        async move {
            database::run_sql(&run_manager, session_id, operation_id, sql, false, false).await
        },
    )
    .await
    {
        Ok(output) => {
            if output
                .result_sets
                .iter()
                .any(|result| !result.rows.is_empty())
            {
                ProbeOutcome::Matched
            } else {
                ProbeOutcome::Empty
            }
        }
        Err(error) => ProbeOutcome::Error(error),
    };
    DiagnosisProbeResult {
        kind: probe.kind,
        label: probe.label,
        sql: probe.sql,
        outcome,
    }
}

fn diagnosis_cancelled(stop: &AtomicBool) -> bool {
    stop.load(Ordering::SeqCst)
}

async fn run_diagnosis_probes(
    manager: Arc<SessionManager>,
    session_id: Uuid,
    engine: Engine,
    plan: DiagnosisPlan,
    stop: Arc<AtomicBool>,
) -> Result<DiagnosisReport, String> {
    let Some(base) = plan
        .probes
        .iter()
        .find(|probe| probe.kind == DiagnosisProbeKind::WithoutWhere)
        .cloned()
    else {
        return Err("Diagnosis plan has no baseline probe.".into());
    };
    if diagnosis_cancelled(&stop) {
        return Err("Diagnosis was cancelled.".into());
    }
    let mut results = Vec::new();
    let base_result = execute_probe(&manager, session_id, engine, base).await;
    let base_matched = base_result.outcome == ProbeOutcome::Matched;
    results.push(base_result);
    if base_matched {
        let mut zero_only = false;
        for probe in plan
            .probes
            .iter()
            .filter(|probe| matches!(probe.kind, DiagnosisProbeKind::OnlyCondition(_)))
            .cloned()
            .collect::<Vec<_>>()
        {
            if diagnosis_cancelled(&stop) {
                return Err("Diagnosis was cancelled.".into());
            }
            let result = execute_probe(&manager, session_id, engine, probe).await;
            if result.outcome == ProbeOutcome::Empty {
                zero_only = true;
            }
            results.push(result);
        }
        if !zero_only {
            for probe in plan
                .probes
                .iter()
                .filter(|probe| matches!(probe.kind, DiagnosisProbeKind::WithoutCondition(_)))
                .cloned()
                .collect::<Vec<_>>()
            {
                if diagnosis_cancelled(&stop) {
                    return Err("Diagnosis was cancelled.".into());
                }
                let result = execute_probe(&manager, session_id, engine, probe).await;
                results.push(result);
            }
        }
    }
    Ok(build_diagnosis_report(&plan, results))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use koyo_core::models::{ColumnCatalogEntry, ConnectionProfile, SslMode};

    use super::*;

    fn column(table: &str, name: &str, data_type: &str) -> ColumnCatalogEntry {
        ColumnCatalogEntry {
            schema: "main".into(),
            table: table.into(),
            column: name.into(),
            data_type: data_type.into(),
            nullable: true,
            primary_key: false,
        }
    }

    #[tokio::test]
    async fn sqlite_diagnosis_finds_the_blocking_condition() {
        let path = std::env::temp_dir().join(format!("koyo-diagnosis-{}.db", Uuid::new_v4()));
        let manager = Arc::new(SessionManager::default());
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "diagnosis test".into(),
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
        let connection = database::connect(&manager, &profile, "")
            .await
            .expect("connect sqlite");
        let session_id = connection.session_id;
        database::run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, status TEXT, score INTEGER)"
                .into(),
            false,
            false,
        )
        .await
        .expect("create table");
        database::run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "INSERT INTO users (id, name, status, score) VALUES (1, 'Alice', 'active', 10), (2, 'Bob', 'inactive', 5)".into(),
            false,
            false,
        )
        .await
        .expect("seed rows");

        let columns = vec![
            column("users", "status", "text"),
            column("users", "score", "integer"),
        ];
        let sql = "SELECT id, name FROM users WHERE status = 'active' AND score > 100";
        let plan = plan_empty_result_diagnosis(sql, Engine::Sqlite, &columns).expect("plan");
        let report = run_diagnosis_probes(
            manager.clone(),
            session_id,
            Engine::Sqlite,
            plan,
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .expect("report");

        assert!(report.summary.contains("score > 100"), "{}", report.summary);
        assert!(report.probes.iter().any(|probe| {
            probe.kind == DiagnosisProbeKind::WithoutWhere && probe.outcome == ProbeOutcome::Matched
        }));
        assert!(report.probes.iter().any(|probe| {
            probe.kind == DiagnosisProbeKind::OnlyCondition(0)
                && probe.outcome == ProbeOutcome::Matched
        }));
        assert!(report.probes.iter().any(|probe| {
            probe.kind == DiagnosisProbeKind::OnlyCondition(1)
                && probe.outcome == ProbeOutcome::Empty
        }));
        assert!(
            !report
                .probes
                .iter()
                .any(|probe| { matches!(probe.kind, DiagnosisProbeKind::WithoutCondition(_)) })
        );
        drop(manager);
        let _ = fs::remove_file(path);
    }

    #[tokio::test]
    async fn cancelled_diagnosis_stops_before_probes() {
        let manager = Arc::new(SessionManager::default());
        let plan = plan_empty_result_diagnosis(
            "SELECT * FROM users WHERE status = 'a' AND score > 1",
            Engine::Sqlite,
            &[],
        )
        .expect("plan");
        let result = run_diagnosis_probes(
            manager,
            Uuid::new_v4(),
            Engine::Sqlite,
            plan,
            Arc::new(AtomicBool::new(true)),
        )
        .await;
        assert!(
            result
                .err()
                .is_some_and(|error| error.contains("cancelled"))
        );
    }
}
