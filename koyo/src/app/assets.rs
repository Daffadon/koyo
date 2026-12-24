use std::borrow::Cow;

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString};

// Lucide icons Koyo renders directly, beyond the component default bundle.
// Keep this list in sync with `LucideIconName`/`IconName` usage.
icon_assets!(
    ExtraIcons,
    [
        Brain,
        BrainCog,
        DatabaseBackup,
        FileUp,
        Settings2,
        Table2,
        ToolCase
    ]
);

/// Koyo's asset source: the component default bundle plus the extra icons
/// Koyo uses. Embedding only those icons keeps the full Lucide catalog out of
/// the binary.
pub(crate) struct KoyoAssets;

impl AssetSource for KoyoAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
