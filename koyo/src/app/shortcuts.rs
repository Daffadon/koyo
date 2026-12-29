use std::collections::{BTreeMap, HashMap};

use gpui_kit::*;

use crate::{
    ApplyTableChanges, CloseTab, CompleteFilter, DeleteLine, DuplicateLine, FitDiagram,
    FocusErdSearch, FormatQuery, MoveLineDown, MoveLineUp, MoveTabLeft, MoveTabRight,
    NewConnection, NewTab, NextTab, NextTablePage, OpenSettings, PreviousTab, PreviousTablePage,
    QuickOpen, RefreshTable, RunQuery, ToggleAi, ToggleComment, ToggleSidebar, ZoomDiagramIn,
    ZoomDiagramOut,
};

pub(crate) struct ShortcutSpec {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) default_keys: &'static str,
    contexts: &'static [&'static str],
}

pub(crate) const SHORTCUTS: &[ShortcutSpec] = &[
    ShortcutSpec {
        id: "quick_open",
        label: "Quick open object",
        default_keys: "secondary-p",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "new_tab",
        label: "New tab",
        default_keys: "secondary-t",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "close_tab",
        label: "Close tab",
        default_keys: "secondary-w",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "next_tab",
        label: "Next tab",
        default_keys: "ctrl-tab",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "previous_tab",
        label: "Previous tab",
        default_keys: "ctrl-shift-tab",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "move_tab_left",
        label: "Move tab left",
        default_keys: "secondary-shift-pageup",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "move_tab_right",
        label: "Move tab right",
        default_keys: "secondary-shift-pagedown",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "refresh_table",
        label: "Refresh table or diagram",
        default_keys: "f5",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "apply_table_changes",
        label: "Apply staged table changes",
        default_keys: "secondary-s",
        contexts: &["Koyo && !Input"],
    },
    ShortcutSpec {
        id: "previous_table_page",
        label: "Previous table page",
        default_keys: "ctrl-left",
        contexts: &["Koyo && !Input"],
    },
    ShortcutSpec {
        id: "next_table_page",
        label: "Next table page",
        default_keys: "ctrl-right",
        contexts: &["Koyo && !Input"],
    },
    ShortcutSpec {
        id: "new_connection",
        label: "New connection",
        default_keys: "secondary-n",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "open_settings",
        label: "Open settings",
        default_keys: "secondary-,",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "focus_erd_search",
        label: "Focus ERD search",
        default_keys: "secondary-f",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "zoom_diagram_in",
        label: "Zoom diagram in",
        default_keys: "secondary-=",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "zoom_diagram_out",
        label: "Zoom diagram out",
        default_keys: "secondary--",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "fit_diagram",
        label: "Fit diagram to view",
        default_keys: "secondary-0",
        contexts: &["Koyo"],
    },
    ShortcutSpec {
        id: "toggle_sidebar",
        label: "Toggle sidebar",
        default_keys: "secondary-b",
        contexts: &["Input", "Koyo"],
    },
    ShortcutSpec {
        id: "toggle_ai",
        label: "Toggle AI panel",
        default_keys: "secondary-alt-b",
        contexts: &["Input", "Koyo"],
    },
    ShortcutSpec {
        id: "run_query",
        label: "Run query",
        default_keys: "secondary-enter",
        contexts: &["Input", "Koyo"],
    },
    ShortcutSpec {
        id: "format_query",
        label: "Format SQL",
        default_keys: "secondary-shift-f",
        contexts: &["Input", "Koyo"],
    },
    ShortcutSpec {
        id: "toggle_comment",
        label: "Toggle SQL comment",
        default_keys: "secondary-/",
        contexts: &["Input && mode == editor", "Koyo"],
    },
    ShortcutSpec {
        id: "move_line_up",
        label: "Move line up",
        default_keys: "alt-up",
        contexts: &["Input && mode == editor"],
    },
    ShortcutSpec {
        id: "move_line_down",
        label: "Move line down",
        default_keys: "alt-down",
        contexts: &["Input && mode == editor"],
    },
    ShortcutSpec {
        id: "duplicate_line",
        label: "Duplicate line",
        default_keys: "shift-alt-down",
        contexts: &["Input && mode == editor"],
    },
    ShortcutSpec {
        id: "delete_line",
        label: "Delete line",
        default_keys: "secondary-shift-k",
        contexts: &["Input && mode == editor"],
    },
    ShortcutSpec {
        id: "complete_filter",
        label: "Complete table filter",
        default_keys: "tab",
        contexts: &["TableFilter"],
    },
];

