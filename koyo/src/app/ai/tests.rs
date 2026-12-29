use std::collections::BTreeMap;

use koyo_core::models::{ColumnCatalogEntry, Engine, SchemaObject, SchemaObjectKind, TableSummary};

use super::*;

#[test]
fn thread_trim_keeps_newest_messages_within_caps() {
    let mut messages = (0..AI_THREAD_MESSAGES + 20)
        .map(|index| AiMessage::user(format!("message {index}")))
        .collect::<Vec<_>>();
    trim_thread_messages(&mut messages);
    assert_eq!(messages.len(), AI_THREAD_MESSAGES);
    assert_eq!(messages.first().unwrap().content, "message 20");

    let mut oversized = vec![
        AiMessage::user("old"),
        AiMessage::assistant("x".repeat(AI_THREAD_BYTES + 1)),
    ];
    trim_thread_messages(&mut oversized);
    assert_eq!(oversized.len(), 1);
    assert_eq!(oversized[0].role, AiRole::Assistant);
}

#[test]
fn config_accepts_snake_and_camel_case() {
    let snake = AiConfig::parse(
        r#"{"base_url":"http://localhost:11434/v1","api_key":"","model":"llama3"}"#,
    )
    .expect("snake case config");
    assert_eq!(
        snake.endpoint(),
        "http://localhost:11434/v1/chat/completions"
    );

    let camel = AiConfig::parse(
            r#"{"baseUrl":"https://example.test/v1/chat/completions","apiKey":"key","model":"m","maxTokens":32,"systemPrompt":"hi"}"#,
        )
        .expect("camel case config");
    assert_eq!(camel.endpoint(), "https://example.test/v1/chat/completions");
    assert_eq!(camel.max_tokens, 32);
    assert_eq!(camel.system_prompt, "hi");

    let azure = AiConfig::parse(
            r#"{"base_url":"https://example.test/openai/deployments/gpt4?api-version=2024-06-01","model":"gpt4"}"#,
        )
        .expect("query string config");
    assert_eq!(
        azure.endpoint(),
        "https://example.test/openai/deployments/gpt4/chat/completions?api-version=2024-06-01"
    );

    assert!(AiConfig::parse(r#"{"base_url":"http://[::1]:11434/v1","model":"m"}"#).is_ok());
}

#[test]
fn providers_choose_endpoint_and_default_base_url() {
    let anthropic =
        AiConfig::parse(r#"{"provider":"claude","api_key":"k","model":"claude-sonnet-4"}"#)
            .expect("anthropic config");
    assert_eq!(anthropic.provider, AiProvider::Anthropic);
    assert_eq!(
        anthropic.endpoint(),
        "https://api.anthropic.com/v1/messages"
    );

    let gemini =
        AiConfig::parse(r#"{"provider":"gemini","api_key":"k","model":"models/gemini-2.0-flash"}"#)
            .expect("gemini config");
    assert_eq!(
        gemini.endpoint(),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.0-flash:streamGenerateContent?alt=sse"
    );

    let opencode =
        AiConfig::parse(r#"{"provider":"opencode","model":"gpt-5"}"#).expect("opencode config");
    assert_eq!(
        opencode.endpoint(),
        "https://opencode.ai/inference/openai/v1/chat/completions"
    );

    let ollama =
        AiConfig::parse(r#"{"provider":"ollama","model":"llama3"}"#).expect("ollama config");
    assert_eq!(
        ollama.endpoint(),
        "http://localhost:11434/v1/chat/completions"
    );

    let go = AiConfig::parse(r#"{"provider":"opencode-go","model":"kimi-k3"}"#)
        .expect("opencode go config");
    assert_eq!(
        go.endpoint(),
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );

    let default = AiConfig::parse(r#"{"base_url":"https://example.test/v1","model":"m"}"#)
        .expect("default provider");
    assert_eq!(default.provider, AiProvider::OpenAi);
    assert!(!AiProvider::OpenAi.allows_custom_base_url());
    assert!(!AiProvider::Anthropic.allows_custom_base_url());
    assert!(!AiProvider::Gemini.allows_custom_base_url());
    assert!(AiProvider::Ollama.allows_custom_base_url());
}

#[test]
fn provider_names_are_case_insensitive() {
    for (name, provider) in [
        ("OpenAI", AiProvider::OpenAi),
        ("Claude", AiProvider::Anthropic),
        ("GEMINI", AiProvider::Gemini),
        ("OpenCode", AiProvider::OpenCode),
        ("opencode_go", AiProvider::OpenCodeGo),
        ("Ollama", AiProvider::Ollama),
        ("", AiProvider::OpenAi),
    ] {
        let config = AiConfig::parse(&format!(r#"{{"provider":"{name}","model":"m"}}"#))
            .unwrap_or_else(|error| panic!("provider {name} rejected: {error}"));
        assert_eq!(config.provider, provider, "provider {name}");
    }
    assert!(AiConfig::parse(r#"{"provider":"nope","model":"m"}"#).is_err());
}

#[test]
fn a_leftover_provider_base_url_is_replaced() {
    let config = AiConfig::parse(
        r#"{"provider":"anthropic","base_url":"https://api.openai.com/v1","model":"claude"}"#,
    )
    .expect("stale base_url config");
    assert_eq!(config.endpoint(), "https://api.anthropic.com/v1/messages");

    let custom = AiConfig::parse(
        r#"{"provider":"anthropic","base_url":"https://proxy.test/anthropic","model":"claude"}"#,
    )
    .expect("custom base_url config");
    assert_eq!(custom.endpoint(), "https://proxy.test/anthropic/messages");
}

#[test]
fn request_bodies_follow_the_provider_schema() {
    let messages = [AiMessage::user("hi"), AiMessage::assistant("hello")];
    let refs = messages.iter().collect::<Vec<_>>();

    let anthropic = AiConfig::parse(r#"{"provider":"anthropic","model":"claude","api_key":"k"}"#)
        .expect("anthropic config");
    let body = request_body(&anthropic, "policy", &refs);
    assert_eq!(body["system"], "policy");
    assert_eq!(body["max_tokens"], 2048);
    assert_eq!(body["messages"][0]["content"], "hi");
    assert_eq!(body["messages"][1]["role"], "assistant");
    assert_eq!(body["stream"], true);

    let gemini = AiConfig::parse(r#"{"provider":"gemini","model":"gemini-2.0-flash"}"#)
        .expect("gemini config");
    let body = request_body(&gemini, "policy", &refs);
    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "policy");
    assert_eq!(body["contents"][0]["role"], "user");
    assert_eq!(body["contents"][1]["role"], "model");
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 2048);

    let openai =
        AiConfig::parse(r#"{"provider":"openai","model":"gpt-4o-mini"}"#).expect("openai config");
    let body = request_body(&openai, "policy", &refs);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][0]["content"], "policy");
    assert_eq!(body["messages"][1]["role"], "user");
}

#[test]
fn secrets_are_redacted_from_messages() {
    assert_eq!(
        redact_secret(
            "AI request failed with key sk-live-1234".into(),
            "sk-live-1234"
        ),
        "AI request failed with key [redacted]"
    );
    assert_eq!(redact_secret("plain error".into(), ""), "plain error");
    assert_eq!(redact_secret("plain error".into(), "ab"), "plain error");
}

#[test]
fn response_text_ignores_media_parts() {
    let parts = serde_json::json!([
        { "type": "text", "text": "keep" },
        { "inlineData": { "mimeType": "image/png", "data": "AAAA" } },
        { "type": "image_url", "image_url": { "url": "https://example.test/x.png" } }
    ]);
    assert_eq!(content_text(parts), "keep");
}

#[test]
fn thinking_deltas_parse_per_provider() {
    let openai = serde_json::json!({
        "choices": [{"delta": {"reasoning_content": "look"}}]
    });
    assert_eq!(
        stream_thinking_delta(&openai, AiProvider::OpenAi).as_deref(),
        Some("look")
    );

    let anthropic = serde_json::json!({
        "type": "content_block_delta",
        "delta": { "type": "thinking_delta", "thinking": "plan" }
    });
    assert_eq!(
        stream_thinking_delta(&anthropic, AiProvider::Anthropic).as_deref(),
        Some("plan")
    );

    let gemini = serde_json::json!({
        "candidates": [{ "content": { "parts": [
            { "text": "weigh options", "thought": true }
        ] } }]
    });
    assert_eq!(
        stream_thinking_delta(&gemini, AiProvider::Gemini).as_deref(),
        Some("weigh options")
    );

    let answer = serde_json::json!({ "candidates": [{ "content": { "parts": [
        { "text": "answer" }
    ] } }] });
    assert_eq!(stream_thinking_delta(&answer, AiProvider::Gemini), None);
}

#[test]
fn model_transcript_skips_activity_and_merges_assistant_rounds() {
    let messages = vec![
        AiMessage::user("check"),
        AiMessage::thinking("plan"),
        AiMessage::assistant("checking"),
        AiMessage {
            role: AiRole::Tool,
            content: r#"{"ok":true}"#.into(),
            tool: Some(AiToolTrace {
                name: "list_tables".into(),
                arguments: "{}".into(),
                done: true,
                error: false,
            }),
        },
        AiMessage::assistant("done"),
    ];
    let transcript = model_transcript_snapshot(&messages);
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0].role, AiRole::User);
    assert_eq!(transcript[1].role, AiRole::Assistant);
    assert_eq!(transcript[1].content, "checking\n\ndone");
}

#[test]
fn model_transcript_drops_leading_assistants_after_trim() {
    let mut messages = Vec::new();
    for index in 0..AI_TRANSCRIPT_LIMIT {
        messages.push(AiMessage::assistant(format!("answer {index}")));
        messages.push(AiMessage::user(format!("question {index}")));
    }
    let transcript = model_transcript_snapshot(&messages);
    assert!(transcript.len() <= AI_TRANSCRIPT_LIMIT);
    assert_eq!(
        transcript.first().map(|message| message.role),
        Some(AiRole::User)
    );
    assert!(
        transcript
            .iter()
            .all(|message| message.role != AiRole::Assistant || !message.content.is_empty())
    );
    assert!(model_transcript_snapshot(&[AiMessage::assistant("orphan")]).is_empty());
}

#[test]
fn transcript_keeps_thinking_and_tool_bubbles() {
    let mut messages = vec![AiMessage::user("check"), AiMessage::assistant("")];
    append_ai_thinking(&mut messages, "first ");
    append_ai_thinking(&mut messages, "second");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].role, AiRole::Thinking);
    assert_eq!(messages[1].content, "first second");

    append_ai_tool_call(&mut messages, "list_tables", "{}");
    assert_eq!(messages[2].role, AiRole::Tool);
    let tool = messages[2].tool.as_ref().expect("tool trace");
    assert_eq!(tool.name, "list_tables");
    assert_eq!(tool.arguments, "{}");
    assert!(!tool.done);

    finish_ai_tool_call(
        &mut messages,
        "list_tables",
        r#"{"relations":[]}"#.into(),
        false,
    );
    let tool = messages[2].tool.as_ref().expect("tool trace");
    assert!(tool.done);
    assert!(!tool.error);
    assert_eq!(messages[2].content, r#"{"relations":[]}"#);

    append_ai_delta(&mut messages, "Done");
    assert_eq!(messages[3].role, AiRole::Assistant);
    assert_eq!(messages[3].content, "Done");
}

#[test]
fn tool_only_rounds_keep_their_bubbles() {
    let mut messages = vec![AiMessage::user("check"), AiMessage::assistant("")];
    append_ai_tool_call(&mut messages, "list_columns", r#"{"table":"users"}"#);
    finish_ai_tool_call(
        &mut messages,
        "list_columns",
        r#"{"columns":[]}"#.into(),
        false,
    );
    assert_eq!(
        finish_reply(&mut messages, None),
        "AI returned an empty response."
    );
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].role, AiRole::Tool);
    assert!(!messages[1].content.is_empty());

    let mut stopped = vec![AiMessage::user("check"), AiMessage::assistant("")];
    append_ai_tool_call(&mut stopped, "list_indexes", r#"{"table":"users"}"#);
    settle_pending_tools(&mut stopped);
    let tool = stopped[1].tool.as_ref().expect("tool trace");
    assert!(tool.done);
    assert!(tool.error);
    assert!(stopped[1].content.contains("Stopped"));
}

#[test]
fn stream_deltas_parse_per_provider() {
    let anthropic = serde_json::json!({
        "type": "content_block_delta",
        "delta": { "type": "text_delta", "text": "hi" }
    });
    assert_eq!(
        stream_delta(&anthropic, AiProvider::Anthropic).as_deref(),
        Some("hi")
    );

    let gemini = serde_json::json!({
        "candidates": [{ "content": { "parts": [{ "text": "yo" }] } }]
    });
    assert_eq!(
        stream_delta(&gemini, AiProvider::Gemini).as_deref(),
        Some("yo")
    );

    let openai = serde_json::json!({"choices": [{"delta": {"content": "ok"}}]});
    assert_eq!(
        stream_delta(&openai, AiProvider::OpenAi).as_deref(),
        Some("ok")
    );

    let ping = serde_json::json!({"type": "message_start"});
    assert_eq!(stream_delta(&ping, AiProvider::Anthropic), None);
}

#[test]
fn non_stream_responses_parse_per_provider() {
    assert_eq!(
        response_text(
            r#"{"content":[{"type":"text","text":"answer"}]}"#,
            AiProvider::Anthropic
        )
        .as_deref(),
        Ok("answer")
    );
    assert_eq!(
        response_text(
            r#"{"candidates":[{"content":{"parts":[{"text":"answer"}]}}]}"#,
            AiProvider::Gemini
        )
        .as_deref(),
        Ok("answer")
    );
    assert_eq!(
        response_text(
            r#"{"choices":[{"message":{"content":"answer"}}]}"#,
            AiProvider::OpenAi
        )
        .as_deref(),
        Ok("answer")
    );
}

#[test]
fn user_prompt_appends_to_core_instead_of_replacing_it() {
    assert!(CORE_AI_PROMPT.contains("Ponytail"));
    assert!(CORE_AI_PROMPT.contains("Refuse requests unrelated"));
    assert!(CORE_AI_PROMPT.contains("Work with text only"));
    assert_eq!(effective_system_prompt(""), CORE_AI_PROMPT);
    assert_eq!(effective_system_prompt(LEGACY_AI_PROMPT), CORE_AI_PROMPT);

    let custom = effective_system_prompt("Prefer PostgreSQL syntax.");
    assert!(custom.starts_with(CORE_AI_PROMPT));
    assert!(custom.contains("Prefer PostgreSQL syntax."));
    assert!(custom.ends_with("Prefer PostgreSQL syntax."));
}

#[tokio::test]
async fn schema_tools_list_tables_and_columns() {
    let context = AiToolContext {
        engine: Some(Engine::Postgres),
        database: "shop".into(),
        tables: vec![
            TableSummary {
                schema: "public".into(),
                name: "users".into(),
                editable: true,
            },
            TableSummary {
                schema: "public".into(),
                name: "user_report".into(),
                editable: false,
            },
        ],
        objects: vec![SchemaObject {
            schema: "public".into(),
            name: "user_report".into(),
            kind: SchemaObjectKind::View,
        }],
        columns: vec![
            ColumnCatalogEntry {
                schema: "public".into(),
                table: "users".into(),
                column: "id".into(),
                data_type: "integer".into(),
                nullable: false,
                primary_key: true,
            },
            ColumnCatalogEntry {
                schema: "public".into(),
                table: "users".into(),
                column: "email".into(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
            },
        ],
        ..Default::default()
    };

    let tables = list_tables_tool(&context).expect("tables tool");
    assert_eq!(tables["engine"], "PostgreSQL");
    assert_eq!(tables["database"], "shop");
    assert!(
        tables["relations"]
            .as_array()
            .is_some_and(|relations| relations.iter().any(|relation| {
                relation["schema"] == "public"
                    && relation["name"] == "users"
                    && relation["kind"] == "table"
            }))
    );
    assert!(
        tables["relations"]
            .as_array()
            .is_some_and(|relations| relations.iter().any(|relation| {
                relation["name"] == "user_report" && relation["kind"] == "view/read-only"
            }))
    );

    let columns = AiToolKind::ListColumns
        .execute_value(serde_json::json!({"table": "users"}), &context)
        .await
        .expect("columns tool");
    assert_eq!(columns["schema"], "public");
    assert_eq!(columns["columns"][0]["name"], "id");
    assert_eq!(columns["columns"][0]["primary_key"], true);
    assert_eq!(columns["columns"][1]["data_type"], "text");
}

#[tokio::test]
async fn schema_tools_report_missing_connection_and_ambiguous_relations() {
    let empty = AiToolContext::default();
    assert!(list_tables_tool(&empty).is_err());
    assert!(
        AiToolKind::ListColumns
            .execute_value(serde_json::json!({"table": "users"}), &empty)
            .await
            .is_err()
    );

    let ambiguous = AiToolContext {
        tables: vec![
            TableSummary {
                schema: "one".into(),
                name: "users".into(),
                editable: true,
            },
            TableSummary {
                schema: "two".into(),
                name: "users".into(),
                editable: true,
            },
        ],
        columns: vec![ColumnCatalogEntry {
            schema: "two".into(),
            table: "users".into(),
            column: "id".into(),
            data_type: "integer".into(),
            nullable: false,
            primary_key: true,
        }],
        ..Default::default()
    };
    let error = AiToolKind::ListColumns
        .execute_value(serde_json::json!({"table": "users"}), &ambiguous)
        .await
        .expect_err("ambiguous relation");
    assert!(error.contains("multiple schemas"));
    let columns = AiToolKind::ListColumns
        .execute_value(
            serde_json::json!({"schema": "two", "table": "users"}),
            &ambiguous,
        )
        .await
        .expect("schema disambiguates");
    assert_eq!(columns["schema"], "two");
}

#[tokio::test]
async fn tool_registry_validates_typed_arguments() {
    let context = AiToolContext {
        engine: Some(Engine::Postgres),
        database: "shop".into(),
        tables: vec![TableSummary {
            schema: "public".into(),
            name: "users".into(),
            editable: true,
        }],
        ..Default::default()
    };

    let tables = AiToolKind::ListTables
        .execute_value(serde_json::json!({}), &context)
        .await
        .expect("typed list_tables");
    assert_eq!(tables["database"], "shop");

    let wrong_type = AiToolKind::ListColumns
        .execute_value(serde_json::json!({ "table": 12 }), &context)
        .await
        .expect_err("wrong argument type");
    assert!(
        wrong_type.contains("Invalid tool arguments"),
        "{wrong_type}"
    );

    let missing_table = AiToolKind::ListColumns
        .execute_value(serde_json::json!({}), &context)
        .await
        .expect_err("missing table");
    assert_eq!(missing_table, "Missing required string argument `table`.");

    let non_object = execute_tool_result(
        &AiToolCall {
            id: "call_1".into(),
            name: "list_tables".into(),
            arguments: "[]".into(),
        },
        &context,
    )
    .await
    .expect_err("non-object arguments");
    assert_eq!(non_object, "Tool arguments must be a JSON object.");

    let unknown = execute_tool_result(
        &AiToolCall {
            id: "call_2".into(),
            name: "drop_database".into(),
            arguments: "{}".into(),
        },
        &context,
    )
    .await
    .expect_err("unknown tool");
    assert_eq!(unknown, "Unknown tool `drop_database`.");
}

#[tokio::test]
async fn list_objects_filters_schema_and_kind() {
    let context = AiToolContext {
        engine: Some(Engine::Postgres),
        database: "shop".into(),
        tables: vec![TableSummary {
            schema: "public".into(),
            name: "users".into(),
            editable: true,
        }],
        objects: vec![
            SchemaObject {
                schema: "public".into(),
                name: "active_users".into(),
                kind: SchemaObjectKind::View,
            },
            SchemaObject {
                schema: "public".into(),
                name: "audit".into(),
                kind: SchemaObjectKind::Function,
            },
            SchemaObject {
                schema: "upstream".into(),
                name: "touch_updated".into(),
                kind: SchemaObjectKind::Trigger,
            },
        ],
        ..Default::default()
    };

    let all = AiToolKind::ListObjects
        .execute_value(serde_json::json!({}), &context)
        .await
        .expect("all objects");
    let objects = all["objects"].as_array().expect("objects array");
    assert_eq!(objects.len(), 4);
    assert!(objects.iter().any(|object| {
        object["schema"] == "public" && object["name"] == "users" && object["kind"] == "table"
    }));
    assert!(objects.iter().any(|object| object["kind"] == "view"));
    assert!(objects.iter().any(|object| object["kind"] == "function"));
    assert!(objects.iter().any(|object| object["kind"] == "trigger"));

    let functions = AiToolKind::ListObjects
        .execute_value(serde_json::json!({ "kind": "functions" }), &context)
        .await
        .expect("functions");
    assert_eq!(
        functions["objects"].as_array().map(Vec::len),
        Some(1),
        "{functions}"
    );
    assert_eq!(functions["objects"][0]["name"], "audit");

    let schema = AiToolKind::ListObjects
        .execute_value(serde_json::json!({ "schema": "UPSTREAM" }), &context)
        .await
        .expect("schema filter");
    assert_eq!(schema["objects"].as_array().map(Vec::len), Some(1));
    assert_eq!(schema["objects"][0]["name"], "touch_updated");

    let invalid = AiToolKind::ListObjects
        .execute_value(serde_json::json!({ "kind": "sequence" }), &context)
        .await
        .expect_err("invalid kind");
    assert!(invalid.contains("Unknown object kind"), "{invalid}");
}

#[test]
fn assistant_tools_exclude_dangerous_bridge_tools() {
    let assistant = assistant_tool_specs();
    assert_eq!(assistant.len(), 6);
    assert!(assistant.iter().all(|spec| {
        !AiToolKind::from_name(spec.name)
            .expect("known tool")
            .dangerous()
    }));
    assert!(tool_specs().iter().any(|spec| spec.name == "run_query"));
    assert!(
        tool_specs()
            .iter()
            .any(|spec| spec.name == "execute_mutation")
    );
}

#[tokio::test]
async fn assistant_refuses_dangerous_tools() {
    let context = AiToolContext::default();
    let error = execute_tool_result(
        &AiToolCall {
            id: "call_1".into(),
            name: "execute_mutation".into(),
            arguments: r#"{"sql":"DROP TABLE users"}"#.into(),
        },
        &context,
    )
    .await
    .expect_err("dangerous tool refused");
    assert!(
        error.contains("not available to the in-app assistant"),
        "{error}"
    );
}

#[tokio::test]
async fn dangerous_tools_query_and_mutate_sqlite_with_guards() {
    use std::sync::Arc;

    use koyo_core::SessionManager;
    use koyo_core::database;
    use koyo_core::models::{ConnectionProfile, SslMode};
    use serde_json::json;
    use uuid::Uuid;

    let database_path = std::env::temp_dir().join(format!("koyo-ai-tools-{}.db", Uuid::new_v4()));
    let manager = Arc::new(SessionManager::default());
    let profile = ConnectionProfile {
        id: Uuid::new_v4(),
        name: "ai tools test".into(),
        group: String::new(),
        engine: Engine::Sqlite,
        host: String::new(),
        port: 0,
        database: String::new(),
        username: String::new(),
        ssl_mode: SslMode::Disable,
        sqlite_path: database_path.display().to_string(),
        color: String::new(),
        read_only: false,
    };
    let connection = database::connect(&manager, &profile, "")
        .await
        .expect("connect sqlite");
    let context = AiToolContext {
        manager: Some(manager.clone()),
        session_id: Some(connection.session_id),
        engine: Some(Engine::Sqlite),
        database: "ai-tools.db".into(),
        tables: vec![TableSummary {
            schema: "main".into(),
            name: "users".into(),
            editable: true,
        }],
        ..Default::default()
    };

    let created = AiToolKind::ExecuteMutation
        .execute_value(
            json!({"sql": "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)"}),
            &context,
        )
        .await
        .expect("create table");
    assert_eq!(created["committed"], true);

    let inserted = AiToolKind::ExecuteMutation
        .execute_value(
            json!({"sql": "INSERT INTO users (id, name) VALUES (1, 'Alice'), (2, 'Bob')"}),
            &context,
        )
        .await
        .expect("insert rows");
    assert!(
        inserted["affected_rows"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|count| count == 2)),
        "{inserted}"
    );

    let rows = AiToolKind::GetTableData
        .execute_value(json!({"table": "users", "limit": 10}), &context)
        .await
        .expect("table rows");
    assert_eq!(rows["rows"].as_array().map(Vec::len), Some(2));
    assert_eq!(rows["rows"][0][1], "Alice");
    assert_eq!(rows["columns"][1]["name"], "name");

    let query = AiToolKind::RunQuery
        .execute_value(
            json!({"sql": "SELECT name FROM users ORDER BY id"}),
            &context,
        )
        .await
        .expect("select query");
    assert_eq!(query["result_sets"][0]["rows"][0][0], "Alice");

    let write_in_query = AiToolKind::RunQuery
        .execute_value(json!({"sql": "DELETE FROM users"}), &context)
        .await
        .expect_err("write rejected by query tool");
    assert!(write_in_query.contains("read-only"), "{write_in_query}");

    let unfiltered = AiToolKind::ExecuteMutation
        .execute_value(json!({"sql": "DELETE FROM users"}), &context)
        .await
        .expect_err("unfiltered delete rejected");
    assert!(unfiltered.contains("allow_unfiltered"), "{unfiltered}");

    let transaction = AiToolKind::ExecuteMutation
        .execute_value(json!({"sql": "BEGIN"}), &context)
        .await
        .expect_err("transaction control rejected");
    assert!(transaction.contains("Transaction control"), "{transaction}");

    let read_in_mutation = AiToolKind::ExecuteMutation
        .execute_value(json!({"sql": "SELECT 1"}), &context)
        .await
        .expect_err("read-only statement rejected by mutation tool");
    assert!(read_in_mutation.contains("run_query"), "{read_in_mutation}");

    let deleted = AiToolKind::ExecuteMutation
        .execute_value(
            json!({"sql": "DELETE FROM users", "allow_unfiltered": true}),
            &context,
        )
        .await
        .expect("explicit unfiltered delete");
    assert_eq!(deleted["committed"], true);
    let after = AiToolKind::RunQuery
        .execute_value(
            json!({"sql": "SELECT COUNT(*) AS count FROM users"}),
            &context,
        )
        .await
        .expect("count after delete");
    assert_eq!(after["result_sets"][0]["rows"][0][0], "0");

    database::disconnect(&manager, connection.session_id)
        .await
        .expect("disconnect");
    let _ = std::fs::remove_file(database_path);
}

#[test]
fn tool_registry_specs_match_kinds() {
    let specs = tool_specs();
    assert_eq!(specs.len(), AiToolKind::ALL.len());
    for (spec, kind) in specs.iter().zip(AiToolKind::ALL) {
        assert_eq!(spec.name, kind.name());
        assert_eq!(spec.description, kind.description());
        assert_eq!(AiToolKind::from_name(spec.name), Some(kind));
        assert_eq!(spec.parameters["type"], "object");
    }
}

#[test]
fn tool_calls_are_encoded_in_provider_requests() {
    let tools = tool_specs();
    assert!(tools.iter().any(|tool| tool.name == "list_tables"));
    assert!(tools.iter().any(|tool| tool.name == "list_objects"));
    assert!(tools.iter().any(|tool| tool.name == "list_columns"));
    assert!(tools.iter().any(|tool| tool.name == "list_constraints"));
    assert!(tools.iter().any(|tool| tool.name == "list_indexes"));
    assert!(tools.iter().any(|tool| tool.name == "list_foreign_keys"));

    let turns = vec![
        ChatTurn::User("show users".into()),
        ChatTurn::Assistant {
            content: String::new(),
            tool_calls: vec![AiToolCall {
                id: "call_1".into(),
                name: "list_columns".into(),
                arguments: r#"{"table":"users"}"#.into(),
            }],
        },
        ChatTurn::Tool {
            call_id: "call_1".into(),
            name: "list_columns".into(),
            content: r#"{"columns":[]}"#.into(),
        },
    ];

    let openai =
        AiConfig::parse(r#"{"provider":"openai","model":"gpt-4o-mini"}"#).expect("openai config");
    let body = request_body_turns(&openai, "policy", &turns, &tools);
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["name"],
        "list_columns"
    );
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["tool_call_id"], "call_1");

    let anthropic = AiConfig::parse(r#"{"provider":"anthropic","model":"claude-sonnet-4"}"#)
        .expect("anthropic config");
    let body = request_body_turns(&anthropic, "policy", &turns, &tools);
    assert!(body["tools"][0]["input_schema"].is_object());
    assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
    assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");

    let gemini = AiConfig::parse(r#"{"provider":"gemini","model":"gemini-2.5-flash"}"#)
        .expect("gemini config");
    let body = request_body_turns(&gemini, "policy", &turns, &tools);
    assert!(body["tools"][0]["functionDeclarations"].is_array());
    assert_eq!(
        body["contents"][1]["parts"][0]["functionCall"]["name"],
        "list_columns"
    );
    assert_eq!(
        body["contents"][2]["parts"][0]["functionResponse"]["name"],
        "list_columns"
    );
}

#[test]
fn stream_tool_calls_parse_per_provider() {
    let mut openai = StreamRound::default();
    consume_stream_value(
        &serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "id": "call_a",
                "type": "function",
                "function": {"name": "list_columns", "arguments": "{\"table\":"}
            }]}}]
        }),
        AiProvider::OpenAi,
        &mut openai,
    )
    .expect("openai tool start");
    consume_stream_value(
        &serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "function": {"arguments": "\"users\"}"}
            }]}}]
        }),
        AiProvider::OpenAi,
        &mut openai,
    )
    .expect("openai tool args");
    let (_, calls) = openai.into_parts();
    assert_eq!(
        calls,
        vec![AiToolCall {
            id: "call_a".into(),
            name: "list_columns".into(),
            arguments: "{\"table\":\"users\"}".into(),
        }]
    );

    let mut anthropic = StreamRound::default();
    consume_stream_value(
        &serde_json::json!({
            "type": "content_block_start",
            "index": 1,
            "content_block": {
                "type": "tool_use",
                "id": "toolu_1",
                "name": "list_indexes",
                "input": {}
            }
        }),
        AiProvider::Anthropic,
        &mut anthropic,
    )
    .expect("anthropic tool start");
    consume_stream_value(
        &serde_json::json!({
            "type": "content_block_delta",
            "index": 1,
            "delta": {"type": "input_json_delta", "partial_json": "{\"table\":\"users\"}"}
        }),
        AiProvider::Anthropic,
        &mut anthropic,
    )
    .expect("anthropic tool args");
    let (_, calls) = anthropic.into_parts();
    assert_eq!(calls[0].name, "list_indexes");
    assert_eq!(calls[0].id, "toolu_1");
    assert_eq!(calls[0].arguments, "{\"table\":\"users\"}");

    let mut gemini = StreamRound::default();
    consume_stream_value(
        &serde_json::json!({
            "candidates": [{"content": {"parts": [
                {"functionCall": {"name": "list_tables", "args": {}}}
            ]}}]
        }),
        AiProvider::Gemini,
        &mut gemini,
    )
    .expect("gemini tool call");
    let (_, calls) = gemini.into_parts();
    assert_eq!(calls[0].name, "list_tables");
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].arguments, "{}");
}

