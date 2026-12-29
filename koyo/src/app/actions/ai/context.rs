use crate::app::*;

impl KoyoApp {
    pub(crate) fn ai_messages(&self) -> &[AiMessage] {
        self.ai
            .threads
            .iter()
            .find(|thread| thread.id == self.ai.active_thread)
            .map(|thread| thread.messages.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn ai_tool_context(&self) -> AiToolContext {
        let Some(index) = self.sidebar_index().or_else(|| self.focused_index()) else {
            return AiToolContext::default();
        };
        let Some(tab) = self.workspace.tabs.get(index) else {
            return AiToolContext::default();
        };
        let Some(profile) = tab.profile.as_ref() else {
            return AiToolContext::default();
        };
        let Some(connection) = tab.connection.as_ref() else {
            return AiToolContext::default();
        };
        AiToolContext {
            manager: Some(self.manager.clone()),
            session_id: Some(connection.session_id),
            engine: Some(profile.engine),
            database: profile.database.clone(),
            read_only: connection.profile.read_only,
            tables: tab.catalog.tables.clone(),
            objects: tab.catalog.schema_objects.clone(),
            columns: tab.catalog.columns.clone(),
        }
    }

    pub(crate) fn active_ai_thread_mut(&mut self) -> Option<&mut AiThread> {
        self.ai
            .threads
            .iter_mut()
            .find(|thread| thread.id == self.ai.active_thread)
    }
}