fn action_for(id: &str) -> Option<Box<dyn Action>> {
    Some(match id {
        "quick_open" => Box::new(QuickOpen),
        "new_tab" => Box::new(NewTab),
        "close_tab" => Box::new(CloseTab),
        "next_tab" => Box::new(NextTab),
        "previous_tab" => Box::new(PreviousTab),
        "move_tab_left" => Box::new(MoveTabLeft),
        "move_tab_right" => Box::new(MoveTabRight),
        "refresh_table" => Box::new(RefreshTable),
        "apply_table_changes" => Box::new(ApplyTableChanges),
        "previous_table_page" => Box::new(PreviousTablePage),
        "next_table_page" => Box::new(NextTablePage),
        "new_connection" => Box::new(NewConnection),
        "open_settings" => Box::new(OpenSettings),
        "focus_erd_search" => Box::new(FocusErdSearch),
        "zoom_diagram_in" => Box::new(ZoomDiagramIn),
        "zoom_diagram_out" => Box::new(ZoomDiagramOut),
        "fit_diagram" => Box::new(FitDiagram),
        "toggle_sidebar" => Box::new(ToggleSidebar),
        "toggle_ai" => Box::new(ToggleAi),
        "run_query" => Box::new(RunQuery),
        "format_query" => Box::new(FormatQuery),
        "toggle_comment" => Box::new(ToggleComment),
        "move_line_up" => Box::new(MoveLineUp),
        "move_line_down" => Box::new(MoveLineDown),
        "duplicate_line" => Box::new(DuplicateLine),
        "delete_line" => Box::new(DeleteLine),
        "complete_filter" => Box::new(CompleteFilter),
        _ => return None,
    })
}

pub(crate) fn keys_for<'a>(
    shortcuts: &'a BTreeMap<String, String>,
    spec: &ShortcutSpec,
) -> &'a str {
    shortcuts
        .get(spec.id)
        .map(String::as_str)
        .unwrap_or(spec.default_keys)
}