#[test]
fn stream_with_tools_executes_a_tool_and_continues() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for response_body in [
            r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"list_tables","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"message":{"content":"done"}}]}"#,
        ] {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            let body_start = loop {
                let read = stream.read(&mut buffer).expect("read request");
                assert!(read > 0, "client closed before sending a request");
                request.extend_from_slice(&buffer[..read]);
                if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    break index + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..body_start]).to_string();
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while request.len() < body_start + content_length {
                let read = stream.read(&mut buffer).expect("read request body");
                assert!(read > 0, "client closed before sending the body");
                request.extend_from_slice(&buffer[..read]);
            }
            requests.push(String::from_utf8_lossy(&request).to_string());
            write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                )
                .expect("write response");
        }
        requests
    });

    let config = AiConfig::parse(&format!(
        r#"{{"base_url":"http://{address}/v1","api_key":"secret","model":"test"}}"#
    ))
    .expect("test config");
    let context = AiToolContext {
        engine: Some(Engine::Sqlite),
        database: "app.db".into(),
        tables: vec![TableSummary {
            schema: "main".into(),
            name: "users".into(),
            editable: true,
        }],
        ..Default::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    runtime.block_on(stream_with_tools(
        &config,
        &[AiMessage::user("list tables")],
        context,
        sender,
    ));
    let requests = server.join().expect("test server");

    let mut reply = String::new();
    let mut done = false;
    let mut tool_calls = Vec::new();
    let mut tool_results = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        match event {
            AiStreamEvent::Delta(text) => reply.push_str(&text),
            AiStreamEvent::Thinking(text) => reply.push_str(&text),
            AiStreamEvent::ToolCall { name, arguments } => {
                tool_calls.push((name, arguments));
            }
            AiStreamEvent::ToolResult {
                name,
                output,
                error,
            } => tool_results.push((name, output, error)),
            AiStreamEvent::Done => done = true,
            AiStreamEvent::Error(error) => panic!("stream error: {error}"),
        }
    }
    assert_eq!(reply, "done");
    assert!(done);
    assert_eq!(tool_calls, vec![("list_tables".into(), "{}".into())]);
    assert_eq!(tool_results.len(), 1);
    assert_eq!(tool_results[0].0, "list_tables");
    assert!(!tool_results[0].2);
    assert!(tool_results[0].1.contains("users"));
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("\"tools\""), "{}", requests[0]);
    assert!(requests[1].contains("\"role\":\"tool\""), "{}", requests[1]);
    assert!(requests[1].contains("list_tables"), "{}", requests[1]);
}

