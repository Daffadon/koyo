use gpui_kit::component::IndexPath;
use gpui_kit::component::combobox::{ComboboxEvent, ComboboxState};
use gpui_kit::component::searchable_list::{SearchableListDelegate, SearchableListItem};
use gpui_kit::{App, Context, Entity, SharedString, Task, Window};

use crate::app::{AiModel, KoyoApp};

pub(crate) type AiModelPicker = ComboboxState<ModelListDelegate>;

#[derive(Clone, Debug)]
pub(crate) struct ModelChoice {
    id: String,
    title: SharedString,
}

impl ModelChoice {
    fn fetched(model: &AiModel) -> Self {
        Self {
            id: model.id.clone(),
            title: model.label().into(),
        }
    }

    fn custom(query: &str) -> Self {
        let id = query.trim().to_string();
        Self {
            title: format!("Use custom model: {id}").into(),
            id,
        }
    }
}

impl SearchableListItem for ModelChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.id
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ModelListDelegate {
    models: Vec<ModelChoice>,
    visible: Vec<ModelChoice>,
}

impl ModelListDelegate {
    pub(crate) fn new(models: Vec<AiModel>) -> Self {
        let models = models.iter().map(ModelChoice::fetched).collect::<Vec<_>>();
        let mut delegate = Self {
            models,
            visible: Vec::new(),
        };
        delegate.apply_query("");
        delegate
    }

    fn apply_query(&mut self, query: &str) {
        let needle = query.trim().to_ascii_lowercase();
        self.visible = self
            .models
            .iter()
            .filter(|model| {
                needle.is_empty()
                    || model.id.to_ascii_lowercase().contains(&needle)
                    || model
                        .title
                        .to_string()
                        .to_ascii_lowercase()
                        .contains(&needle)
            })
            .cloned()
            .collect();
        let query = query.trim();
        if self.visible.is_empty() && !query.is_empty() {
            self.visible.push(ModelChoice::custom(query));
        }
    }
}

impl SearchableListDelegate for ModelListDelegate {
    type Item = ModelChoice;

    fn items_count(&self, _section: usize) -> usize {
        self.visible.len()
    }

    fn item(&self, ix: IndexPath) -> Option<&Self::Item> {
        self.visible.get(ix.row)
    }

    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        Self::Item: SearchableListItem<Value = V>,
        V: PartialEq,
    {
        self.visible
            .iter()
            .position(|item| item.value() == value)
            .map(|index| IndexPath::default().row(index))
    }

    fn perform_search(&mut self, query: &str, _window: &mut Window, _cx: &mut App) -> Task<()> {
        self.apply_query(query);
        Task::ready(())
    }
}

fn combobox_event_value(event: &ComboboxEvent<ModelListDelegate>) -> Option<String> {
    match event {
        ComboboxEvent::Change(values) => values.first().cloned(),
        ComboboxEvent::Confirm(_) => None,
    }
}

pub(crate) fn subscribe_model_picker(
    picker: &Entity<AiModelPicker>,
    cx: &mut Context<KoyoApp>,
) -> gpui_kit::Subscription {
    cx.subscribe(
        picker,
        |this, _, event: &ComboboxEvent<ModelListDelegate>, cx| {
            if let Some(model_id) = combobox_event_value(event) {
                this.choose_ai_model(model_id, cx);
            }
        },
    )
}

pub(crate) fn sync_model_picker(
    picker: &Entity<AiModelPicker>,
    models: &[AiModel],
    selected: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let delegate = ModelListDelegate::new(models.to_vec());
    let selected = models
        .iter()
        .find(|model| model.id.eq_ignore_ascii_case(selected.trim()))
        .map(|model| model.id.clone());
    let values = selected.into_iter().collect::<Vec<_>>();
    picker.update(cx, |state, cx| {
        state.set_items(delegate, window, cx);
        state.set_selected_values(&values, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, display_name: &str) -> AiModel {
        AiModel {
            id: id.into(),
            display_name: display_name.into(),
            context_window: None,
            max_output_tokens: None,
            supports_reasoning: None,
        }
    }

    fn ids(delegate: &ModelListDelegate) -> Vec<&str> {
        (0..delegate.items_count(0))
            .filter_map(|index| delegate.item(IndexPath::default().row(index)))
            .map(|item| item.id.as_str())
            .collect()
    }

    #[test]
    fn delegate_filters_fetched_models() {
        let mut delegate = ModelListDelegate::new(vec![
            model("gemini-2.5-pro", "Gemini 2.5 Pro"),
            model("gemini-2.5-flash", "Gemini 2.5 Flash"),
        ]);
        assert_eq!(ids(&delegate), ["gemini-2.5-pro", "gemini-2.5-flash"]);

        delegate.apply_query("flash");
        assert_eq!(ids(&delegate), ["gemini-2.5-flash"]);

        delegate.apply_query("GEMINI-2.5-PRO");
        assert_eq!(ids(&delegate), ["gemini-2.5-pro"]);
    }

    #[test]
    fn delegate_offers_custom_model_for_unknown_query() {
        let mut delegate = ModelListDelegate::new(vec![model("gemini-2.5-pro", "Gemini 2.5 Pro")]);
        delegate.apply_query("  custom-model  ");
        assert_eq!(ids(&delegate), ["custom-model"]);
        let item = delegate
            .item(IndexPath::default().row(0))
            .expect("custom item");
        assert_eq!(item.title(), "Use custom model: custom-model");

        let mut exact = ModelListDelegate::new(vec![model("gemini-2.5-pro", "Gemini 2.5 Pro")]);
        exact.apply_query("gemini-2.5-pro");
        assert_eq!(ids(&exact), ["gemini-2.5-pro"]);
    }

    #[test]
    fn delegate_position_finds_visible_models() {
        let mut delegate = ModelListDelegate::new(vec![
            model("gemini-2.5-pro", "Gemini 2.5 Pro"),
            model("gemini-2.5-flash", "Gemini 2.5 Flash"),
        ]);
        assert_eq!(
            delegate.position(&"gemini-2.5-flash".to_string()),
            Some(IndexPath::default().row(1))
        );
        delegate.apply_query("pro");
        assert_eq!(delegate.position(&"gemini-2.5-flash".to_string()), None);
    }

    #[test]
    fn change_events_carry_the_selected_model_id() {
        let event = ComboboxEvent::Change(vec!["gemini-2.5-pro".to_string()]);
        assert_eq!(
            combobox_event_value(&event),
            Some("gemini-2.5-pro".to_string())
        );
        let confirm = ComboboxEvent::<ModelListDelegate>::Confirm(vec!["ignored".to_string()]);
        assert_eq!(combobox_event_value(&confirm), None);
    }
}