pub(crate) fn display_keys(keys: &str) -> String {
    let mut parts = Vec::new();
    let mut rest = keys;
    while !rest.is_empty() {
        if rest == "-" {
            parts.push("-");
            break;
        }
        if let Some((head, tail)) = rest.split_once('-') {
            if !head.is_empty() {
                parts.push(head);
            }
            rest = tail;
        } else {
            parts.push(rest);
            break;
        }
    }
    parts
        .into_iter()
        .map(|part| match part {
            "secondary" => "Ctrl/Cmd",
            "ctrl" => "Ctrl",
            "cmd" => "Cmd",
            "alt" => "Alt",
            "shift" => "Shift",
            "enter" => "Enter",
            "escape" => "Esc",
            "space" => "Space",
            "tab" => "Tab",
            "backspace" => "Backspace",
            "delete" => "Delete",
            "home" => "Home",
            "end" => "End",
            "up" => "Up",
            "down" => "Down",
            "left" => "Left",
            "right" => "Right",
            "pageup" => "PageUp",
            "pagedown" => "PageDown",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn canonical_keys(keys: &str, os: OperatingSystem) -> Option<String> {
    Keystroke::parse_with_os(keys, os)
        .ok()
        .map(|keystroke| keystroke.unparse(os))
}

pub(crate) fn keys_equal(a: &str, b: &str, os: OperatingSystem) -> bool {
    let Some(a) = canonical_keys(a, os) else {
        return false;
    };
    canonical_keys(b, os).as_deref() == Some(a.as_str())
}

const RESERVED_SHORTCUTS: &[(&str, &str)] = &[
    ("cmd-q", "the application menu"),
    ("cmd-h", "the window manager"),
    ("cmd-m", "the window manager"),
    ("cmd-tab", "the operating system"),
    ("cmd-shift-tab", "the operating system"),
    ("cmd-space", "the operating system"),
    ("alt-tab", "the operating system"),
    ("alt-shift-tab", "the operating system"),
    ("alt-f4", "the window manager"),
    ("ctrl-alt-delete", "the operating system"),
    ("ctrl-backspace", "the text editor"),
    ("secondary-backspace", "the text editor"),
];

fn owned_shortcut(keys: &str, os: OperatingSystem) -> Option<&'static str> {
    let keystroke = Keystroke::parse_with_os(keys, os).ok()?;
    if os != OperatingSystem::Mac && keystroke.modifiers.platform {
        return Some("the operating system");
    }
    let candidate = keystroke.unparse(os);
    RESERVED_SHORTCUTS.iter().find_map(|(keys, owner)| {
        (canonical_keys(keys, os).as_deref() == Some(candidate.as_str())).then_some(*owner)
    })
}

fn is_bare_text_key(keystroke: &Keystroke) -> bool {
    let mods = keystroke.modifiers;
    if mods.control || mods.alt || mods.platform || mods.function {
        return false;
    }
    if keystroke.key.eq_ignore_ascii_case("space") {
        return true;
    }
    let mut chars = keystroke.key.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if !ch.is_control())
}

fn binding_owner(name: &str) -> String {
    let short_name = name.rsplit("::").next().unwrap_or(name);
    if short_name == "NoAction" {
        "the editor".to_string()
    } else {
        short_name.to_string()
    }
}

/// Check keys owned by the window system and by non-Koyo editor bindings.
/// Koyo bindings are excluded because they are covered by the action map.
pub(crate) fn external_shortcut_conflict(
    keys: &str,
    os: OperatingSystem,
    cx: &App,
) -> Option<String> {
    if let Some(owner) = owned_shortcut(keys, os) {
        return Some(owner.to_string());
    }
    let candidate = Keystroke::parse_with_os(keys, os).ok()?;
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap.bindings().find_map(|binding| {
        let name = binding.action().name();
        if name.starts_with("koyo::") {
            return None;
        }
        let short_name = name.rsplit("::").next().unwrap_or(name);
        if short_name == "Unbind" {
            return None;
        }
        let keystrokes = binding.keystrokes();
        (keystrokes.len() == 1 && keystrokes[0].inner() == &candidate).then(|| binding_owner(name))
    })
}

/// Return the label of the action already using this key combination. The
/// comparison resolves `secondary-` for the current OS, so ctrl/cmd aliases
/// cannot slip past the conflict check.
pub(crate) fn shortcut_conflict(
    shortcuts: &BTreeMap<String, String>,
    action: &str,
    keys: &str,
    os: OperatingSystem,
) -> Option<&'static str> {
    let candidate = canonical_keys(keys, os)?;
    SHORTCUTS.iter().find_map(|spec| {
        if spec.id == action {
            return None;
        }
        let used = canonical_keys(keys_for(shortcuts, spec), os)?;
        (used == candidate).then_some(spec.label)
    })
}

/// Remove old duplicate overrides imported from a previous state file. Valid
/// customs win over defaults, but no two effective bindings may share a key.
pub(crate) fn sanitize_shortcuts(
    shortcuts: &BTreeMap<String, String>,
    os: OperatingSystem,
) -> BTreeMap<String, String> {
    let mut sanitized = shortcuts.clone();
    sanitized.retain(|id, keys| {
        let Some(spec) = SHORTCUTS.iter().find(|spec| spec.id == id) else {
            return false;
        };
        let Some(key) = canonical_keys(keys, os) else {
            return false;
        };
        key != canonical_keys(spec.default_keys, os).unwrap_or_default()
    });
    // Defaults are unique. Only a saved custom can introduce a duplicate;
    // remove the custom side of each conflict and repeat until stable.
    loop {
        let mut used = HashMap::new();
        let mut conflict = None;
        for spec in SHORTCUTS {
            let Some(key) = canonical_keys(keys_for(&sanitized, spec), os) else {
                continue;
            };
            if let Some(previous) = used.insert(key, spec.id) {
                conflict = Some((previous, spec.id));
                break;
            }
        }
        let Some((first, second)) = conflict else {
            break;
        };
        if sanitized.remove(first).is_none() && sanitized.remove(second).is_none() {
            break;
        }
    }
    sanitized
}