#[test]
fn config_defaults_the_base_url_but_rejects_bad_fields() {
    assert!(AiConfig::parse(r#"{"model":"m"}"#).is_ok());
    assert!(AiConfig::parse(r#"{"model":""}"#).is_err());
    assert!(AiConfig::parse(r#"{"base_url":"https://example.test/v1","model":""}"#).is_err());
    assert!(AiConfig::parse(r#"{"base_url":"example.test","model":"m"}"#).is_err());
    assert!(AiConfig::parse(r#"{"base_url":"http://example.test/v1","model":"m"}"#).is_err());
    assert!(AiConfig::parse(r#"{"base_url":"http://127.0.0.1:11434/v1","model":"m"}"#).is_ok());
}

#[test]
fn stream_finish_keeps_partial_and_discards_empty_placeholder() {
    let mut messages = vec![AiMessage::user("hi"), AiMessage::assistant("partial")];
    assert_eq!(finish_reply(&mut messages, None), "");
    assert_eq!(messages[1].content, "partial");

    let mut empty = vec![AiMessage::user("hi"), AiMessage::assistant("")];
    assert_eq!(
        finish_reply(&mut empty, None),
        "AI returned an empty response."
    );
    assert_eq!(empty.len(), 1);

    let mut failed = vec![AiMessage::user("hi"), AiMessage::assistant("")];
    assert_eq!(
        finish_reply(&mut failed, Some("network failed".into())),
        "network failed"
    );
    assert_eq!(failed.len(), 1);
}

#[test]
fn compact_result_replaces_only_on_success() {
    let mut messages = vec![AiMessage::user("old"), AiMessage::assistant("old reply")];
    assert_eq!(
        apply_compact_result(&mut messages, Ok("summary".into())),
        ""
    );
    assert_eq!(messages, vec![AiMessage::summary("summary")]);

    let mut kept = vec![AiMessage::user("old")];
    assert_eq!(
        apply_compact_result(&mut kept, Err("failed".into())),
        "failed"
    );
    assert_eq!(kept, vec![AiMessage::user("old")]);
    assert_eq!(
        apply_compact_result(&mut kept, Ok("  ".into())),
        "AI returned an empty summary."
    );
}

#[test]
fn compact_chunks_respect_byte_limit_and_utf8_boundaries() {
    let messages = vec![
        AiMessage::user("alpha"),
        AiMessage::assistant("0123456789"),
        AiMessage::user("日本語"),
    ];
    let chunks = compact_chunks(&messages, 8);
    assert!(chunks.iter().all(|chunk| {
        chunk
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>()
            <= 8
    }));
    assert_eq!(
        chunks
            .iter()
            .flatten()
            .map(|message| message.content.as_str())
            .collect::<String>(),
        "alpha0123456789日本語"
    );
}

#[test]
fn transcript_snapshot_skips_empty_placeholders_and_caps_messages() {
    let mut messages = (0..AI_TRANSCRIPT_LIMIT + 4)
        .map(|index| AiMessage::user(format!("message {index}")))
        .collect::<Vec<_>>();
    messages.push(AiMessage::assistant(""));
    let snapshot = transcript_snapshot(&messages);
    assert_eq!(snapshot.len(), AI_TRANSCRIPT_LIMIT + 4);
    assert_eq!(
        snapshot.last().expect("last message").content,
        "message 103"
    );

    assert!(transcript_snapshot(&[AiMessage::assistant("")]).is_empty());
    assert_eq!(
        transcript_snapshot(&[AiMessage::user("x".repeat(AI_THREAD_BYTES + 1))]).len(),
        1
    );
}

#[test]
fn chat_stream_uses_bearer_auth_and_forwards_deltas() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        let body_start = loop {
            let read = stream.read(&mut buffer).expect("read request");
            assert!(read > 0, "client closed before sending a request");
            request.extend_from_slice(&buffer[..read]);
            if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..body_start]).to_string();
        let content_length = headers
            .lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        while request.len() < body_start + content_length {
            let read = stream.read(&mut buffer).expect("read request body");
            assert!(read > 0, "client closed before sending the body");
            request.extend_from_slice(&buffer[..read]);
        }
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write response");
        String::from_utf8_lossy(&request).to_string()
    });

    let config = AiConfig::parse(&format!(
        r#"{{"base_url":"http://{address}/v1","api_key":"secret","model":"test"}}"#
    ))
    .expect("test config");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    runtime.block_on(stream(
        &config,
        &[AiMessage::summary("prior context"), AiMessage::user("hi")],
        sender,
    ));
    let request = server.join().expect("test server");

    let mut reply = String::new();
    let mut done = false;
    while let Ok(event) = receiver.try_recv() {
        match event {
            AiStreamEvent::Delta(text) => reply.push_str(&text),
            AiStreamEvent::Done => done = true,
            AiStreamEvent::Error(error) => panic!("stream error: {error}"),
            AiStreamEvent::Thinking(_)
            | AiStreamEvent::ToolCall { .. }
            | AiStreamEvent::ToolResult { .. } => {}
        }
    }
    assert_eq!(reply, "hello world");
    assert!(done);
    assert!(request.contains("\"stream\":true"), "{request}");
    assert!(request.contains("\"model\":\"test\""), "{request}");
    assert!(
        request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer secret")),
        "{request}"
    );
    assert!(request.contains("\"content\":\"hi\""), "{request}");
    assert!(
        request.contains("\"role\":\"system\",\"content\":\"prior context\""),
        "{request}"
    );
}

#[test]
fn redirects_fail_closed_instead_of_replaying_the_request() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer);
        write!(
                stream,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:9/sink\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .expect("write response");
    });
    let config = AiConfig::parse(&format!(
        r#"{{"base_url":"http://{address}/v1","api_key":"secret","model":"test"}}"#
    ))
    .expect("test config");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
    runtime.block_on(stream(&config, &[AiMessage::user("hi")], sender));
    server.join().expect("test server");
    let mut error = String::new();
    while let Ok(event) = receiver.try_recv() {
        if let AiStreamEvent::Error(message) = event {
            error = message;
        }
    }
    assert!(error.contains("307"), "{error}");
}

#[test]
fn complete_collects_all_stream_deltas() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer);
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"one \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write response");
    });

    let config = AiConfig::parse(&format!(
        r#"{{"base_url":"http://{address}/v1","api_key":"secret","model":"test"}}"#
    ))
    .expect("test config");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let reply = runtime
        .block_on(complete(&config, &[AiMessage::user("hi")]))
        .expect("collect reply");
    server.join().expect("test server");
    assert_eq!(reply, "one two");
}

#[test]
fn sse_line_decoder_waits_for_complete_utf8_and_strips_crlf() {
    let mut buffer = vec![0xC3];
    assert!(take_sse_line(&mut buffer).is_none());
    buffer.extend_from_slice(&[0xA9, b'\r', b'\n']);
    let line = take_sse_line(&mut buffer)
        .expect("complete line")
        .expect("valid UTF-8");
    assert_eq!(line, "é");
}

#[test]
fn stream_without_done_is_an_error() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer);
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write response");
    });

    let config = AiConfig::parse(&format!(
        r#"{{"base_url":"http://{address}/v1","api_key":"secret","model":"test"}}"#
    ))
    .expect("test config");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let error = runtime
        .block_on(complete(&config, &[AiMessage::user("hi")]))
        .expect_err("missing DONE must fail");
    server.join().expect("test server");
    assert!(error.contains("before completion"), "{error}");
}

#[test]
fn provider_stream_end_markers_finish_anthropic_and_gemini() {
    let anthropic = serde_json::json!({"type": "message_stop"});
    assert!(provider_stream_finished(AiProvider::Anthropic, &anthropic));
    let gemini = serde_json::json!({"candidates": [{"finishReason": "STOP"}]});
    assert!(provider_stream_finished(AiProvider::Gemini, &gemini));
    assert!(!provider_stream_finished(AiProvider::OpenAi, &anthropic));
}