pub(crate) fn validate_keys(id: &str, keys: &str, cx: &App) -> Result<(), String> {
    let Some(action) = action_for(id) else {
        return Err("Unknown shortcut action.".into());
    };
    let Some(spec) = SHORTCUTS.iter().find(|spec| spec.id == id) else {
        return Err("Unknown shortcut action.".into());
    };
    let keystroke =
        Keystroke::parse_with_os(keys, cx.platform_info().os).map_err(|error| error.to_string())?;
    if is_bare_text_key(&keystroke) {
        return Err(
            "Shortcut must include a modifier key (Ctrl, Alt, or Cmd) or a function key.".into(),
        );
    }
    for context in spec.contexts {
        let predicate = KeyBindingContextPredicate::parse(context)
            .map_err(|error| format!("Invalid shortcut context: {error}"))?;
        KeyBinding::load(
            keys,
            action.boxed_clone(),
            Some(predicate.into()),
            false,
            None,
            cx,
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn bindings_for(shortcuts: &BTreeMap<String, String>, cx: &App) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for spec in SHORTCUTS {
        let keys = keys_for(shortcuts, spec);
        let Some(action) = action_for(spec.id) else {
            continue;
        };
        for context in spec.contexts {
            let Ok(predicate) = KeyBindingContextPredicate::parse(context) else {
                continue;
            };
            if let Ok(binding) = KeyBinding::load(
                keys,
                action.boxed_clone(),
                Some(predicate.into()),
                false,
                None,
                cx,
            ) {
                bindings.push(binding);
            }
        }
    }
    bindings
}

#[cfg(test)]
mod tests {
    use super::{
        SHORTCUTS, action_for, display_keys, is_bare_text_key, keys_equal, owned_shortcut,
        sanitize_shortcuts, shortcut_conflict,
    };
    use crate::{RunQuery, ToggleSidebar};
    use gpui_kit::{Action as _, KeyBindingContextPredicate, Keystroke, OperatingSystem};
    use std::collections::BTreeMap;

    #[test]
    fn action_namespace_matches_the_rebind_filter() {
        assert_eq!(RunQuery.name(), "koyo::RunQuery");
        assert_eq!(ToggleSidebar.name(), "koyo::ToggleSidebar");
    }

    #[test]
    fn shortcut_ids_are_unique_and_actions_exist() {
        let mut ids = std::collections::HashSet::new();
        for spec in SHORTCUTS {
            assert!(ids.insert(spec.id), "duplicate shortcut id {}", spec.id);
            assert!(action_for(spec.id).is_some(), "missing action {}", spec.id);
            assert!(!spec.default_keys.is_empty());
        }
    }

    #[test]
    fn display_uses_secondary_label_and_keeps_minus_key() {
        assert_eq!(display_keys("secondary-enter"), "Ctrl/Cmd + Enter");
        assert_eq!(display_keys("ctrl--"), "Ctrl + -");
        assert_eq!(display_keys("ctrl-shift--"), "Ctrl + Shift + -");
    }

    #[test]
    fn ctrl_and_secondary_aliases_compare_equal() {
        assert!(keys_equal(
            "secondary-enter",
            "ctrl-enter",
            OperatingSystem::Linux
        ));
        assert!(!keys_equal(
            "secondary-enter",
            "ctrl-enter",
            OperatingSystem::Mac
        ));
    }

    #[test]
    fn reserved_shortcuts_are_rejected() {
        assert_eq!(
            owned_shortcut("secondary-q", OperatingSystem::Mac),
            Some("the application menu")
        );
        assert_eq!(owned_shortcut("ctrl-q", OperatingSystem::Linux), None);
        assert_eq!(owned_shortcut("ctrl-tab", OperatingSystem::Linux), None);
        assert_eq!(
            owned_shortcut("alt-f4", OperatingSystem::Windows),
            Some("the window manager")
        );
        assert_eq!(
            owned_shortcut("super-l", OperatingSystem::Linux),
            Some("the operating system")
        );
        assert_eq!(owned_shortcut("f5", OperatingSystem::Linux), None);
    }

    #[test]
    fn bare_text_keys_are_identified() {
        let parse = |s: &str| Keystroke::parse_with_os(s, OperatingSystem::Linux).unwrap();
        assert!(is_bare_text_key(&parse("a")));
        assert!(is_bare_text_key(&parse("shift-a")));
        assert!(is_bare_text_key(&parse("/")));
        assert!(is_bare_text_key(&parse("space")));
        assert!(!is_bare_text_key(&parse("ctrl-a")));
        assert!(!is_bare_text_key(&parse("f5")));
        assert!(!is_bare_text_key(&parse("tab")));
    }

    #[test]
    fn default_shortcuts_are_unique() {
        for os in [OperatingSystem::Linux, OperatingSystem::Mac] {
            let sanitized = sanitize_shortcuts(&BTreeMap::new(), os);
            assert!(sanitized.is_empty());
            let keys = SHORTCUTS
                .iter()
                .map(|spec| {
                    Keystroke::parse_with_os(spec.default_keys, os)
                        .unwrap()
                        .unparse(os)
                })
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(keys.len(), SHORTCUTS.len());
        }
    }

    #[test]
    fn conflicts_are_rejected_and_old_duplicates_are_removed() {
        assert_eq!(
            shortcut_conflict(
                &BTreeMap::new(),
                "run_query",
                "secondary-w",
                OperatingSystem::Linux
            ),
            Some("Close tab")
        );
        assert_eq!(
            shortcut_conflict(
                &BTreeMap::new(),
                "run_query",
                "ctrl-alt-r",
                OperatingSystem::Linux
            ),
            None
        );

        let saved = BTreeMap::from([
            ("run_query".to_string(), "secondary-w".to_string()),
            ("new_tab".to_string(), "ctrl-alt-n".to_string()),
        ]);
        let sanitized = sanitize_shortcuts(&saved, OperatingSystem::Linux);
        assert!(!sanitized.contains_key("run_query"));
        assert_eq!(sanitized["new_tab"], "ctrl-alt-n");
    }

    #[test]
    fn default_shortcuts_and_contexts_parse() {
        for spec in SHORTCUTS {
            for os in [OperatingSystem::Linux, OperatingSystem::Mac] {
                assert!(
                    Keystroke::parse_with_os(spec.default_keys, os).is_ok(),
                    "{} does not parse on {:?}",
                    spec.default_keys,
                    os
                );
            }
            for context in spec.contexts {
                assert!(
                    KeyBindingContextPredicate::parse(context).is_ok(),
                    "invalid context {context}"
                );
            }
        }
    }
}

impl super::KoyoApp {
    pub(crate) fn apply_shortcut_bindings(&mut self, cx: &mut Context<Self>) {
        let os = cx.platform_info().os;
        let custom = self
            .settings
            .shortcuts
            .iter()
            .filter(|(_, keys)| external_shortcut_conflict(keys, os, cx).is_none())
            .map(|(id, keys)| (id.clone(), keys.clone()))
            .collect::<BTreeMap<_, _>>();
        self.settings.shortcuts = sanitize_shortcuts(&custom, os);
        let existing = cx
            .key_bindings()
            .borrow()
            .bindings()
            .filter(|binding| !binding.action().name().starts_with("koyo::"))
            .cloned()
            .collect::<Vec<_>>();
        // While recording, remove Koyo actions so pressing an old shortcut
        // cannot run it before the settings key listener sees the event.
        let configured = if self.settings.shortcut_capture.is_some() {
            Vec::new()
        } else {
            bindings_for(&self.settings.shortcuts, cx)
        };
        cx.clear_key_bindings();
        cx.bind_keys(existing);
        cx.bind_keys(configured);
    }
}