#[test]
fn response_content_extracts_text_parts() {
    let text = content_text(serde_json::json!([
        {"type": "text", "text": "hello"},
        {"type": "text", "content": " world"}
    ]));
    assert_eq!(text, "hello world");
    assert_eq!(content_text(serde_json::json!("plain")), "plain");
}

#[test]
fn config_accepts_reasoning_effort() {
    let config =
        AiConfig::parse(r#"{"model":"m","reasoningEffort":"high"}"#).expect("reasoning config");
    assert_eq!(config.reasoning_effort, Some(AiReasoning::High));
    assert_eq!(
        AiConfig::parse(r#"{"model":"m","reasoning_effort":"minimal"}"#)
            .expect("minimal alias")
            .reasoning_effort,
        Some(AiReasoning::Low)
    );
    assert!(AiConfig::parse(r#"{"model":"m","reasoning_effort":"bogus"}"#).is_err());
}

#[test]
fn request_bodies_map_reasoning_effort_per_provider() {
    let messages = [AiMessage::user("hi")];
    let refs = messages.iter().collect::<Vec<_>>();

    let openai = AiConfig::parse(
            r#"{"provider":"openai","model":"gpt-5","temperature":0.2,"max_tokens":4096,"reasoning_effort":"high"}"#,
        )
        .expect("openai reasoning config");
    let body = request_body(&openai, "policy", &refs);
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["max_completion_tokens"], 4096);
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("temperature").is_none());

    let anthropic = AiConfig::parse(
            r#"{"provider":"anthropic","model":"claude-sonnet-4","temperature":0.2,"max_tokens":2048,"reasoning_effort":"medium"}"#,
        )
        .expect("anthropic reasoning config");
    let body = request_body(&anthropic, "policy", &refs);
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 4096);
    assert_eq!(body["max_tokens"], 5120);
    assert!(body.get("temperature").is_none());

    let gemini = AiConfig::parse(
        r#"{"provider":"gemini","model":"gemini-2.5-flash","reasoning_effort":"low"}"#,
    )
    .expect("gemini reasoning config");
    let body = request_body(&gemini, "policy", &refs);
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        1024
    );

    let ignored =
        AiConfig::parse(r#"{"provider":"openai","model":"gpt-4o-mini","reasoning_effort":"high"}"#)
            .expect("unsupported reasoning config");
    assert!(
        request_body(&ignored, "policy", &refs)
            .get("reasoning_effort")
            .is_none()
    );
}

#[test]
fn model_lists_parse_provider_responses() {
    let openai = parse_models(
        AiProvider::OpenAi,
        r#"{"data":[{"id":"gpt-4o-mini"},{"id":"gpt-5"}]}"#,
    )
    .expect("openai models");
    assert_eq!(openai.len(), 2);
    assert_eq!(openai[0].id, "gpt-4o-mini");

    let anthropic = parse_models(
        AiProvider::Anthropic,
        r#"{"data":[{"id":"claude-sonnet-4","display_name":"Claude Sonnet 4"}]}"#,
    )
    .expect("anthropic models");
    assert_eq!(anthropic[0].id, "claude-sonnet-4");
    assert_eq!(anthropic[0].display_name, "Claude Sonnet 4");

    let gemini = parse_models(
            AiProvider::Gemini,
            r#"{"models":[{"name":"models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro","inputTokenLimit":1048576,"outputTokenLimit":65536,"supportedGenerationMethods":["generateContent"]},{"name":"models/embedding-001","supportedGenerationMethods":["embedContent"]}]}"#,
        )
        .expect("gemini models");
    assert_eq!(gemini.len(), 1);
    assert_eq!(gemini[0].id, "gemini-2.5-pro");
    assert_eq!(gemini[0].context_window, Some(1_048_576));
    assert_eq!(gemini[0].max_output_tokens, Some(65_536));

    let ollama = parse_models(
        AiProvider::Ollama,
        r#"{"models":[{"name":"qwen3:8b","model":"qwen3:8b"}]}"#,
    )
    .expect("ollama models");
    assert_eq!(ollama[0].id, "qwen3:8b");
}

#[test]
fn model_details_use_fetched_limits_with_known_fallbacks() {
    let known = model_details(AiProvider::OpenAi, "gpt-4o-mini", &[]);
    assert_eq!(known.max_output_tokens, Some(16_384));
    assert_eq!(known.supports_reasoning, Some(false));

    let fetched = vec![AiModel {
        id: "custom-model".into(),
        display_name: "Custom Model".into(),
        context_window: Some(32_000),
        max_output_tokens: Some(4_096),
        supports_reasoning: Some(true),
    }];
    let custom = model_details(AiProvider::OpenCode, "custom-model", &fetched);
    assert_eq!(custom.display_name, "Custom Model");
    assert_eq!(custom.context_window, Some(32_000));
    assert_eq!(custom.max_output_tokens, Some(4_096));
    assert_eq!(custom.supports_reasoning, Some(true));
}

#[test]
fn open_model_families_have_known_limits() {
    let deepseek = model_details(AiProvider::OpenCodeGo, "deepseek-r1", &[]);
    assert_eq!(deepseek.context_window, Some(64_000));
    assert_eq!(deepseek.max_output_tokens, Some(8_192));
    assert_eq!(deepseek.supports_reasoning, Some(true));

    let qwen = model_details(AiProvider::Ollama, "qwen3:8b", &[]);
    assert_eq!(qwen.context_window, Some(131_072));
    assert_eq!(qwen.max_output_tokens, Some(8_192));
    assert_eq!(qwen.supports_reasoning, Some(true));

    let llava = model_details(AiProvider::Ollama, "llama3.3:70b", &[]);
    assert_eq!(llava.max_output_tokens, Some(8_192));
    assert_eq!(llava.supports_reasoning, Some(false));

    let kimi = model_details(AiProvider::OpenCode, "kimi-k2", &[]);
    assert_eq!(kimi.context_window, Some(262_144));
    assert_eq!(kimi.max_output_tokens, Some(16_384));
}

#[test]
fn model_list_urls_follow_provider_apis() {
    assert_eq!(
        models_url(AiProvider::OpenAi, "https://api.openai.com/v1"),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        models_url(AiProvider::Anthropic, "https://api.anthropic.com/v1"),
        "https://api.anthropic.com/v1/models?limit=1000"
    );
    assert_eq!(
        models_url(
            AiProvider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta"
        ),
        "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000"
    );
    assert_eq!(
        models_url(AiProvider::Ollama, "http://localhost:11434/v1"),
        "http://localhost:11434/api/tags"
    );
}

#[test]
fn persisted_model_capability_overrides_request_heuristics() {
    let messages = [AiMessage::user("hi")];
    let refs = messages.iter().collect::<Vec<_>>();

    let enabled = AiConfig::parse(
            r#"{"provider":"openai","model":"gpt-4o-mini","reasoning_effort":"high","supports_reasoning":true}"#,
        )
        .expect("capability override config");
    assert_eq!(enabled.supports_reasoning, Some(true));
    assert_eq!(
        request_body(&enabled, "policy", &refs)["reasoning_effort"],
        "high"
    );

    let suppressed = AiConfig::parse(
            r#"{"provider":"openai","model":"gpt-5","reasoning_effort":"high","supports_reasoning":false}"#,
        )
        .expect("capability suppression config");
    assert_eq!(suppressed.supports_reasoning, Some(false));
    assert!(
        request_body(&suppressed, "policy", &refs)
            .get("reasoning_effort")
            .is_none()
    );
}

#[test]
fn model_list_rejects_remote_plain_http() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let error = runtime
        .block_on(list_models(
            AiProvider::OpenAi,
            "http://example.test/v1",
            "secret",
            &BTreeMap::new(),
        ))
        .expect_err("remote HTTP must fail");
    assert!(error.contains("https://"), "{error}");
}

#[test]
fn model_list_redacts_api_key_in_provider_errors() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer);
        let body = r#"{"error":{"message":"bad key secret-model-key"}}"#;
        write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write response");
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let error = runtime
        .block_on(list_models(
            AiProvider::OpenAi,
            &format!("http://{address}/v1"),
            "secret-model-key",
            &BTreeMap::new(),
        ))
        .expect_err("provider error expected");
    server.join().expect("test server");
    assert!(error.contains("[redacted]"), "{error}");
    assert!(!error.contains("secret-model-key"), "{error}");
}

#[test]
fn model_list_follows_anthropic_pagination() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let server = thread::spawn(move || {
        let pages = [
            r#"{"data":[{"id":"claude-a"}],"has_more":true,"last_id":"claude-a"}"#,
            r#"{"data":[{"id":"claude-b"}],"has_more":false}"#,
        ];
        for body in pages {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .expect("write response");
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let models = runtime
        .block_on(list_models(
            AiProvider::Anthropic,
            &format!("http://{address}/v1"),
            "k",
            &BTreeMap::new(),
        ))
        .expect("paginated models");
    server.join().expect("test server");
    let ids = models
        .iter()
        .map(|model| model.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["claude-a", "claude-b"]);
}
